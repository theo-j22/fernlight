//! Tells Trakt what is watched here, and reads the watchlist and what was begun elsewhere. Every Nuvio profile has a sign-in
//! of its own. Nothing is ever removed at Trakt.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use futures::FutureExt;
use futures::future::{BoxFuture, Shared, join_all};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::addons::CatalogResult;
use crate::collections::FolderSource;
use crate::fail;
use crate::models::*;
use crate::progress::PlaybackTarget;
use crate::storage::{SharedVault, log};
use crate::upcoming::{EpisodeFields, read_episode};
use crate::util::*;

/// The app that the user has registered at Trakt, and the sign-in made with it.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct TraktLink {
    pub client_id: String,
    pub client_secret: String,
    pub access_token: Option<String>,
    pub refresh_token: Option<String>,
    pub expires_at: Time,
    pub user: Option<String>,
}

// None of it may end up in a log.
impl fmt::Debug for TraktLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.access_token.is_none() { "Trakt, not signed in" } else { "Trakt, signed in" })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraktCode {
    pub device: String,
    pub shown: String,
    pub url: String,
    pub interval: Duration,
    pub lifetime: Duration,
}

pub type TraktLinks = BTreeMap<String, TraktLink>;

struct State {
    links: TraktLinks,
    newer: CancellationToken,
    sending: Shared<BoxFuture<'static, ()>>,
    last: Option<(&'static str, String)>,
}

pub struct TraktClient {
    me: Weak<Self>,
    http: Http,
    vault: SharedVault<TraktLinks>,
    owner: Box<dyn Fn() -> String + Send + Sync>,
    refreshing: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    /// The user connected or disconnected, or Trakt ended the sign-in.
    pub changed: Event,
}

const API: &str = "https://api.trakt.tv";
const NAME: &str = "Trakt";
const PAGE: usize = 50;
/// Starting, seeking and buffering switch quickly between playing and pausing. Only the last one counts.
const SETTLE: Duration = Duration::from_secs(2);

impl TraktClient {
    pub fn new(http: Http, vault: SharedVault<TraktLinks>, owner: impl Fn() -> String + Send + Sync + 'static) -> Arc<Self> {
        let state = State { links: vault.load().unwrap_or_default(), newer: CancellationToken::new(), sending: async {}.boxed().shared(), last: None };
        Arc::new_cyclic(|me| Self {
            me: me.clone(), http, vault, owner: Box::new(owner), refreshing: tokio::sync::Mutex::new(()), state: Mutex::new(state), changed: Event::default(),
        })
    }

    pub fn link(&self) -> Option<TraktLink> {
        let owner = (self.owner)();
        self.state.hold().links.get(&owner).cloned()
    }

    pub fn is_connected(&self) -> bool {
        self.link().is_some_and(|l| l.access_token.is_some())
    }

    // Signing in

    pub async fn start(&self, client_id: &str) -> Result<TraktCode> {
        let (status, body) = self.send(Method::POST, "/oauth/device/code", Some(json!({ "client_id": client_id })), None).await?;
        if matches!(status, 400 | 401 | 403 | 404) {
            fail!("Trakt does not know this Client ID. Copy it again from Trakt's app settings.");
        }
        check(NAME, status)?;
        let page = web(&body.text("verification_url").unwrap_or_else(|| "https://trakt.tv/activate".into())).filter(|u| u.scheme() == "https");
        let (Some(device), Some(shown), Some(page)) = (body.text("device_code"), body.text("user_code"), page) else { fail!("Trakt did not return a code.") };
        let seconds = |name, usual, least, most| Duration::from_secs_f64(body.number(name).unwrap_or(usual).clamp(least, most));
        Ok(TraktCode { device, shown, url: page.into(), interval: seconds("interval", 5.0, 1.0, 30.0), lifetime: seconds("expires_in", 600.0, 60.0, 3600.0) })
    }

