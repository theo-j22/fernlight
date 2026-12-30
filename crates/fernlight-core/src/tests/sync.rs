use super::*;
use crate::progress::PlaybackTarget;
use crate::account::{AccountServer, DeviceCode};
use crate::addons::AddonClient;
use crate::storage::{Memory, Vault};
use crate::testing::*;
use serde_json::json;
use std::collections::{HashMap, VecDeque};

const HOUR: i64 = 3_600_000;

fn now() -> Time {
    date("2026-01-01T00:00:00Z").unwrap()
}

fn film() -> MediaItem {
    MediaItem { rating: Some("7.5".into()), ..MediaItem::new("tt1", "movie", "Film") }
}

fn film_target() -> PlaybackTarget {
    PlaybackTarget::movie(film(), "tt1")
}

fn show() -> MediaItem {
    MediaItem::new("tt2", "series", "Show")
}

/// A small server in memory that keeps rows like the real one.
#[derive(Clone, Default)]
struct Server(Arc<Mutex<Rows>>);

#[derive(Default)]
struct Rows {
    tables: HashMap<(String, i64), Vec<Value>>,
    issued: usize,
    access: String,
    refresh: String,
    offline: bool,
    fail: Option<&'static str>,
    renewals: usize,
    polls: VecDeque<&'static str>,
}

fn problem(status: u16, code: &str) -> (u16, Value) {
    (status, json!({"error_code": code, "msg": code}))
}

impl Rows {
    fn table(&mut self, name: &str, profile: i64) -> &mut Vec<Value> {
        self.tables.entry((name.into(), profile)).or_default()
    }

    fn tokens(&mut self) -> (u16, Value) {
        self.issued += 1;
        (self.access, self.refresh) = (format!("access-{}", self.issued), format!("refresh-{}", self.issued));
        (200, json!({"access_token": self.access, "refresh_token": self.refresh, "expires_in": 3600, "user": {"id": "user-1", "email": "me@example.com"}}))
    }

    fn remove(&mut self, table: &str, profile: i64, keys: &Value, fields: &[&str]) {
        self.table(table, profile).retain(|row| !keys.as_array().unwrap().iter().any(|k| fields.iter().all(|f| row.at(f) == k.at(f))));
    }

    fn upsert(&mut self, table: &str, profile: i64, rows: &Value, fields: &[&str]) {
        self.remove(table, profile, rows, fields);
        self.table(table, profile).extend(rows.as_array().unwrap().iter().cloned());
    }

