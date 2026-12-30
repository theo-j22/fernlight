//! Plugins for Nuvio, which look for sources on websites. Those of the account are used and never changed there. The ones added
//! here stay on this PC.

mod crypto;
mod pages;
mod runtime;
mod web;

pub use runtime::{PluginQuestion, PluginRuntime};
pub use web::PluginWeb;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use futures::future::{BoxFuture, join_all};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;
use tokio::time::Instant;

use crate::account::AccountClient;
use crate::addons::{SourceProvider, manifest_url, parser};
use crate::fail;
use crate::models::MediaItem;
use crate::progress::PlaybackTarget;
use crate::storage::JsonFile;
use crate::util::*;

/// One plugin of a collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Plugin {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub address: String,
    pub types: Vec<String>,
    pub is_on: bool,
    /// Its author has switched it off, for example because the site is gone.
    pub is_retired: bool,
    pub languages: Vec<String>,
}

impl Default for Plugin {
    fn default() -> Self {
        Self {
            id: String::new(), name: String::new(), description: String::new(), version: String::new(), address: String::new(), types: vec![], is_on: true, is_retired: false, languages: vec![],
        }
    }
}

impl Plugin {
    pub fn supports(&self, kind: &str) -> bool {
        self.types.iter().any(|t| kind_of(t) == kind_of(kind))
    }
}

fn kind_of(kind: &str) -> String {
    match kind.to_lowercase().as_str() {
        "series" | "show" | "other" | "tv" => "tv".into(),
        kind => kind.into(),
    }
}

/// An address that offers plugins.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct PluginCollection {
    pub address: String,
    pub name: String,
    pub description: String,
    pub from_account: bool,
    pub read_at: Time,
    pub problem: Option<String>,
    pub plugins: Vec<Plugin>,
}

/// The plugins of one profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct PluginState {
    pub is_on: bool,
    pub collections: Vec<PluginCollection>,
}

impl Default for PluginState {
    fn default() -> Self {
        Self { is_on: true, collections: vec![] }
    }
}

type FindId = Arc<dyn Fn(MediaItem) -> BoxFuture<'static, Option<String>> + Send + Sync>;

#[derive(Default)]
struct Inner {
    states: HashMap<String, PluginState>,
    pulled: Option<(String, Instant)>,
    problem: Option<String>,
}

pub struct PluginStore {
    file: JsonFile<HashMap<String, PluginState>>,
    code: PathBuf,
    http: Http,
    account: Arc<AccountClient>,
    runtime: Arc<PluginRuntime>,
    /// Whose plugins these are: every profile has its own.
    owner: Box<dyn Fn() -> String + Send + Sync>,
    /// Finds a title's number at TMDB, which is how plugins know titles.
    tmdb_id: FindId,
    reading: tokio::sync::Mutex<()>,
    state: Mutex<Inner>,
    /// Raised on any thread.
    pub changed: Event,
}

const INTERVAL: Duration = Duration::from_secs(5 * 60);
const MOST_PLUGINS: usize = 200;
const MOST_CODE: usize = 4 * 1024 * 1024;

impl PluginStore {
    pub fn new(
        folder: &Path, http: Http, account: Arc<AccountClient>, runtime: Arc<PluginRuntime>, owner: impl Fn() -> String + Send + Sync + 'static,
        tmdb_id: impl Fn(MediaItem) -> BoxFuture<'static, Option<String>> + Send + Sync + 'static,
    ) -> Self {
        let file = JsonFile::<HashMap<String, PluginState>>::new(folder.join("plugins.json"));
        let state = Inner { states: file.load(), ..Inner::default() };
        Self {
            file, code: folder.join("plugins"), http, account, runtime, owner: Box::new(owner), tmdb_id: Arc::new(tmdb_id), reading: tokio::sync::Mutex::new(()),
            state: Mutex::new(state), changed: Event::default(),
        }
    }

    /// Why the account's plugins could not be read.
    pub fn problem(&self) -> Option<String> {
        self.state.hold().problem.clone()
    }

    pub fn current(&self) -> PluginState {
        self.of(&(self.owner)())
    }

    fn of(&self, owner: &str) -> PluginState {
        self.state.hold().states.get(owner).cloned().unwrap_or_default()
    }

    fn update(&self, owner: &str, change: impl FnOnce(&mut PluginState)) {
        {
            let mut state = self.state.hold();
            change(state.states.entry(owner.into()).or_default());
            self.file.save_or_log(&state.states);
        }
        self.changed.raise(&());
    }

    /// Switches all plugins.
    pub fn set_all_on(&self, on: bool) {
        self.update(&(self.owner)(), |s| s.is_on = on);
    }

    pub fn set_on(&self, address: &str, plugin: &str, on: bool) {
        self.update(&(self.owner)(), |s| {
            let of_it = s.collections.iter_mut().filter(|c| c.address == address).flat_map(|c| &mut c.plugins);
            of_it.filter(|p| p.id == plugin).for_each(|p| p.is_on = on);
        });
    }

