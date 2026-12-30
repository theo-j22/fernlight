use super::*;
use std::collections::BTreeMap;
use crate::testing::*;
use serde_json::json;

fn film() -> MediaItem {
    MediaItem::new("tt7", "movie", "Film")
}

fn with_keys(services: &[&str]) -> GetConnections {
    let keys: BTreeMap<_, _> = services.iter().map(|s| ((*s).to_owned(), "secret".to_owned())).collect();
    Arc::new(move || crate::connections::Connections { keys: keys.clone(), ..Default::default() })
}

#[tokio::test]
async fn reads_skip_times() {
    let web = Web::default();
    web.set("GET /segments", r#"{"intro":{"start_sec":10,"end_sec":70.5,"start_ms":10000,"end_ms":70500},"recap":null,"outro":{"start_ms":100000,"end_ms":null},"post_credits":null}"#);
    let episode = Episode { id: "tt5:1:2".into(), season: Some(1), number: Some(2), ..Episode::default() };
    let parts = skip_times(&web.http(), &PlaybackTarget::episode(MediaItem::new("tt5", "series", "Show"), episode)).await;
    assert_eq!(parts, [SkipPart { label: "Skip intro", from: 10_000, to: Some(70_500) }, SkipPart { label: "Skip credits", from: 100_000, to: None }]);
    assert!(web.last().contains("imdb_id=tt5&season=1&episode=2"), "{}", web.last());
    assert_eq!(SkipPart::at(&parts, 20_000, 120_000), Some(("Skip intro", 70_500)));
    assert_eq!(SkipPart::at(&parts, 80_000, 120_000), None);
    assert_eq!(SkipPart::at(&parts, 100_000, 120_000), Some(("Skip credits", 120_000)));
    let target = PlaybackTarget::movie(film(), "tt7");
    skip_times(&web.http(), &target).await;
    assert!(web.last().contains("is_movie=true"));
    web.set_status("GET /segments", 404, "");
    assert!(skip_times(&web.http(), &target).await.is_empty());
}

#[tokio::test]
async fn reads_ratings_and_more_details() {
    let web = Web::default();
    web.set("GET /imdb/movie/tt7/", r#"{"ratings":[{"source":"imdb","value":8.1},{"source":"tomatoes","value":93},{"source":"metacritic","value":null},{"source":"new","value":1}]}"#);
    web.set("GET /3/find/tt7", r#"{"movie_results":[{"id":70}]}"#);
    web.set("GET /3/movie/70", r#"
        {"tagline":"Go","credits":{"cast":[{"name":"A","character":"B","profile_path":"/a.jpg"}]},
         "release_dates":{"results":[{"iso_3166_1":"US","release_dates":[{"certification":""},{"certification":"PG-13"}]}]},
         "recommendations":{"results":[{"id":71,"title":"Next","poster_path":"/n.jpg","release_date":"2020-01-01"},{"id":72,"title":"No picture"}]}}"#);
    web.set("GET /3/movie/71/external_ids", r#"{"imdb_id":"tt8"}"#);
    let scores = ratings(&web.http(), &with_keys(&["mdblist"]), &[], &film()).await;
    assert_eq!(scores, [Score { site: "IMDb", value: "8.1".into() }, Score { site: "Rotten Tomatoes", value: "93%".into() }]);
    let more = Tmdb::new(web.http(), with_keys(&["tmdb"])).details(&film()).await.unwrap();
    assert_eq!((more.tagline.as_deref(), more.age_rating.as_deref()), (Some("Go"), Some("PG-13")));
    assert_eq!(more.cast, [Person { name: "A".into(), role: Some("B".into()), picture: Some("https://image.tmdb.org/t/p/w185/a.jpg".into()), id: None }]);
    assert_eq!(more.similar.iter().map(|s| (s.id.as_str(), s.release_info.as_deref())).collect::<Vec<_>>(), [("tt8", Some("2020"))]);
    assert!(Tmdb::new(web.http(), with_keys(&[])).details(&film()).await.is_none());
}

#[test]
fn ratings_follow_the_chosen_order() {
    let body = json!({"ratings":[{"source":"imdb","value":8.1},{"source":"trakt","value":80},{"source":"tmdb","value":79}]});
    let sites = |order: &[&str]| read_ratings(&body, &order.iter().map(|o| (*o).into()).collect::<Vec<_>>()).iter().map(|s| s.site).collect::<Vec<_>>();
    assert_eq!(sites(&[]), ["IMDb", "Trakt", "TMDB"]);
    assert_eq!(sites(&["tmdb", "gone", "imdb"]), ["TMDB", "IMDb"]);
}

#[test]
fn trailers_come_from_tmdb() {
    let found = trailers(&json!({"videos":{"results":[{"site":"YouTube","type":"Teaser","key":"teaser_____","name":"T"},{"site":"YouTube","type":"Trailer","key":"trailer____","name":"Main","official":true},
        {"site":"Vimeo","type":"Trailer","key":"vimeo______"},{"site":"YouTube","type":"Clip","key":"clip_______"}]}}));
    assert_eq!(found.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Main", "T"]);
}

#[tokio::test]
async fn tmdb_folder_pages_and_sorts() {
    let web = Web::default();
    web.set("GET /3/discover/tv", r#"{"page":1,"total_pages":2,"results":[{"id":1,"name":"One","poster_path":"/1.jpg","first_air_date":"2021-02-03"}]}"#);
    let mut crew: Vec<_> = (1..26).map(|i| json!({"id":i,"title":format!("T{i}"),"poster_path":"/p.jpg","job":"Director","media_type":"movie","vote_average":i})).collect();
    crew.push(json!({"id":99,"title":"Written","job":"Writer","media_type":"movie","poster_path":"/p.jpg"}));
    web.set("GET /3/person/9/combined_credits", &json!({"crew":crew}).to_string());
    web.set("GET /3/tv/1/external_ids", r#"{"imdb_id":"tt1"}"#);
    for i in 1..26 {
        web.set(&format!("GET /3/movie/{i}/external_ids"), &format!(r#"{{"imdb_id":"tt{i}"}}"#));
    }
    let tmdb = Tmdb::new(web.http(), with_keys(&["tmdb"]));
    let source = |kind: &str, id: Option<&str>| FolderSource { provider: "tmdb".into(), tmdb_kind: Some(kind.into()), tmdb_id: id.map(Into::into), ..FolderSource::default() };

    let network = FolderSource { is_series: true, filters: BTreeMap::from([("with_genres".into(), "1,2".into())]), ..source("NETWORK", Some("213")) };
    let page = tmdb.folder(&network, 0).await.unwrap();
    assert_eq!((page.items[0].id.as_str(), page.items[0].kind.as_str(), page.next), ("tt1", "series", Some(1)));
    assert!(web.asked().iter().any(|a| ["with_networks=213", "with_genres=1%2C2", "page=1"].iter().all(|p| a.what.contains(p))));

    let director = FolderSource { sort_by: Some("vote_average.desc".into()), ..source("DIRECTOR", Some("9")) };
    let first = tmdb.folder(&director, 0).await.unwrap();
    assert_eq!((first.items.len(), first.items[0].id.as_str(), first.next), (20, "tt25", Some(1)));
    let last = tmdb.folder(&director, 1).await.unwrap();
    assert_eq!((last.items.len(), last.next), (5, None));
    assert!(tmdb.folder(&source("LIST", None), 0).await.is_err());
}