    /// Waits until the user has entered the code.
    pub async fn finish(&self, client_id: &str, client_secret: &str, code: &TraktCode) -> Result<()> {
        let (owner, mut interval, end) = ((self.owner)(), code.interval, Instant::now() + code.lifetime);
        while Instant::now() < end {
            tokio::time::sleep(interval).await;
            let question = json!({ "code": code.device, "client_id": client_id, "client_secret": client_secret });
            let (status, body) = match self.send(Method::POST, "/oauth/device/token", Some(question), None).await {
                Err(error) if error.temporary => continue,
                answer => answer?,
            };
            match status {
                200 => {
                    let app = TraktLink { client_id: client_id.into(), client_secret: client_secret.into(), ..TraktLink::default() };
                    let link = signed(app, &body).ok_or_else(|| Error::new("Trakt's answer could not be read."))?;
                    let (_, user) = self.send(Method::GET, "/users/settings", None, Some(&link)).await?;
                    self.keep(owner, TraktLink { user: user.at("user").text("username"), ..link })?;
                    self.changed.raise(&());
                    return Ok(());
                }
                400 | 500.. => {} // Not entered yet, or Trakt is busy.
                429 => interval += Duration::from_secs(5),
                401 | 403 => fail!("Trakt did not accept the Client Secret. Copy it again from Trakt's app settings."),
                418 => fail!("The request was refused at Trakt."),
                _ => fail!("The code is no longer valid. Get a new one."),
            }
        }
        fail!("The code expired. Get a new one.")
    }

    /// Keeps the app's ID, so that connecting again is easy.
    pub async fn disconnect(&self) -> Result<()> {
        let Some((link, token)) = self.link().and_then(|l| l.access_token.clone().map(|t| (l, t))) else { return Ok(()) };
        self.keep((self.owner)(), TraktLink { access_token: None, refresh_token: None, user: None, ..link.clone() })?;
        self.changed.raise(&());
        // This PC has already forgotten the sign-in. The user can also remove the app at Trakt.
        let question = json!({ "token": token, "client_id": link.client_id, "client_secret": link.client_secret });
        self.send(Method::POST, "/oauth/revoke", Some(question), None).await.ok();
        Ok(())
    }

    fn keep(&self, owner: String, link: TraktLink) -> Result<()> {
        let mut state = self.state.hold();
        state.links.insert(owner, link);
        self.vault.save(Some(&state.links))
    }

    /// Trakt accepts each refresh token once, so only one request may renew it and the new one is kept at once.
    async fn usable(&self, refused: Option<&str>) -> Result<Option<TraktLink>> {
        // Leaving half way could lose the only valid token, so this goes on by itself.
        let (Some(me), refused) = (self.me.upgrade(), refused.map(str::to_owned)) else { return Ok(None) };
        spawn(async move { me.renew(refused).await }).await.unwrap_or_else(|_| Err(Error::new("Trakt's answer could not be read.")))
    }

    async fn renew(&self, refused: Option<String>) -> Result<Option<TraktLink>> {
        let _one = self.refreshing.lock().await;
        let owner = (self.owner)();
        let Some(link) = self.link().filter(|l| l.access_token.is_some()) else { return Ok(None) };
        let Some(refresh) = link.refresh_token.clone() else { return Ok(None) };
        let stale = if refused.is_some() { link.access_token == refused } else { link.expires_at - Utc::now() < TimeDelta::minutes(10) };
        if !stale {
            return Ok(Some(link));
        }
        let question = json!({
            "refresh_token": refresh, "client_id": link.client_id, "client_secret": link.client_secret,
            "redirect_uri": "urn:ietf:wg:oauth:2.0:oob", "grant_type": "refresh_token",
        });
        let (status, body) = self.send(Method::POST, "/oauth/token", Some(question), None).await?;
        if matches!(status, 400 | 401) {
            self.keep(owner, TraktLink { access_token: None, refresh_token: None, ..link })?;
            self.changed.raise(&());
            return Ok(None);
        }
        check(NAME, status)?;
        let fresh = signed(link, &body).ok_or_else(|| Error::temporary("Trakt's answer could not be read."))?;
        self.keep(owner, fresh.clone())?;
        Ok(Some(fresh))
    }

    // What is watched here

    /// Tells Trakt that a video plays ("start"), pauses ("pause") or has stopped ("stop"), without waiting. Trakt counts it
    /// as watched from 80 % on.
    pub fn report(&self, action: &'static str, target: &PlaybackTarget, percent: f64) {
        let Some(mut what) = describe(target).filter(|_| self.is_connected()) else { return };
        let mut state = self.state.hold();
        let key = target.key();
        // Pausing also ends what is stopping, and Trakt would take it for another view.
        let last = state.last.as_ref();
        if last.is_some_and(|(a, t)| *a == action && *t == key) || (action == "pause" && last.is_none_or(|(a, t)| *t != key || *a == "stop")) {
            return;
        }
        state.last = Some((action, key));
        state.newer.cancel();
        state.newer = CancellationToken::new();
        what["progress"] = json!((percent.clamp(0.0, 100.0) * 100.0).round() / 100.0);
        let newer = (action != "stop").then(|| state.newer.clone());
        self.queue(&mut state, format!("/scrobble/{action}"), what, newer);
    }