    fn answer(&mut self, request: &reqwest::Request) -> (u16, Value) {
        let (url, sent) = (request.url(), body(request));
        let (path, query) = (url.path(), url.query().unwrap_or_default());
        let body: Value = serde_json::from_str(&sent).unwrap_or_default();
        if self.fail == Some(path) {
            return problem(500, "broken");
        }
        if path == "/manifest.json" {
            return (200, json!({"id":"f","name":"Fake","version":"1","resources":[],"types":[]}));
        }
        if path == "/.well-known/nuvio" && url.host_str() == Some("own.example") {
            return (200, json!({"version":1,"service":"nuvio","self_hosted":true,"backend_url":"https://own.example/","publishable_key":"app-key","capabilities":{"tv_login":true}}));
        }
        let header = |name| request.headers().get(name).map(|v| v.to_str().unwrap());
        let Some(key) = header("apikey") else { return problem(404, "not found") };
        assert_eq!(key, "app-key");
        let nothing = (204, Value::Null);
        match path {
            "/auth/v1/token" if query.contains("refresh_token") => {
                if body.text("refresh_token").as_ref() != Some(&self.refresh) || self.refresh == "revoked" {
                    return problem(400, "refresh_token_not_found");
                }
                self.renewals += 1;
                return self.tokens();
            }
            "/auth/v1/token" => {
                let right = body.text("email").as_deref() == Some("me@example.com") && body.text("password").as_deref() == Some("secret");
                return if right { self.tokens() } else { problem(400, "invalid_credentials") };
            }
            "/functions/v1/tv-logins-exchange" => return self.tokens(),
            _ if path.ends_with("/start_device_login_session") => {
                return (200, json!([{"device_code":"d","user_code":"abc123","verification_uri_complete":"https://own.example/link?c=1","poll_interval_seconds":3}]));
            }
            _ if path.ends_with("/poll_tv_login_session") => return (200, json!([{"status": self.polls.pop_front().unwrap()}])),
            _ => {}
        }
        if header("authorization") != Some(&format!("Bearer {}", self.access)) {
            return problem(401, "jwt expired");
        }
        if path == "/auth/v1/logout" {
            return nothing;
        }
        if path == "/rest/v1/addons" {
            let profile = query.split("profile_id=eq.").nth(1).unwrap().split('&').next().unwrap().parse().unwrap();
            return (200, self.table("addons", profile).clone().into());
        }
        let number = |name: &str| body.number(name).unwrap_or(0.0) as i64;
        let profile = number("p_profile_id");
        let (title, episode) = (["content_id", "content_type"], ["content_id", "season", "episode"]);
        match path.trim_start_matches("/rest/v1/rpc/") {
            "sync_pull_profiles" => return (200, json!([{"profile_index":1,"name":"Main"}])),
            "verify_profile_pin" => return (200, if body.text("p_pin").as_deref() == Some("1234") { json!([{"unlocked":true}]) } else { json!([{"unlocked":false,"message":"Wrong PIN"}]) }),
            "sync_pull_library" => {
                let rows = self.table("library", profile).iter().skip(number("p_offset") as usize).take(number("p_limit") as usize).cloned().collect();
                return (200, rows);
            }
            "sync_pull_watched_items" => return (200, if number("p_page") == 1 { self.table("watched", profile).clone().into() } else { json!([]) }),
            "sync_pull_watch_progress" => return (200, self.table("progress", profile).clone().into()),
            "sync_push_addons" => *self.table("addons", profile) = body.list("p_addons").to_vec(),
            "sync_push_library_items" => self.upsert("library", profile, body.at("p_items"), &title),
            "sync_push_watched_items" => self.upsert("watched", profile, body.at("p_items"), &episode),
            "sync_push_watch_progress" => self.upsert("progress", profile, body.at("p_entries"), &["progress_key"]),
            "sync_delete_library_items" => self.remove("library", profile, body.at("p_keys"), &title),
            "sync_delete_watched_items" => self.remove("watched", profile, body.at("p_keys"), &episode),
            "sync_delete_watch_progress" => {
                let keys = body.list("p_keys").to_vec();
                self.table("progress", profile).retain(|row| !keys.contains(row.at("progress_key")));
            }
            _ => return problem(404, path),
        }
        nothing
    }
}

struct App {
    account: Arc<AccountClient>,
    library: Arc<LibraryStore>,
    progress: Arc<ProgressStore>,
    addons: Arc<AddonStore>,
    sync: Arc<SyncService>,
}

struct Pc {
    folder: Folder,
    server: Server,
    vault: Arc<Memory<AccountSession>>,
}

impl Pc {
    fn new() -> Self {
        Self { folder: Folder::new(), server: Server::default(), vault: Arc::default() }
    }

    fn http(&self) -> Http {
        let server = self.server.0.clone();
        Http::fake(move |request| {
            let mut server = server.hold();
            let answer = if server.offline { Err(Error::new("offline")) } else { Ok(server.answer(&request)) };
            async move {
                tokio::task::yield_now().await;
                let (status, body) = answer?;
                reply(status, if body.is_null() { String::new() } else { body.to_string() })
            }
        })
    }

    fn table(&self, name: &str) -> Vec<Value> {
        self.server.0.hold().table(name, 1).clone()
    }

    fn put(&self, table: &str, row: Value) {
        self.server.0.hold().table(table, 1).push(row);
    }

    fn start(&self) -> App {
        self.start_in(&self.folder)
    }

    fn start_in(&self, folder: &Path) -> App {
        let account = Arc::new(AccountClient::new(self.http(), self.vault.clone()));
        let (library, progress) = (Arc::new(LibraryStore::new(folder)), Arc::new(ProgressStore::new(folder)));
        let addons = AddonStore::new(folder, Arc::new(AddonClient::new(self.http())));
        let sync = SyncService::new(folder, account.clone(), library.clone(), progress.clone(), addons.clone());
        App { account, library, progress, addons, sync }
    }

    async fn signed_in(&self) -> App {
        let app = self.start();
        app.account.sign_in(&address(), " me@example.com ", "secret").await.unwrap();
        app.sync.use_profile(&profile(1, "Main")).await.unwrap();
        assert_eq!(app.sync.status().problem, None);
        app
    }
}

fn address() -> AccountServer {
    AccountServer::new("https://own.example", "app-key", "https://own.example/link")
}