    pub async fn add(&self, input: &str) -> Result<PluginCollection> {
        let Some(address) = manifest_url(input) else { fail!("That is not a web address.") };
        let owner = (self.owner)();
        if self.of(&owner).collections.iter().any(|c| c.address == address) {
            fail!("Those plugins are already here.");
        }
        let collection = self.read(&PluginCollection { address, ..PluginCollection::default() }).await?;
        self.update(&owner, |s| {
            s.collections.retain(|c| c.address != collection.address);
            s.collections.push(collection.clone());
        });
        Ok(collection)
    }

    /// Those of the account stay.
    pub fn remove(&self, address: &str) {
        self.update(&(self.owner)(), |s| s.collections.retain(|c| c.address != address || c.from_account));
    }

    /// Fetches the account's list, and any collection that has not been read for a while. Problems stay with the collection.
    /// Now means reading everything again.
    pub async fn refresh(&self, now: bool) {
        let _one = self.reading.lock().await;
        let owner = (self.owner)();
        let due = now || self.state.hold().pulled.as_ref().is_none_or(|(o, at)| *o != owner || at.elapsed() >= INTERVAL);
        if let Some(session) = self.account.session().filter(|_| due) {
            let profile = session.plugin_profile.unwrap_or(session.profile);
            let answer = self.account.get(&format!("/rest/v1/plugins?select=url,enabled,sort_order&profile_id=eq.{profile}&order=sort_order.asc")).await;
            match answer {
                Ok(_) if (self.owner)() != owner => return, // The user has switched profiles meanwhile.
                Ok(answer) => {
                    let addresses = distinct_by(rows(&answer).into_iter().filter_map(|r| manifest_url(&r.text("url")?)), String::clone);
                    self.state.hold().pulled = Some((owner.clone(), Instant::now()));
                    self.merge(&owner, addresses);
                    self.report(None);
                }
                // What is known already will do.
                Err(error) => self.report(Some(format!("The plugins of your Nuvio profile could not be read. {error}"))),
            }
        }
        let state = self.of(&owner);
        if !state.is_on && !now {
            return;
        }
        for known in state.collections {
            let old = Utc::now() - known.read_at >= TimeDelta::hours(6) || known.plugins.iter().any(|p| !self.code_file(&known.address, &p.id).exists());
            if !now && !old {
                continue;
            }
            let read = match self.read(&known).await {
                Ok(read) => read,
                Err(error) => PluginCollection { problem: Some(error.message), ..known.clone() },
            };
            self.update(&owner, |s| if let Some(present) = s.collections.iter_mut().find(|c| c.address == known.address) {
                // The user may have switched a plugin while it was read again.
                let (from_account, before) = (present.from_account, std::mem::take(&mut present.plugins));
                *present = PluginCollection { from_account, ..read };
                keep_switches(&mut present.plugins, &before);
            });
        }
    }

    fn report(&self, problem: Option<String>) {
        let news = {
            let mut state = self.state.hold();
            let news = state.problem != problem;
            state.problem = problem;
            news
        };
        if news {
            self.changed.raise(&());
        }
    }

    fn merge(&self, owner: &str, addresses: Vec<String>) {
        let state = self.of(owner);
        let known = |a: &String| state.collections.iter().find(|c| c.address == *a).cloned().unwrap_or_else(|| PluginCollection { address: a.clone(), name: host(a), ..PluginCollection::default() });
        let mut next: Vec<_> = addresses.iter().map(|a| PluginCollection { from_account: true, ..known(a) }).collect();
        next.extend(state.collections.iter().filter(|c| !c.from_account && !addresses.contains(&c.address)).cloned());
        if next != state.collections {
            self.update(owner, |s| s.collections = next);
        }
    }

    async fn read(&self, known: &PluginCollection) -> Result<PluginCollection> {
        let list = read_list(&self.get(&known.address).await?, &known.address)?;
        let plugins = join_all(list.plugins.into_iter().map(async |plugin| {
            let file = self.code_file(&known.address, &plugin.id);
            if let Ok(code) = self.get(&plugin.address).await {
                let temporary = file.with_extension("js.tmp");
                let write = std::fs::create_dir_all(&self.code).and_then(|()| std::fs::write(&temporary, code)).and_then(|()| std::fs::rename(&temporary, &file));
                write.ok();
            }
            // An older copy still works.
            file.exists().then_some(plugin)
        })).await;
        let mut plugins: Vec<_> = plugins.into_iter().flatten().collect();
        keep_switches(&mut plugins, &known.plugins);
        Ok(PluginCollection { from_account: known.from_account, read_at: Utc::now(), plugins, ..list })
    }

    async fn get(&self, address: &str) -> Result<String> {
        let explain = |failure| Error::new(match failure {
            Failure::TooSlow => "The plugin address took too long to answer.",
            Failure::TooLarge => "The plugin address sent too much.",
            _ => "The plugin address could not be reached.",
        });
        let response = self.http.send(self.http.get(address)).await.map_err(explain)?;
        if !response.status().is_success() {
            fail!("The plugin address answered with error {}.", response.status().as_u16());
        }
        Ok(text_of(read_all(response, MOST_CODE).await.map_err(explain)?))
    }

