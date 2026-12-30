use super::*;
use crate::downloads;
use crate::models::MediaItem;
use crate::testing::Web;

fn server(kind: &str, library: &str) -> MediaServer {
    MediaServer {
        id: format!("{kind}-{}", random_name()), kind: kind.into(), name: "Home".into(), address: "http://10.0.0.2:8096".into(), user_id: "u".into(), token: "secret".into(),
        libraries: vec![ServerLibrary::new("L", "All", library)],
    }
}

fn film() -> PlaybackTarget {
    PlaybackTarget::movie(MediaItem::new("tt7", "movie", "Film"), "tt7")
}

fn part() -> PlaybackTarget {
    let second = Episode { id: "tt5:1:2".into(), title: "Two".into(), season: Some(1), number: Some(2), ..Episode::default() };
    PlaybackTarget::episode(MediaItem::new("tt5", "series", "Show"), second)
}

#[tokio::test]
async fn finds_an_episode_on_jellyfin_and_emby() {
    for (kind, root, parameter) in [("jellyfin", "", "ApiKey"), ("emby", "/emby", "api_key")] {
        let items = if kind == "emby" { "/emby/Users/u/Items" } else { "/Items" };
        let web = Web::default();
        web.set(&format!("GET {items}"), r#"{"TotalRecordCount":2,"Items":[{"Id":"s1","ProviderIds":{"Imdb":"tt4"}},{"Id":"s2","ProviderIds":{"Imdb":"tt5"}}]}"#);
        web.set(&format!("GET {root}/Shows/s2/Episodes"), r#"{"Items":[{"Id":"e1","ParentIndexNumber":1,"IndexNumber":1},{"Id":"e2","ParentIndexNumber":1,"IndexNumber":2}]}"#);
        web.set(&format!("GET {items}/e2"), r#"
            {"MediaSources":[{"Id":"m1","Name":"Show 2","Path":"/tv/Show 2.mkv","Container":"mkv","Size":77,"MediaStreams":[
              {"Type":"Video","Width":1920,"Height":1080,"DisplayTitle":"1080p H264"},
              {"Type":"Subtitle","IsExternal":true,"IsTextSubtitleStream":true,"Index":4,"Codec":"subrip","Language":"eng"}]}]}"#);
        let server = server(kind, "series");
        let mut found = ServerClient::new(server.clone(), web.http()).unwrap().find(&part()).await.unwrap();
        assert_eq!(found.len(), 1);
        let source = found.remove(0);
        assert_eq!((source.name.as_deref(), source.file_name.as_deref(), source.size_bytes), (Some("1080p Show 2"), Some("Show 2.mkv"), Some(77)));
        assert!(!serde_json::to_string(&source).unwrap().contains("secret"));
        assert_eq!(downloads::why_not(&source), None);

        let ready = authorize(source.clone(), &Connections { servers: vec![server], ..Connections::default() }).unwrap();
        let url = ready.url.unwrap();
        assert!(url.ends_with(&format!("{root}/Videos/e2/stream?static=true&mediaSourceId=m1&{parameter}=secret")), "{url}");
        assert!(ready.subtitles[0].url.ends_with(&format!("/Subtitles/4/0/Stream.srt?{parameter}=secret")), "{}", ready.subtitles[0].url);
        assert!(authorize(source, &Connections::default()).is_err());
    }
}

#[tokio::test]
async fn finds_a_film_on_plex_and_lists_the_newest() {
    let web = Web::default();
    web.set("GET /library/sections/L/all", r#"{"MediaContainer":{"totalSize":2,"Metadata":[{"ratingKey":"9","Guid":[{"id":"tmdb://1"},{"id":"imdb://tt7"}]},{"ratingKey":"10"}]}}"#);
    web.set("GET /library/metadata/9", r#"
        {"MediaContainer":{"Metadata":[{"Media":[{"videoResolution":"4k","videoCodec":"hevc","container":"mkv","Part":[{"key":"/library/parts/3/1/file.mkv","file":"/f/film.mkv","size":8,
          "Stream":[{"streamType":3,"key":"/library/streams/5","codec":"srt","languageCode":"eng"},{"streamType":3,"codec":"pgs"}]}]}]}]}}"#);
    let server = server("plex", "movie");
    let client = ServerClient::new(server.clone(), web.http()).unwrap();
    let mut found = client.find(&film()).await.unwrap();
    assert_eq!((found.len(), found[0].name.as_deref(), found[0].subtitles.len()), (1, Some("4K"), 1));
    let library = server.libraries[0].clone();
    let url = authorize(found.remove(0), &Connections { servers: vec![server], ..Connections::default() }).unwrap().url.unwrap();
    assert!(url.ends_with("/library/parts/3/1/file.mkv?X-Plex-Token=secret"), "{url}");
    assert_eq!(client.latest(&library, 5).await.unwrap(), [("movie", "tt7".to_owned())]);
    assert!(client.find(&part()).await.unwrap().is_empty());
    assert!(ServerClient::new(self::server("silo", "movie"), web.http()).is_none());
}

#[test]
fn names_the_nearest_standard_size() {
    for (width, height, name) in [
        (3840.0, 1600.0, "4K"), (1920.0, 800.0, "1080p"), (1440.0, 1080.0, "1080p"), (2560.0, 1440.0, "1440p"), (1280.0, 536.0, "720p"), (720.0, 576.0, "576p"),
    ] {
        assert_eq!(quality(Some(width), Some(height)), Some(name));
    }
    assert_eq!(quality(None, Some(480.0)), Some("480p"));
    assert_eq!(quality(None, None), None);
}