fn profile(index: i32, name: &str) -> Profile {
    Profile { index, name: name.into(), ..Profile::default() }
}

fn addon(url: &str, name: &str, enabled: bool) -> Value {
    json!({"url": url, "name": name, "enabled": enabled, "sort_order": 0})
}

const A: &str = "https://a.example/manifest.json";

#[tokio::test]
async fn a_wrong_password_is_explained() {
    let pc = Pc::new();
    let error = pc.start().account.sign_in(&address(), "me@example.com", "wrong").await.unwrap_err();
    assert_eq!(error.message, "That email and password do not match.");
    assert!(pc.vault.load().is_none());
}

#[tokio::test]
async fn signing_in_by_code_waits_for_approval() {
    let pc = Pc::new();
    let app = pc.start();
    let code = app.account.start_code(&address()).await.unwrap();
    assert_eq!(code.display_code, "ABC-123");
    let code = DeviceCode { interval: std::time::Duration::ZERO, ..code };
    pc.server.0.hold().polls = ["pending", "approved"].into();
    app.account.finish_code(&address(), &code).await.unwrap();
    assert_eq!(app.account.session().unwrap().user_id, "user-1");
    pc.server.0.hold().polls = ["expired"].into();
    assert!(app.account.finish_code(&address(), &code).await.is_err());
}

#[tokio::test]
async fn an_expired_session_is_renewed_once_for_parallel_calls() {
    let pc = Pc::new();
    let app = pc.signed_in().await;
    pc.server.0.hold().access = "expired".into();
    for answer in futures::future::join_all((0..5).map(|_| app.account.call("sync_pull_profiles", json!({})))).await {
        answer.unwrap();
    }
    assert_eq!(pc.server.0.hold().renewals, 1);
    assert_eq!(app.account.session().unwrap().refresh_token, pc.vault.load().unwrap().refresh_token);
}

#[tokio::test]
async fn a_revoked_session_returns_to_this_pcs_own_library() {
    let pc = Pc::new();
    LibraryStore::new(&pc.folder).toggle(&show(), now());
    let app = pc.signed_in().await;
    assert!(app.library.entries().is_empty());
    {
        let mut s = pc.server.0.hold();
        (s.access, s.refresh) = ("revoked".into(), "revoked".into());
    }
    app.sync.sync().await;
    assert!(app.account.session().is_none());
    assert!(pc.vault.load().is_none());
    assert_eq!(app.library.entries().iter().map(|e| e.item.name.as_str()).collect::<Vec<_>>(), ["Show"]);
}

#[tokio::test]
async fn changes_reach_a_second_device() {
    let pc = Pc::new();
    let first = pc.signed_in().await;
    let episode = Episode { id: "tt2:1:3".into(), title: "Three".into(), season: Some(1), number: Some(3), ..Episode::default() };
    let part = PlaybackTarget::episode(show(), episode);
    first.library.toggle(&film(), now());
    first.progress.record(&film_target(), 600_000, HOUR, false, now());
    first.progress.set_watched(&part, true, now());
    first.sync.sync().await;
    assert_eq!(first.sync.status().problem, None);
    assert!(!first.sync.has_pending());

    let other = pc.folder.join("second");
    std::fs::create_dir(&other).unwrap();
    let second = pc.start_in(&other);
    second.sync.sync().await;
    assert_eq!(second.library.entries().iter().map(|e| e.item.rating.as_deref()).collect::<Vec<_>>(), [Some("7.5")]);
    assert_eq!(second.progress.resume_position(&film_target()), 600_000);
    assert_eq!(second.progress.continue_watching(false).iter().map(|e| e.item.name.as_str()).collect::<Vec<_>>(), ["Film"]);
    // The other add-on spells the episode id differently.
    assert!(second.progress.find(&PlaybackTarget { video_id: "other-id".into(), ..part.clone() }).unwrap().completed);

    second.library.toggle(&film(), now());
    second.progress.set_watched(&part, false, now());
    second.sync.sync().await;
    first.sync.sync().await;
    assert!(first.library.entries().is_empty());
    assert_eq!(first.progress.all().iter().map(|e| e.item.id.as_str()).collect::<Vec<_>>(), ["tt1"]);
}