    /// Marks something as watched now.
    pub fn add_to_history(&self, target: &PlaybackTarget) {
        let Some(ids) = ids(&target.item.id).filter(|_| self.is_connected()) else { return };
        let at = Utc::now().format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
        let body = match &target.episode {
            None => json!({ "movies": [{ "watched_at": at, "ids": ids }] }),
            Some(Episode { season: Some(season), number: Some(number), .. }) => {
                json!({ "shows": [{ "ids": ids, "seasons": [{ "number": season, "episodes": [{ "number": number, "watched_at": at }] }] }] })
            }
            Some(_) => return,
        };
        self.queue(&mut self.state.hold(), "/sync/history".into(), body, None);
    }

    /// Ends when everything reported so far has been sent or has failed.
    pub async fn flush(&self) {
        let sending = self.state.hold().sending.clone();
        sending.await;
    }

    fn queue(&self, state: &mut State, path: String, body: Value, newer: Option<CancellationToken>) {
        let (Some(me), before) = (self.me.upgrade(), state.sending.clone()) else { return };
        let task = spawn(async move {
            let settled = match newer {
                Some(newer) => newer.run_until_cancelled(tokio::time::sleep(SETTLE)).await.is_some(),
                None => true,
            };
            before.await;
            if settled {
                me.deliver(&path, body).await;
            }
        });
        state.sending = task.map(drop).boxed().shared();
    }

    async fn deliver(&self, path: &str, body: Value) {
        for attempt in 1..=3 {
            match self.call(Method::POST, path, Some(body.clone())).await {
                // 409 means that Trakt already has it.
                Ok((status, _)) if status != 429 && status < 500 => return,
                Err(error) if !error.temporary => return log(error),
                _ => tokio::time::sleep(Duration::from_secs(attempt)).await,
            }
        }
    }

    // What Trakt knows

    /// Films and series on the watchlist, the newest first.
    pub async fn watchlist(&self) -> Result<Vec<MediaItem>> {
        let paths = ["movies", "shows"].map(|kind| format!("/users/me/watchlist/{kind}/rank?extended=full,images&page=1&limit=100"));
        self.lists(&paths, "listed_at").await
    }

    /// What was begun on any device and not finished, the latest first.
    pub async fn started(&self) -> Result<Vec<MediaItem>> {
        self.lists(&["movies", "episodes"].map(|kind| format!("/sync/playback/{kind}?extended=full,images&limit=50")), "paused_at").await
    }

    async fn lists(&self, paths: &[String], by: &str) -> Result<Vec<MediaItem>> {
        let mut all = vec![];
        for list in join_all(paths.iter().map(|p| self.read(p))).await {
            all.extend(list?.as_array().cloned().unwrap_or_default());
        }
        all.sort_by_key(|r| std::cmp::Reverse(r.text(by)));
        Ok(distinct_by(all.iter().filter_map(item), MediaItem::key))
    }

    /// All episodes of a series that have a date.
    pub async fn episodes(&self, item: &MediaItem) -> Result<Vec<Episode>> {
        let id = item.id.split(':').next().unwrap_or_default();
        if !self.is_connected() || !id.starts_with("tt") {
            return Ok(vec![]);
        }
        const FIELDS: EpisodeFields = EpisodeFields { season: "season", number: "number", title: "title", date: "first_aired", about: "overview" };
        let body = self.read(&format!("/shows/{}/seasons?extended=full,episodes", escape(id))).await?;
        Ok(body.as_array().into_iter().flatten().flat_map(|s| s.list("episodes")).filter_map(|e| read_episode(e, &FIELDS, None)).collect())
    }

