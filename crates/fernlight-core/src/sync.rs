//! Keeps the stores and a Nuvio account in step. Changes made here are queued on disk and sent first. Then the account's
//! state replaces the local copy, so the account always decides and nothing is lost while offline.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::account::{AccountClient, AccountSession, Profile, text};
use crate::addons::{AddonStore, InstalledAddon, manifest_url};
use crate::lists::WatchStatus;
use crate::models::*;
use crate::progress::{ProgressEntry, ProgressStore, rules};
use crate::storage::{JsonFile, LibraryEntry, LibraryStore, log};
use crate::util::*;

/// A change made on this PC that the account has not received yet.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct PendingChange {
    /// What it belongs to: library, progress, watched or addon.
    area: String,
    key: String,
    /// The row to store, or none to delete it.
    value: Option<Value>,
    delete_key: Option<Value>,
    /// Tells it from a later change to the same row.
    #[serde(skip)]
    id: u64,
}

const LIBRARY_PAGE: usize = 500;
const WATCHED_PAGE: usize = 900;
const BATCH: usize = 200;
const SOON: Duration = Duration::from_secs(2);
const DURING_PLAYBACK: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Queue {
    file: Option<JsonFile<Vec<PendingChange>>>,
    pending: Vec<PendingChange>,
    count: u64,
    timer: Option<(Instant, tokio::task::AbortHandle)>,
}