    fn code_file(&self, address: &str, id: &str) -> PathBuf {
        self.code.join(format!("{}.js", &hex(&Sha256::digest(format!("{address}\n{id}")))[..32]))
    }

    /// Everyone who may find sources for a film or episode.
    pub fn sources_for(&self, target: &PlaybackTarget) -> Vec<SourceProvider> {
        let state = self.current();
        if !(target.item.is_movie() || target.item.is_series()) || !state.is_on {
            return vec![];
        }
        // All of them need the same answer.
        let id = Arc::new(OnceCell::<String>::new());
        let all = state.collections.iter().flat_map(|c| c.plugins.iter().map(move |p| (c, p)));
        all.filter(|(_, p)| p.is_on && !p.is_retired && p.supports(&target.item.kind)).map(|(collection, plugin)| {
            let (file, plugin, target) = (self.code_file(&collection.address, &plugin.id), plugin.clone(), target.clone());
            let (id, find, runtime, name) = (id.clone(), self.tmdb_id.clone(), self.runtime.clone(), plugin.name.clone());
            let load = move || {
                let (file, plugin, target, id, find, runtime) = (file.clone(), plugin.clone(), target.clone(), id.clone(), find.clone(), runtime.clone());
                async move {
                    let Ok(code) = tokio::fs::read_to_string(&file).await else { fail!("The plugin is not on this PC. Refresh the plugins.") };
                    let mut parts = target.item.id.split(':');
                    let first = parts.next().unwrap_or_default().to_owned();
                    let tmdb_id = match parts.next().filter(|n| first == "tmdb" && !n.is_empty()) {
                        Some(known) => known.to_owned(),
                        // Some plugins can also work with the IMDb id.
                        None => id.get_or_init(|| async { find(target.item.clone()).await.unwrap_or(first) }).await.clone(),
                    };
                    let question = PluginQuestion { tmdb_id, kind: type_for(&plugin, &target).into(), season: target.season(), episode: target.number() };
                    let answer = runtime.run(&plugin.id, code, question).await?;
                    parser::plugin_sources(&answer, &plugin.name).map_err(|_| Error::new("The plugin sent something unexpected."))
                }
            };
            SourceProvider { is_plugin: true, ..SourceProvider::new(name, load) }
        }).collect()
    }
}

fn keep_switches(plugins: &mut [Plugin], before: &[Plugin]) {
    for plugin in plugins {
        if let Some(old) = before.iter().find(|o| o.id == plugin.id) {
            plugin.is_on = old.is_on;
        }
    }
}

/// TMDB says "tv". Plugins that speak of "series" want to hear that for an episode.
fn type_for(plugin: &Plugin, target: &PlaybackTarget) -> &'static str {
    if target.item.is_movie() {
        "movie"
    } else if target.episode.is_some() && plugin.types.iter().any(|t| t.eq_ignore_ascii_case("series")) {
        "series"
    } else {
        "tv"
    }
}

fn read_list(json: &str, address: &str) -> Result<PluginCollection> {
    let root: Value = serde_json::from_str(json).unwrap_or_default();
    let Some(name) = root.text("name").filter(|_| !root.list("scrapers").is_empty()) else {
        fail!("{}", if root.at("resources").is_array() { "That is an add-on, not a list of plugins. Install it on the Add-ons page." } else { "There is no list of plugins at that address." });
    };
    let mut plugins = distinct_by(root.list("scrapers").iter().filter(|s| is_for_windows(s)).filter_map(|s| read_plugin(s, address)), |p| p.id.clone());
    plugins.truncate(MOST_PLUGINS);
    Ok(PluginCollection { address: address.into(), name, description: root.text("description").unwrap_or_default(), plugins, ..PluginCollection::default() })
}

fn read_plugin(s: &Value, start: &str) -> Option<Plugin> {
    let (id, file) = (s.text("id")?, s.text("filename")?);
    // A leading slash means the collection's own folder here, not the top of the site.
    let file = if file.contains("://") { file } else { format!("./{}", file.trim_start_matches('/')) };
    let address = url::Url::parse(start).ok()?.join(&file).ok().filter(|a| matches!(a.scheme(), "http" | "https"))?;
    let types = words(s, "supportedTypes");
    Some(Plugin {
        name: s.text("name").unwrap_or_else(|| id.clone()), id, description: s.text("description").unwrap_or_default(), version: s.text("version").unwrap_or_default(),
        address: address.into(), types: if types.is_empty() { vec!["movie".into(), "tv".into()] } else { types }, is_on: true, is_retired: s.at("enabled") == &Value::Bool(false),
        languages: words(s, "contentLanguage"),
    })
}

fn is_for_windows(s: &Value) -> bool {
    // Nuvio's desktop app counts as "desktop" too.
    let is_this = |platform: &String| matches!(platform.to_lowercase().as_str(), "windows" | "desktop");
    let only = words(s, "supportedPlatforms");
    (only.is_empty() || only.iter().any(is_this)) && !words(s, "disabledPlatforms").iter().any(is_this)
}

fn words(s: &Value, name: &str) -> Vec<String> {
    s.list(name).iter().filter_map(Value::as_str).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    include!("tests/plugins.rs");
}