#[tokio::test]
async fn changes_made_offline_survive_a_restart_and_are_sent_later() {
    let pc = Pc::new();
    let app = pc.signed_in().await;
    pc.server.0.hold().offline = true;
    app.library.toggle(&film(), now());
    app.sync.sync().await;
    assert_eq!(app.sync.status().problem.as_deref(), Some("The account server could not be reached."));
    assert_eq!(app.library.entries().len(), 1);

    let restarted = pc.start();
    assert_eq!(restarted.library.entries().len(), 1);
    pc.server.0.hold().offline = false;
    restarted.sync.sync().await;
    assert_eq!(restarted.sync.status().problem, None);
    assert_eq!((pc.table("library").len(), restarted.library.entries().len()), (1, 1));
}

#[tokio::test]
async fn installing_an_addon_keeps_what_another_device_added() {
    let pc = Pc::new();
    pc.put("addons", addon(A, "Renamed", true));
    let app = pc.signed_in().await;
    assert_eq!(app.addons.all().iter().map(|a| a.display_name()).collect::<Vec<_>>(), ["Renamed"]);

    pc.put("addons", addon("https://b.example/manifest.json", "B", false));
    app.addons.install("https://c.example/manifest.json").await.unwrap();
    app.addons.set_enabled(A, false).unwrap();
    app.sync.sync().await;
    assert_eq!(pc.table("addons").iter().map(|r| r.text("name").unwrap()).collect::<Vec<_>>(), ["Renamed", "B", "Fake"]);
    assert_eq!(app.addons.all().iter().map(|a| a.enabled).collect::<Vec<_>>(), [false, false, true]);
}

#[tokio::test]
async fn a_failed_fetch_never_empties_the_accounts_addons() {
    let pc = Pc::new();
    pc.put("addons", addon(A, "A", true));
    let app = pc.signed_in().await;
    pc.server.0.hold().fail = Some("/rest/v1/addons");
    app.addons.remove(A).unwrap();
    app.sync.sync().await;
    assert!(app.sync.status().problem.is_some());
    assert_eq!(pc.table("addons").len(), 1);
}

#[tokio::test]
async fn profiles_are_separate_and_can_share_the_main_addons() {
    let pc = Pc::new();
    pc.put("addons", addon(A, "A", true));
    let app = pc.signed_in().await;
    app.library.toggle(&film(), now());
    app.sync.use_profile(&Profile { uses_primary_addons: true, ..profile(2, "Kid") }).await.unwrap();
    assert!(app.library.entries().is_empty());
    assert_eq!((pc.table("library").len(), app.addons.all().len()), (1, 1));
    assert!(app.addons.install("https://c.example/manifest.json").await.is_err());
    assert_eq!(app.sync.check_pin(&profile(2, ""), "1234").await.unwrap(), None);
    assert_eq!(app.sync.check_pin(&profile(2, ""), "0000").await.unwrap().as_deref(), Some("Wrong PIN"));
}

fn count_files(folder: &Path) -> usize {
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| if e.path().is_dir() { count_files(&e.path()) } else { 1 }).sum()
}

#[tokio::test]
async fn signing_out_removes_the_accounts_data_from_this_pc() {
    let pc = Pc::new();
    let app = pc.signed_in().await;
    app.library.toggle(&film(), now());
    app.sync.sign_out().await.unwrap();
    assert!(app.account.session().is_none());
    assert!(app.library.entries().is_empty());
    assert_eq!(pc.table("library").len(), 1);
    assert_eq!(count_files(&pc.folder.join("accounts")), 0);
}

#[tokio::test]
async fn a_title_started_again_counts_as_in_progress() {
    let pc = Pc::new();
    pc.put("watched", json!({"content_id":"tt1","content_type":"movie","title":"Film","watched_at":20260101000000i64}));
    let later = (now() + chrono::TimeDelta::days(1)).timestamp_millis();
    pc.put("progress", json!({"content_id":"tt1","content_type":"movie","video_id":"tt1","position":60_000,"duration":HOUR,"last_watched":later,"progress_key":"opaque"}));
    let app = pc.signed_in().await;
    let [entry] = &app.progress.all()[..] else { panic!("{:?}", app.progress.all()) };
    assert_eq!((entry.completed, entry.server_key.as_deref()), (false, Some("opaque")));
}

#[tokio::test]
async fn self_hosted_servers_describe_themselves() {
    let http = Pc::new().http();
    assert_eq!(AccountServer::discover(&http, "own.example").await.unwrap(), AccountServer { offers_password: false, ..address() });
    for wrong in ["http://public.example", "https://user:pass@own.example", "a.example"] {
        assert!(AccountServer::discover(&http, wrong).await.is_err(), "{wrong}");
    }
}