impl Queue {
    fn save(&self) {
        if let Some(file) = &self.file {
            file.save_or_log(&self.pending);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncStatus {
    pub last_sync: Option<Time>,
    pub problem: Option<String>,
}

pub struct SyncService {
    me: Weak<Self>,
    account: Arc<AccountClient>,
    library: Arc<LibraryStore>,
    progress: Arc<ProgressStore>,
    addons: Arc<AddonStore>,
    root: PathBuf,
    running: tokio::sync::Mutex<()>,
    queue: Mutex<Queue>,
    status: Mutex<SyncStatus>,
    /// The status has changed.
    pub changed: Event,
}

impl SyncService {
    pub fn new(root: &Path, account: Arc<AccountClient>, library: Arc<LibraryStore>, progress: Arc<ProgressStore>, addons: Arc<AddonStore>) -> Arc<Self> {
        let service = Arc::new_cyclic(|me| Self {
            me: me.clone(), account, library, progress, addons, root: root.into(), running: tokio::sync::Mutex::new(()), queue: Mutex::default(),
            status: Mutex::default(), changed: Event::default(),
        });
        let me = || service.me.clone();
        let with = |run: fn(&Self)| {
            let me = me();
            move |_: &()| {
                if let Some(service) = me.upgrade() {
                    run(&service);
                }
            }
        };
        let to = me();
        service.library.edited.listen(move |(entry, added)| if let Some(s) = to.upgrade() { s.on_library(entry, *added) });
        let to = me();
        service.progress.recorded.listen(move |e| if let Some(s) = to.upgrade() { s.on_recorded(e) });
        let to = me();
        service.progress.removed.listen(move |e| if let Some(s) = to.upgrade() { s.on_removed(e) });
        let to = me();
        service.addons.edited.listen(move |(url, addon)| if let Some(s) = to.upgrade() { s.on_addon(url, addon.as_ref()) });
        service.account.session_lost.listen(with(Self::close));
        service.open_folder();
        service
    }

    pub fn status(&self) -> SyncStatus {
        self.status.hold().clone()
    }

    fn set_status(&self, change: impl FnOnce(&mut SyncStatus)) {
        change(&mut self.status.hold());
        self.changed.raise(&());
    }

    pub fn has_pending(&self) -> bool {
        !self.queue.hold().pending.is_empty()
    }

    fn account_folder(&self, session: &AccountSession) -> PathBuf {
        self.root.join("accounts").join(safe_name(&session.server.host())).join(safe_name(&session.user_id))
    }

    pub async fn profiles(&self) -> Result<Vec<Profile>> {
        let mut profiles: Vec<_> = rows_of(&self.account.call("sync_pull_profiles", json!({})).await?)?.into_iter().map(Profile::read).collect();
        profiles.sort_by_key(|p| p.index);
        if profiles.is_empty() {
            return Ok(vec![Profile { index: 1, name: "Main".into(), ..Profile::default() }]);
        }
        if profiles.iter().any(|p| p.avatar_id.is_some() && p.picture.is_none()) {
            self.add_pictures(&mut profiles).await;
        }
        Ok(profiles)
    }

    /// Profiles name a ready-made picture by id. The server's list says where each one is. Without it, initials do instead.
    async fn add_pictures(&self, profiles: &mut [Profile]) {
        let (Ok(answer), Some(session)) = (self.account.call("get_avatar_catalog", json!({})).await, self.account.session()) else { return };
        let paths: HashMap<_, _> = rows(&answer).into_iter().rev().filter_map(|r| Some((text(r, "id")?, text(r, "storage_path")?))).collect();
        for profile in profiles.iter_mut().filter(|p| p.picture.is_none()) {
            if let Some(path) = profile.avatar_id.as_ref().and_then(|id| paths.get(id)) {
                profile.picture = Some(if path.starts_with("http") { path.clone() } else {
                    format!("{}/storage/v1/object/public/avatars/{path}", session.server.url)
                });
            }
        }
    }

    /// Returns none when the PIN is right, or the reason it was refused.
    pub async fn check_pin(&self, profile: &Profile, pin: &str) -> Result<Option<String>> {
        let answer = self.account.call("verify_profile_pin", json!({ "p_profile_id": profile.index, "p_pin": pin })).await?;
        let row = rows_of(&answer)?.first().copied().cloned().unwrap_or_default();
        Ok((!row.is("unlocked")).then(|| text(&row, "message").unwrap_or_else(|| "That PIN is not right.".into())))
    }

    /// Switches the app to a profile of the signed-in account. What was on this PC before stays separate.
    pub async fn use_profile(&self, profile: &Profile) -> Result<()> {
        if self.has_pending() {
            self.sync().await;
        }
        {
            let _one = self.running.lock().await;
            self.account.select_profile(profile)?;
            self.open_folder();
        }
        self.sync().await;
        Ok(())
    }

    pub async fn sign_out(&self) -> Result<()> {
        let Some(session) = self.account.session() else { return Ok(()) };
        if self.has_pending() {
            self.sync().await;
        }
        let _one = self.running.lock().await;
        let folder = self.account_folder(&session);
        self.account.sign_out().await?;
        self.close();
        // Unsent changes are kept and go out the next time this account signs in here.
        for profile in std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
            if JsonFile::<Vec<PendingChange>>::new(profile.join("unsent.json")).load().is_empty() {
                std::fs::remove_dir_all(profile)?;
            }
        }
        Ok(())
    }

    /// Sends and fetches everything. Problems are reported in the status.
    pub async fn sync(&self) {
        {
            let _one = self.running.lock().await;
            let Some(session) = self.account.session() else { return };
            let done = async {
                self.push(&session).await?;
                self.pull(&session).await
            }.await;
            let mut status = self.status.hold();
            match done {
                Ok(()) => *status = SyncStatus { last_sync: Some(Utc::now()), problem: None },
                Err(error) => status.problem = Some(error.message),
            }
        }
        self.changed.raise(&());
        if self.account.session().is_some() {
            self.describe().await;
        }
    }

    /// Sends queued changes shortly, for example when playback stops.
    pub fn send_soon(&self) {
        if self.has_pending() {
            self.schedule(SOON);
        }
    }

    fn open_folder(&self) {
        let Some(session) = self.account.session() else { return };
        let folder = self.account_folder(&session).join(session.profile.to_string());
        {
            let mut queue = self.queue.hold();
            let file = JsonFile::new(folder.join("unsent.json"));
            queue.pending = file.load();
            queue.file = Some(file);
            let mut count = queue.count;
            for change in &mut queue.pending {
                count += 1;
                change.id = count;
            }
            queue.count = count;
        }
        self.library.open(&folder);
        self.progress.open(&folder);
        self.addons.open(&folder);
        self.addons.set_locked((session.addon_profile != session.profile)
            .then(|| "This profile uses the main profile's add-ons. Switch to the main profile to change them.".into()));
        self.set_status(|s| *s = SyncStatus::default());
    }

    /// Goes back to what is stored on this PC only.
    fn close(&self) {
        {
            let mut queue = self.queue.hold();
            if let Some((_, timer)) = &queue.timer {
                timer.abort();
            }
            *queue = Queue { count: queue.count, ..Queue::default() };
        }
        self.library.open(&self.root);
        self.progress.open(&self.root);
        self.addons.open(&self.root);
        self.set_status(|s| *s = SyncStatus::default());
    }

    // Changes made on this PC

    fn on_library(&self, entry: &LibraryEntry, added: bool) {
        let key = json!({ "content_id": entry.item.id, "content_type": entry.item.kind });
        self.add("library", entry.item.key(), added.then(|| library_row(entry)), Some(key), SOON);
    }

    fn on_recorded(&self, e: &ProgressEntry) {
        if e.item.is_loose() {
            return;
        }
        if e.duration_ms > 0 || e.position_ms > 0 {
            self.add("progress", e.key(), Some(progress_row(e)), Some(server_key(e).into()), if e.completed { SOON } else { DURING_PLAYBACK });
        }
        if e.completed {
            self.add("watched", e.key(), Some(watched_row(e)), Some(watched_key(e)), SOON);
        }
    }

    fn on_removed(&self, e: &ProgressEntry) {
        if e.item.is_loose() {
            return;
        }
        self.add("progress", e.key(), None, Some(server_key(e).into()), SOON);
        if e.completed {
            self.add("watched", e.key(), None, Some(watched_key(e)), SOON);
        }
    }

    fn on_addon(&self, url: &str, addon: Option<&InstalledAddon>) {
        self.add("addon", url.into(), addon.map(|a| json!({ "url": url, "name": a.display_name(), "enabled": a.enabled })), None, SOON);
    }

    fn add(&self, area: &str, key: String, value: Option<Value>, delete_key: Option<Value>, delay: Duration) {
        {
            let mut queue = self.queue.hold();
            if queue.file.is_none() {
                return;
            }
            // Only the latest change to a row matters.
            queue.pending.retain(|p| p.area != area || p.key != key);
            queue.count += 1;
            let change = PendingChange { area: area.into(), key, value, delete_key, id: queue.count };
            queue.pending.push(change);
            queue.save();
        }
        self.schedule(delay);
    }

    fn schedule(&self, delay: Duration) {
        let mut queue = self.queue.hold();
        // An earlier appointment covers this change too.
        let due = Instant::now() + delay;
        if queue.timer.as_ref().is_some_and(|(at, _)| *at <= due) {
            return;
        }
        if let Some((_, old)) = queue.timer.take() {
            old.abort();
        }
        let me = self.me.clone();
        let task = spawn(async move {
            tokio::time::sleep(delay).await;
            let Some(service) = me.upgrade() else { return };
            service.queue.hold().timer = None;
            service.send().await;
        });
        queue.timer = Some((due, task.abort_handle()));
    }

    async fn send(&self) {
        {
            let _one = self.running.lock().await;
            let Some(session) = self.account.session() else { return };
            let done = self.push(&session).await;
            self.status.hold().problem = done.err().map(|e| e.message);
        }
        self.changed.raise(&());
    }

    async fn push(&self, session: &AccountSession) -> Result<()> {
        let work = self.queue.hold().pending.clone();
        let profile = session.profile;
        for (area, put, delete, list) in [
            ("library", "sync_push_library_items", "sync_delete_library_items", "p_items"),
            ("progress", "sync_push_watch_progress", "sync_delete_watch_progress", "p_entries"),
            ("watched", "sync_push_watched_items", "sync_delete_watched_items", "p_items"),
        ] {
            let (stored, deleted): (Vec<_>, Vec<_>) = work.iter().filter(|c| c.area == area).partition(|c| c.value.is_some());
            for batch in stored.chunks(BATCH) {
                self.account.call(put, json!({ "p_profile_id": profile, list: batch.iter().map(|c| &c.value).collect::<Vec<_>>() })).await?;
                self.done(batch);
            }
            for batch in deleted.chunks(BATCH) {
                self.account.call(delete, json!({ "p_profile_id": profile, "p_keys": batch.iter().map(|c| &c.delete_key).collect::<Vec<_>>() })).await?;
                self.done(batch);
            }
        }

        let addons: Vec<_> = work.iter().filter(|c| c.area == "addon").collect();
        if addons.is_empty() {
            return Ok(());
        }
        // The server only accepts the whole list, so the changes are applied to its current one. Sending this PC's copy
        // instead could undo what another device did in the meantime.
        let mut rows = self.addon_rows(session.addon_profile).await?;
        for change in &addons {
            let index = rows.iter().position(|r| text(r, "url").and_then(|u| manifest_url(&u)).as_ref() == Some(&change.key));
            match (&change.value, index) {
                (None, Some(index)) => drop(rows.remove(index)),
                (None, None) => {}
                (Some(value), Some(index)) => rows[index]["enabled"] = value["enabled"].clone(),
                (Some(value), None) => rows.push(value.clone()),
            }
        }
        let next: Vec<_> = rows.iter().enumerate().map(|(i, r)| json!({
            "url": text(r, "url"), "name": text(r, "name").unwrap_or_default(), "enabled": r.at("enabled").as_bool().unwrap_or(true), "sort_order": i,
        })).collect();
        self.account.call("sync_push_addons", json!({ "p_profile_id": session.addon_profile, "p_addons": next })).await?;
        self.done(&addons);
        Ok(())
    }

    /// Clears what was sent, unless the same row changed again in the meantime.
    fn done(&self, sent: &[&PendingChange]) {
        let mut queue = self.queue.hold();
        queue.pending.retain(|p| !sent.iter().any(|s| s.id == p.id));
        queue.save();
    }

    // The account's state

    async fn pull(&self, session: &AccountSession) -> Result<()> {
        let library = self.pages("sync_pull_library", LIBRARY_PAGE, session.profile,
            |page| json!({ "p_limit": LIBRARY_PAGE, "p_offset": page * LIBRARY_PAGE })).await?;
        let watched = self.pages("sync_pull_watched_items", WATCHED_PAGE, session.profile, |page| json!({ "p_page": page + 1, "p_page_size": WATCHED_PAGE })).await?;
        let progress = self.account.call("sync_pull_watch_progress", json!({ "p_profile_id": session.profile })).await?;
        let addons = self.addon_rows(session.addon_profile).await?;

        let entries: Vec<_> = library.iter().filter_map(read_library).collect();
        let mut history = self.merge(&rows_of(&progress)?, &watched, &entries);
        if self.account.session().map(|s| s.user_id).as_ref() != Some(&session.user_id) {
            return Ok(());
        }
        // A change made while the answers were on their way is newer than they are. Leave that area for the next sync.
        let pending = |area: &str| self.queue.hold().pending.iter().any(|p| p.area == area);
        if !pending("library") {
            self.library.replace(entries);
        }
        if !pending("progress") && !pending("watched") {
            history.extend(self.progress.youtube_history()); // The account does not have those.
            self.progress.replace(history);
        }
        if !pending("addon") {
            self.addons.replace(addons.iter().filter_map(|r| Some(InstalledAddon {
                enabled: r.at("enabled").as_bool().unwrap_or(true), custom_name: text(r, "name"), ..InstalledAddon::new(&manifest_url(&text(r, "url")?)?)
            })).collect()).await?;
        }
        Ok(())
    }

    async fn addon_rows(&self, profile: i32) -> Result<Vec<Value>> {
        let answer = self.account.get(&format!("/rest/v1/addons?select=url,name,enabled,sort_order&profile_id=eq.{profile}&order=sort_order.asc")).await?;
        Ok(rows_of(&answer)?.into_iter().filter(|r| text(r, "url").is_some()).cloned().collect())
    }

    async fn pages(&self, procedure: &str, size: usize, profile: i32, arguments: impl Fn(usize) -> Value) -> Result<Vec<Value>> {
        let mut all = vec![];
        for page in 0.. {
            let mut call = arguments(page);
            call["p_profile_id"] = profile.into();
            let answer = self.account.call(procedure, call).await?;
            let rows = rows_of(&answer)?;
            all.extend(rows.iter().copied().cloned());
            if rows.len() < size {
                break;
            }
        }
        Ok(all)
    }

    /// The server keeps positions and watched marks apart. Here one entry per episode holds both.
    fn merge(&self, progress: &[&Value], watched: &[Value], library: &[LibraryEntry]) -> Vec<ProgressEntry> {
        // Rows carry ids but no artwork, so names come from the library and from what this PC already knew.
        let here = self.progress.all();
        let mut known: HashMap<String, MediaItem> = HashMap::new();
        for item in here.iter().map(|e| e.item.clone()).chain(library.iter().map(|e| MediaItem { description: None, ..e.item.clone() })) {
            if !item.name.is_empty() {
                known.entry(item.id.clone()).or_insert(item);
            }
        }
        let titles: HashMap<_, _> = here.iter().filter(|e| e.episode_title.is_some()).map(|e| (e.key(), e.episode_title.clone())).collect();
        let item = |row: &Value, id: &str| known.get(id).cloned().unwrap_or_else(|| {
            MediaItem::new(id, &text(row, "content_type").unwrap_or_else(|| "movie".into()), &text(row, "title").unwrap_or_default())
        });
        let titled = |entry: ProgressEntry| ProgressEntry { episode_title: titles.get(&entry.key()).cloned().flatten(), ..entry };
        let small = |row: &Value, name: &str| number(row, name).map(|n| n as i32);

        let mut result: Vec<ProgressEntry> = vec![];
        let mut index: HashMap<String, usize> = HashMap::new();
        for row in progress {
            let Some(id) = text(row, "content_id") else { continue };
            let (position_ms, duration_ms) = (number(row, "position").unwrap_or(0), number(row, "duration").unwrap_or(0));
            let entry = titled(ProgressEntry {
                item: item(row, &id), video_id: text(row, "video_id").unwrap_or(id), season: small(row, "season"), number: small(row, "episode"),
                position_ms, duration_ms, completed: rules::is_complete(position_ms, duration_ms, false), updated_at: time(number(row, "last_watched")),
                server_key: text(row, "progress_key"), episode_title: None,
            });
            match index.get(&entry.key()) {
                Some(&at) => if result[at].updated_at < entry.updated_at { result[at] = entry },
                None => {
                    index.insert(entry.key(), result.len());
                    result.push(entry);
                }
            }
        }
        for row in watched {
            let Some(id) = text(row, "content_id") else { continue };
            let (season, number_) = (small(row, "season"), small(row, "episode"));
            let video_id = match (season, number_) { (Some(s), Some(n)) => format!("{id}:{s}:{n}"), _ => id.clone() };
            let entry = titled(ProgressEntry {
                item: item(row, &id), video_id, season, number: number_, completed: true, updated_at: time(number(row, "watched_at")), ..ProgressEntry::default()
            });
            match index.get(&entry.key()) {
                // Started again after finishing it: the newer position wins.
                Some(&at) => if result[at].updated_at <= entry.updated_at { result[at].completed = true },
                None => {
                    index.insert(entry.key(), result.len());
                    result.push(entry);
                }
            }
        }
        result
    }

    /// Looks up titles in Continue watching that arrived without a name.
    async fn describe(&self) {
        let mut unnamed: Vec<_> = self.progress.all().into_iter().filter(|e| e.item.name.is_empty() && !e.completed).collect();
        unnamed.sort_by_key(|e| std::cmp::Reverse(e.updated_at));
        let mut unnamed = distinct_by(unnamed, |e| e.item.id.clone());
        unnamed.truncate(rules::CONTINUE_LIMIT);
        if unnamed.is_empty() {
            return;
        }
        self.addons.ensure_loaded().await;
        for entry in unnamed {
            // Without a name it stays out of Continue watching until an add-on knows it.
            match self.addons.details(&entry.item).await {
                Ok(Some(details)) => self.progress.describe(&MediaItem { id: entry.item.id, kind: entry.item.kind, ..details.item }),
                Ok(None) => {}
                Err(error) => log(format!("A title in Continue watching has no name yet: {error}")),
            }
        }
    }
}

// Rows

fn rows_of(answer: &Value) -> Result<Vec<&Value>> {
    match answer {
        Value::Array(_) | Value::Object(_) | Value::Null => Ok(rows(answer).into_iter().filter(|r| r.is_object()).collect()),
        _ => Err(Error::new("The account server sent something unexpected. Nothing was changed.")),
    }
}

fn library_row(entry: &LibraryEntry) -> Value {
    let item = &entry.item;
    json!({
        "content_id": item.id,
        "content_type": item.kind,
        "name": item.name,
        "poster": item.poster,
        "poster_shape": format!("{:?}", item.shape).to_uppercase(),
        "background": item.background,
        "logo": null,
        "description": item.description,
        "release_info": item.release_info,
        "imdb_rating": item.rating.as_ref().and_then(|r| r.parse::<f64>().ok()),
        "genres": [],
        "addon_base_url": null,
        "added_at": entry.saved_at.timestamp_millis(),
        "status": entry.status.map(WatchStatus::wire_name),
        "status_updated_at": entry.status_at.map(|t| t.timestamp_millis()),
    })
}

fn read_library(row: &Value) -> Option<LibraryEntry> {
    let id = text(row, "content_id")?;
    Some(LibraryEntry {
        item: MediaItem {
            kind: text(row, "content_type").unwrap_or_else(|| "movie".into()),
            name: text(row, "name").unwrap_or_else(|| id.clone()),
            id,
            poster: text(row, "poster"),
            background: text(row, "background"),
            description: text(row, "description"),
            release_info: text(row, "release_info"),
            rating: row.number("imdb_rating").map(|r| format!("{r:.1}")),
            shape: match text(row, "poster_shape").map(|s| s.to_lowercase()).as_deref() {
                Some("square") => ArtworkShape::Square,
                Some("landscape") => ArtworkShape::Landscape,
                _ => ArtworkShape::Poster,
            },
        },
        saved_at: time(number(row, "added_at")),
        status: text(row, "status").and_then(|s| WatchStatus::from_wire(&s)),
        status_at: number(row, "status_updated_at").filter(|&t| t > 0).map(|t| time(Some(t))),
    })
}

fn progress_row(e: &ProgressEntry) -> Value {
    json!({
        "content_id": e.item.id,
        "content_type": e.item.kind,
        "video_id": e.video_id,
        "season": e.season,
        "episode": e.number,
        "position": e.position_ms,
        "duration": e.duration_ms,
        "last_watched": e.updated_at.timestamp_millis(),
        "progress_key": server_key(e),
    })
}

fn server_key(e: &ProgressEntry) -> String {
    e.server_key.clone().unwrap_or_else(|| match (e.season, e.number) {
        (Some(s), Some(n)) => format!("{}_s{s}e{n}", e.item.id),
        _ => e.item.id.clone(),
    })
}

fn watched_row(e: &ProgressEntry) -> Value {
    json!({
        "content_id": e.item.id, "content_type": e.item.kind, "title": e.item.name, "season": e.season, "episode": e.number,
        "watched_at": e.updated_at.timestamp_millis(),
    })
}

fn watched_key(e: &ProgressEntry) -> Value {
    json!({ "content_id": e.item.id, "season": e.season, "episode": e.number })
}

fn number(row: &Value, name: &str) -> Option<i64> {
    let value = row.at(name);
    value.as_i64().or_else(|| value.as_f64().map(|n| n as i64))
}

/// Reads milliseconds since 1970. Some older rows hold the digits of a date instead, such as 20260131203000.
fn time(value: Option<i64>) -> Time {
    let value = value.unwrap_or(0).max(0);
    if value > 19_000_000_000_000 && let Ok(date) = chrono::NaiveDateTime::parse_from_str(&value.to_string(), "%Y%m%d%H%M%S") {
        return date.and_utc();
    }
    chrono::DateTime::from_timestamp_millis(value).unwrap_or(Time::MAX_UTC)
}

fn safe_name(text: &str) -> String {
    let name: String = text.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).collect();
    name.trim_matches('.').into()
}

#[cfg(test)]
mod tests {
    include!("tests/sync.rs");
}
