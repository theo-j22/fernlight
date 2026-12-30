use super::*;
use crate::connections::Connections;
use crate::storage::{Memory, Vault};
use crate::testing::Web;
use crate::trakt::{TraktLink, TraktLinks};
use chrono::TimeDelta;
use serde_json::json;

fn series() -> MediaItem {
    MediaItem::new("tt5", "series", "Show")
}

fn at(season: i32, number: i32, days: Option<i64>, id: &str) -> Episode {
    Episode { id: id.into(), season: Some(season), number: Some(number), released: days.map(|d| Utc::now() + TimeDelta::days(d)), ..Episode::default() }
}

fn ids(episodes: &[Episode]) -> Vec<&str> {
    episodes.iter().map(|e| e.id.as_str()).collect()
}

#[test]
fn adds_what_comes_after_the_last_episode() {
    let on = |season, number, days| at(season, number, Some(days), "");
    let known = [at(0, 1, Some(-50), "s"), at(2, 7, Some(-7), "a"), at(2, 8, None, "b")];
    let found = vec![on(2, 6, 1), on(2, 7, 1), on(2, 8, 3), on(2, 9, 10), on(2, 9, 11), on(3, 1, 90), on(0, 2, 5), on(2, 5, -3)];
    let coming = missing(&series(), &known, found, Utc::now());
    assert_eq!(ids(&coming), ["tt5:2:8", "tt5:2:9", "tt5:3:1"]);
    let all = merge(&known, &coming);
    assert_eq!(ids(&all), ["s", "a", "b", "tt5:2:9", "tt5:3:1"]);
    assert_eq!(all[2].released, coming[0].released);
}

#[test]
fn leaves_out_episodes_that_are_counted_in_another_way() {
    let on = |season, number, days| at(season, number, Some(days), "");
    assert!(missing(&series(), &[on(22, 60, -7)], vec![on(22, 1150, 5), on(24, 1, 5), on(23, 1160, 9)], Utc::now()).is_empty());
    assert_eq!(ids(&missing(&series(), &[], vec![on(1, 1, 5)], Utc::now())), ["tt5:1:1"]);
}

struct Services {
    web: Web,
    connections: Connections,
    links: Arc<Memory<TraktLinks>>,
}

impl Services {
    async fn ask(&self, known: &[Episode]) -> Option<Upcoming> {
        let (http, connections) = (self.web.http(), self.connections.clone());
        let trakt = TraktClient::new(http.clone(), self.links.clone(), || "me".into());
        UpcomingEpisodes::new(http.clone(), Tmdb::new(http, Arc::new(move || connections.clone())), trakt).get(&series(), known).await
    }
}

#[tokio::test]
async fn asks_tvmaze_without_an_account() {
    let services = Services { web: Web::default(), connections: Connections::default(), links: Arc::default() };
    let on = |days| (Utc::now() + TimeDelta::days(days)).format("%Y-%m-%dT01:00:00+00:00").to_string();
    services.web.set("GET /lookup/shows", r#"{"id":67,"url":"https://www.tvmaze.com/shows/67/show","_links":{"nextepisode":{"href":"x"}}}"#);
    services.web.set("GET /shows/67/episodes", &json!([{"season":1,"number":1,"name":"Old","airstamp":on(-28)},{"season":1,"number":null,"name":"Special","airstamp":on(4)},
        {"season":1,"number":2,"name":"New","airstamp":on(10),"image":{"medium":"https://p.test/a.jpg"}}]).to_string());
    let found = services.ask(&[at(1, 1, Some(-28), "tt5:1:1")]).await.unwrap();
    assert_eq!((found.source, found.page.as_deref(), found.episodes.len()), ("TVmaze", Some("https://www.tvmaze.com/shows/67/show"), 1));
    let episode = &found.episodes[0];
    assert_eq!((episode.id.as_str(), episode.title.as_str(), episode.thumbnail.as_deref(), episode.released), ("tt5:1:2", "New", Some("https://p.test/a.jpg"), date(&on(10))));
    assert!(services.web.asked().iter().all(|a| a.url.host_str() == Some("api.tvmaze.com")));
    assert_eq!(services.ask(&[at(1, 1, Some(-28), ""), at(1, 2, Some(10), "")]).await, None);
}

#[tokio::test]
async fn prefers_the_services_that_are_connected() {
    let mut services = Services { web: Web::default(), connections: Connections { keys: [("tmdb".into(), "secret".into())].into(), ..Connections::default() }, links: Arc::default() };
    let on = |days| (Utc::now() + TimeDelta::days(days)).format("%Y-%m-%d").to_string();
    services.web.set("GET /3/find/tt5", r#"{"tv_results":[{"id":9}]}"#);
    services.web.set("GET /3/tv/9", r#"{"seasons":[{"season_number":0},{"season_number":1},{"season_number":2},{"season_number":3}]}"#);
    services.web.set("GET /3/tv/9/season/2", &json!({"episodes":[{"season_number":2,"episode_number":2,"name":"Two","air_date":on(7),"still_path":"/s.jpg"},
        {"season_number":2,"episode_number":3,"name":"Three","air_date":""}]}).to_string());
    services.web.set("GET /3/tv/9/season/3", r#"{"episodes":[]}"#);
    let found = services.ask(&[at(1, 9, Some(-300), ""), at(2, 1, Some(-2), "")]).await.unwrap();
    assert_eq!((found.source, found.episodes.len(), found.episodes[0].title.as_str()), ("TMDB", 1, "Two"));

    services.connections = Connections::default();
    let link = TraktLink {
        client_id: "id".into(), client_secret: "s".into(), access_token: Some("t".into()), refresh_token: Some("r".into()), expires_at: Utc::now() + TimeDelta::days(365), user: None,
    };
    services.links.save(Some(&[("me".into(), link)].into())).unwrap();
    services.web.set("GET /shows/tt5/seasons", &json!([{"number":2,"episodes":[{"season":2,"number":2,"title":"Trakt's","first_aired":format!("{}T02:00:00.000Z", on(7))}]}]).to_string());
    let found = services.ask(&[at(2, 1, Some(-2), "")]).await.unwrap();
    assert_eq!((found.source, found.episodes.len(), found.episodes[0].title.as_str()), ("Trakt", 1, "Trakt's"));
}
