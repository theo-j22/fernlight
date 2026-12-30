use super::*;
use crate::storage::{Memory, Vault};
use crate::testing::*;
use serde_json::json;

const TOKEN: &str = r#"{"access_token":"new","refresh_token":"next","expires_in":600000}"#;

fn film() -> PlaybackTarget {
    PlaybackTarget::movie(MediaItem::new("tt1", "movie", "Film"), "tt1")
}

fn part() -> PlaybackTarget {
    let episode = Episode { id: "v".into(), season: Some(2), number: Some(3), ..Episode::default() };
    PlaybackTarget::episode(MediaItem::new("tmdb:7", "series", "Series"), episode)
}

struct Site {
    web: Web,
    vault: Arc<Memory<TraktLinks>>,
    owner: Arc<Mutex<&'static str>>,
}

impl Site {
    fn new() -> Self {
        let web = Web::default();
        for path in ["/scrobble/start", "/scrobble/pause", "/scrobble/stop", "/sync/history"] {
            web.set_status(&format!("POST {path}"), 201, "{}");
        }
        Self { web, vault: Arc::default(), owner: Arc::new(Mutex::new("me")) }
    }

    fn client(&self) -> Arc<TraktClient> {
        let owner = self.owner.clone();
        TraktClient::new(self.web.http(), self.vault.clone(), move || (*owner.hold()).into())
    }

    fn signed_in(minutes: i64) -> Self {
        let site = Self::new();
        let link = TraktLink {
            client_id: "id".into(), client_secret: "secret".into(), access_token: Some("old".into()), refresh_token: Some("once".into()),
            expires_at: Utc::now() + chrono::TimeDelta::minutes(minutes), user: None,
        };
        site.vault.save(Some(&BTreeMap::from([("me".into(), link)]))).unwrap();
        site
    }

    fn mine(&self) -> TraktLink {
        self.vault.load().unwrap()["me"].clone()
    }
}