    /// One page of a public list that a collection names. The first page is 0.
    pub async fn list(&self, source: &FolderSource, page: usize) -> Result<CatalogResult> {
        let Some(link) = self.link() else { fail!("Connect Trakt on the Account page to see this list.") };
        let Some(id) = &source.trakt_list_id else { fail!("This list is not complete. Check it in Nuvio.") };
        let path = format!(
            "/lists/{}/items/{}?extended=full,images&page={}&limit={PAGE}&sort_by={}&sort_how={}", escape(id), if source.is_series { "show" } else { "movie" },
            page + 1, escape(source.sort_by.as_deref().unwrap_or("rank")), if source.sort_how.as_deref() == Some("desc") { "desc" } else { "asc" });
        let (status, body) = self.send(Method::GET, &path, None, Some(&TraktLink { access_token: None, ..link })).await?;
        check(NAME, status)?;
        let rows = body.as_array().map_or(&[][..], Vec::as_slice);
        Ok(CatalogResult { items: rows.iter().filter_map(item).collect(), next: (rows.len() >= PAGE).then_some(page + 1) })
    }

    async fn read(&self, path: &str) -> Result<Value> {
        let (status, body) = self.call(Method::GET, path, None).await?;
        check(NAME, status)?;
        Ok(body)
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<(u16, Value)> {
        let link = self.usable(None).await?.ok_or_else(|| Error::new("Trakt is not connected."))?;
        let answer = self.send(method.clone(), path, body.clone(), Some(&link)).await?;
        if answer.0 != 401 {
            return Ok(answer);
        }
        // Tokens can end before their time.
        let link = self.usable(link.access_token.as_deref()).await?
            .ok_or_else(|| Error::new("Trakt has ended the sign-in. Connect it again on the Account page."))?;
        self.send(method, path, body, Some(&link)).await
    }

    async fn send(&self, method: Method, path: &str, body: Option<Value>, link: Option<&TraktLink>) -> Result<(u16, Value)> {
        let mut request = self.http.request(method, &format!("{API}{path}")).header("trakt-api-version", "2");
        if let Some(link) = link {
            request = request.header("trakt-api-key", &link.client_id);
            if let Some(token) = &link.access_token {
                request = request.bearer_auth(token);
            }
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        ask(&self.http, NAME, request).await
    }
}

fn signed(link: TraktLink, body: &Value) -> Option<TraktLink> {
    let seconds = body.number("expires_in").unwrap_or(86_400.0) as i64;
    Some(TraktLink { access_token: Some(body.text("access_token")?), refresh_token: Some(body.text("refresh_token")?), expires_at: Utc::now() + TimeDelta::seconds(seconds), ..link })
}

fn describe(target: &PlaybackTarget) -> Option<Value> {
    let ids = ids(&target.item.id)?;
    match (&target.episode, target.item.kind.as_str()) {
        (_, "movie") => Some(json!({ "movie": { "ids": ids } })),
        (Some(Episode { season: Some(season), number: Some(number), .. }), "series") => {
            Some(json!({ "show": { "ids": ids }, "episode": { "season": season, "number": number } }))
        }
        _ => None,
    }
}

/// Only ids that Trakt knows. A name alone could end up as another title in the user's history.
fn ids(id: &str) -> Option<Value> {
    let mut parts = id.split(':');
    let first = parts.next()?;
    if first.strip_prefix("tt").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
        return Some(json!({ "imdb": first }));
    }
    let number: u32 = parts.next().filter(|_| first == "tmdb")?.parse().ok()?;
    Some(json!({ "tmdb": number }))
}

pub fn item(row: &Value) -> Option<MediaItem> {
    let series = row.at("show").is_object();
    let title = row.at(if series { "show" } else { "movie" });
    let ids = title.at("ids");
    // Trakt gives addresses without "https://".
    let picture = |kind: &str| {
        let address = title.at("images").list(kind).first()?.as_str().filter(|a| !a.is_empty())?;
        Some(if address.starts_with("http") { address.to_owned() } else { format!("https://{address}") })
    };
    Some(MediaItem {
        id: ids.text("imdb").or_else(|| ids.text("tmdb").map(|id| format!("tmdb:{id}")))?, kind: if series { "series" } else { "movie" }.into(),
        name: title.text("title")?, poster: picture("poster"), background: picture("fanart"), description: title.text("overview"),
        release_info: title.text("year"), ..MediaItem::default()
    })
}

#[cfg(test)]
mod tests {
    include!("tests/trakt.rs");
}