#[tokio::test]
async fn signs_in_with_a_code_for_one_profile() {
    let site = Site::new();
    site.web.set("POST /oauth/device/code", r#"{"device_code":"d","user_code":"AB12","verification_url":"https://trakt.tv/activate","expires_in":600,"interval":1}"#);
    site.web.set_status("POST /oauth/device/token", 400, "");
    site.web.set("GET /users/settings", r#"{"user":{"username":"someone"}}"#);
    let trakt = site.client();
    let code = trakt.start("id").await.unwrap();
    assert_eq!(code.shown, "AB12");
    let allow = async {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        site.web.set("POST /oauth/device/token", TOKEN);
    };
    tokio::join!(trakt.finish("id", "secret", &code), allow).0.unwrap();
    assert!(trakt.is_connected());
    assert_eq!(site.mine().user.as_deref(), Some("someone"));
    *site.owner.hold() = "other";
    assert!(!trakt.is_connected());
}

fn watchlist(web: &Web, films: &str, shows: &str) {
    for sort in ["", "/added", "/added/desc", "/added/asc", "/rank"] {
        web.set(&format!("GET /sync/watchlist/movies{sort}"), films);
        web.set(&format!("GET /sync/watchlist/shows{sort}"), shows);
        web.set(&format!("GET /users/me/watchlist/movies{sort}"), films);
        web.set(&format!("GET /users/me/watchlist/shows{sort}"), shows);
    }
}

#[tokio::test]
async fn renews_the_token_once_for_many_requests() {
    let site = Site::signed_in(1);
    site.web.set("POST /oauth/token", TOKEN);
    watchlist(&site.web, "[]", "[]");
    site.client().watchlist().await.unwrap();
    let (renewals, others): (Vec<_>, Vec<_>) = site.web.asked().into_iter().partition(|a| a.url.path() == "/oauth/token");
    assert_eq!((renewals.len(), site.mine().refresh_token.as_deref()), (1, Some("next")));
    assert!(!others.is_empty() && others.iter().all(|a| a.token.as_deref() == Some("new")));
}

#[tokio::test]
async fn forgets_a_sign_in_that_trakt_has_ended() {
    let site = Site::signed_in(600);
    site.web.set_status("POST /oauth/token", 400, "");
    let refusing = {
        let there = site.web.http();
        Http::fake(move |request| {
            let (there, renewing) = (there.clone(), request.url().path() == "/oauth/token");
            async move {
                if renewing { there.send(there.post("https://api.trakt.tv/oauth/token")).await.map_err(|_| Error::new("")) } else { reply(401, "") }
            }
        })
    };
    let trakt = TraktClient::new(refusing, site.vault.clone(), || "me".into());
    assert!(trakt.watchlist().await.is_err());
    assert!(!trakt.is_connected());
    assert_eq!(trakt.link().unwrap().client_id, "id");
}

#[tokio::test]
async fn reports_only_what_lasts_and_stops_once() {
    let site = Site::signed_in(600);
    let trakt = site.client();
    // The player also pauses at the end.
    for (action, percent) in [("start", 0.0), ("pause", 1.0), ("start", 1.0), ("stop", 95.0), ("pause", 95.0)] {
        trakt.report(action, &part(), percent);
    }
    trakt.flush().await;
    let sent = |index: usize| (site.web.asked()[index].url.path().to_owned(), serde_json::from_str::<Value>(&site.web.asked()[index].body).unwrap());
    assert_eq!(site.web.asked().len(), 1);
    let (path, mut body) = sent(0);
    assert_eq!((path.as_str(), body.number("progress")), ("/scrobble/stop", Some(95.0)));
    body.as_object_mut().unwrap().remove("progress");
    assert_eq!(body, json!({"show":{"ids":{"tmdb":7}},"episode":{"season":2,"number":3}}));

    trakt.report("start", &film(), 0.0);
    trakt.flush().await;
    let (path, body) = sent(1);
    assert_eq!((path.as_str(), body.at("movie"), body.number("progress")), ("/scrobble/start", &json!({"ids":{"imdb":"tt1"}}), Some(0.0)));
    trakt.report("start", &PlaybackTarget::movie(MediaItem::new("kitsu:5", "movie", "Unknown"), "x"), 0.0);
    trakt.flush().await;
    assert_eq!(site.web.asked().len(), 2);
}

#[tokio::test]
async fn adds_an_episode_to_the_history() {
    let site = Site::signed_in(600);
    let trakt = site.client();
    trakt.add_to_history(&part());
    trakt.flush().await;
    let [asked] = &site.web.asked()[..] else { panic!("{:?}", site.web.asked()) };
    let shape = regex::Regex::new(r#"^\{"shows":\[\{"ids":\{"tmdb":7\},"seasons":\[\{"number":2,"episodes":\[\{"number":3,"watched_at":"2[-0-9T:.]+Z"\}\]\}\]\}\]\}$"#).unwrap();
    assert!(shape.is_match(&asked.body), "{}", asked.body);
}

#[tokio::test]
async fn reads_the_watchlist_and_a_public_list() {
    let site = Site::signed_in(600);
    let films = r#"[{"listed_at":"2026-01-01","movie":{"title":"A","year":2020,"ids":{"imdb":"tt9","tmdb":4},"images":{"poster":["media.trakt.tv/a.webp"]}}}]"#;
    watchlist(&site.web, films, r#"[{"listed_at":"2026-02-01","show":{"title":"B","ids":{"tmdb":5}}},{"listed_at":"2026-01-01","show":{"title":"No id","ids":{}}}]"#);
    let trakt = site.client();
    let list = trakt.watchlist().await.unwrap();
    assert_eq!(list.iter().map(|i| (i.id.as_str(), i.kind.as_str())).collect::<Vec<_>>(), [("tmdb:5", "series"), ("tt9", "movie")]);
    assert_eq!((list[1].poster.as_deref(), list[1].release_info.as_deref()), (Some("https://media.trakt.tv/a.webp"), Some("2020")));

    let source = FolderSource { provider: "trakt".into(), trakt_list_id: Some("12".into()), ..FolderSource::default() };
    trakt.list(&source, 0).await.ok();
    let path = site.web.asked().last().unwrap().url.path().to_owned();
    site.web.set(&format!("GET {path}"), films);
    let page = trakt.list(&source, 0).await.unwrap();
    assert_eq!((page.items.len(), page.items[0].id.as_str(), page.next), (1, "tt9", None));
    *site.owner.hold() = "other";
    assert!(trakt.list(&source, 0).await.is_err());
}
