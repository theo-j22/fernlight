use super::*;
use crate::testing::*;

fn extra(name: &str, required: bool, options: &[&str]) -> CatalogExtra {
    CatalogExtra { name: name.into(), is_required: required, options: options.iter().map(|o| (*o).into()).collect(), default: None }
}

fn catalog(id: &str, extra: Vec<CatalogExtra>) -> AddonCatalog {
    AddonCatalog { kind: "movie".into(), id: id.into(), name: "Top".into(), extra, show_in_home: None }
}

#[test]
fn a_catalogue_offers_a_genre_only_if_nothing_else_is_required() {
    let genre = extra("genre", true, &["Sci-Fi", "Drama"]);
    assert_eq!(catalog("top", vec![genre.clone()]).match_genre("sci-fi"), Some("Sci-Fi"));
    assert_eq!(catalog("top", vec![genre.clone()]).match_genre("Horror"), None);
    assert_eq!(catalog("top", vec![genre, extra("search", true, &[])]).match_genre("Drama"), None);
    assert_eq!(catalog("top", vec![]).match_genre("Drama"), None);
}

#[test]
fn manifest_addresses_are_normalized() {
    for (input, expected) in [
        ("addon.example/manifest.json", Some("https://addon.example/manifest.json")),
        ("  https://addon.example/  ", Some("https://addon.example/manifest.json")),
        ("stremio://addon.example/a%7Cb/manifest.json", Some("https://addon.example/a%7Cb/manifest.json")),
        ("https://addon.example/configure", Some("https://addon.example/manifest.json")),
        ("http://127.0.0.1:7000/manifest.json?key=1", Some("http://127.0.0.1:7000/manifest.json?key=1")),
        ("ftp://addon.example/manifest.json", None),
        ("file:///C:/manifest.json", None),
        ("", None),
    ] {
        assert_eq!(manifest_url(input).as_deref(), expected, "{input}");
    }
}

#[test]
fn resource_addresses_escape_ids_and_keep_the_query() {
    assert_eq!(resource_url("https://a.example/cfg/manifest.json?key=1", "stream", "series", "tt1:2:3", &[]), "https://a.example/cfg/stream/series/tt1%3A2%3A3.json?key=1");
    assert_eq!(
        resource_url("https://a.example/manifest.json", "catalog", "movie", "top", &[("search", "big & small"), ("skip", "20")]),
        "https://a.example/catalog/movie/top/search=big%20%26%20small&skip=20.json"
    );
}

fn ids(manifest: &AddonManifest, fits: impl Fn(&AddonCatalog) -> bool) -> Vec<&str> {
    manifest.catalogs.iter().filter(|c| fits(c)).map(|c| c.id.as_str()).collect()
}

#[test]
fn manifest_resources_inherit_types_and_prefixes() {
    let manifest = parser::manifest(r#"
        {"id":"x","name":"Test","version":"1.0.0","types":["movie"],"idPrefixes":["tt"],
         "resources":["meta",{"name":"stream","types":["series"],"idPrefixes":["zz"]}],
         "catalogs":[
           {"type":"movie","id":"open"},
           {"type":"movie","id":"find","extra":[{"name":"search","isRequired":true}]},
           {"type":"movie","id":"old","extraSupported":["search","skip"],"extraRequired":["genre"]}]}"#).unwrap();
    assert!(manifest.supports("meta", "movie", "tt1"));
    assert!(!manifest.supports("meta", "movie", "zz1"));
    assert!(manifest.supports("stream", "series", "zz1"));
    assert_eq!(ids(&manifest, AddonCatalog::is_browsable), ["open"]);
    assert_eq!(ids(&manifest, AddonCatalog::is_searchable), ["find"]);
}

#[test]
fn manifest_without_an_id_is_refused() {
    assert!(parser::manifest(r#"{"name":"No id"}"#).is_err());
}

#[test]
fn addons_decide_what_is_on_home() {
    let manifest = parser::manifest(r#"
        {"id":"a","name":"A","catalogs":[
          {"type":"movie","id":"plain"},
          {"type":"movie","id":"hidden","showInHome":false},
          {"type":"movie","id":"genre","extra":[{"name":"genre","isRequired":true,"options":["Drama"],"default":"Drama"}]},
          {"type":"movie","id":"ask","extra":[{"name":"genre","isRequired":true,"options":["Drama"]}]}]}"#).unwrap();
    assert_eq!(ids(&manifest, AddonCatalog::is_for_home), ["plain", "genre"]);
    assert!(manifest.catalogs[1].is_browsable());
    assert_eq!(manifest.catalogs[2].default_genre(), Some("Drama"));
}

#[test]
fn bad_catalogue_entries_are_skipped_but_still_counted_for_paging() {
    let (items, raw) = parser::catalog_items(r#"
        {"metas":[{"id":"1","type":"movie","name":"One","imdbRating":7.5,"posterShape":"square"},
                  {"id":"1","type":"movie","name":"One again"},{"id":"2","type":"movie"},null,"text",
                  {"id":"3","type":"movie","name":"Three","poster":{"wrong":"type"}}]}"#).unwrap();
    assert_eq!(raw, 6);
    assert_eq!(items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["One", "Three"]);
    assert_eq!((items[0].rating.as_deref(), items[0].shape), (Some("7.5"), ArtworkShape::Square));
    assert_eq!(items[1].poster, None);
}

#[test]
fn series_details_sort_episodes_and_put_specials_last() {
    let details = parser::details(r#"
        {"meta":{"id":"s","type":"series","name":"Show","cast":["A","B"],"director":"C, D",
          "videos":[{"id":"s:2:1","title":"Later","season":2,"episode":1},
                    {"id":"s:0:1","title":"Special","season":0,"episode":1},
                    {"id":"s:1:2","name":"Second","season":1,"number":2},
                    {"id":"s:1:1","season":1,"episode":1,"released":"2020-01-01T00:00:00.000Z"}]}}"#, "Test").unwrap().unwrap();
    assert_eq!(details.seasons(), [1, 2, 0]);
    let first = details.episodes.iter().find(|e| e.id == "s:1:1").unwrap();
    assert_eq!((first.title.as_str(), first.released), ("Episode 1", date("2020-01-01T00:00:00Z")));
    assert_eq!(details.directors, ["C", "D"]);
}

#[test]
fn an_empty_meta_means_the_addon_does_not_know_the_title() {
    assert_eq!(parser::details(r#"{"meta":{}}"#, "Test").unwrap(), None);
}

#[test]
fn trailers_come_from_addons() {
    let details = parser::details(r#"{"meta":{"id":"tt1","type":"movie","name":"M","trailers":[{"source":"abcdefghijk","type":"Trailer"},{"source":"../../evil"}],"trailerStreams":[{"title":"M","ytId":"abcdefghijk"}]}}"#, "A");
    let trailers = details.unwrap().unwrap().trailers;
    assert_eq!(trailers.iter().map(Trailer::page).collect::<Vec<_>>(), ["https://www.youtube.com/watch?v=abcdefghijk"]);
}

#[test]
fn sources_are_sorted_by_what_can_play_them() {
    let streams = parser::streams(r#"
        {"streams":[
          {"url":"https://cdn.example/a.mkv","name":"HD","title":"File","behaviorHints":{"videoSize":1000,
            "proxyHeaders":{"request":{"Referer":"https://r.example","X-Key":"1","Bad":"a\r\nInjected: 1"}}},
            "subtitles":[{"url":"https://cdn.example/a.srt","lang":"eng"},{"url":"file:///C:/x.srt","lang":"eng"}]},
          {"infoHash":"abc"},{"url":"magnet:?xt=1"},{"externalUrl":"https://shop.example"},{"ytId":"y"},
          {"nzbUrl":"https://n.example/x.nzb"},{"clientResolve":{"type":"debrid"}},
          {"url":"file:///C:/Windows/win.ini"},{"externalUrl":"calc:run"},{"name":"nothing"}]}"#, "Test").unwrap();
    use SourceKind::*;
    assert_eq!(streams.iter().map(|s| s.kind).collect::<Vec<_>>(), [Direct, Torrent, Torrent, External, YouTube, Usenet, Unsupported, Unsupported, Unsupported]);
    assert!(streams.iter().filter(|s| !matches!(s.kind, Direct | External)).all(|s| s.url.is_none()));
    assert_eq!(streams[0].request_headers.keys().collect::<Vec<_>>(), ["Referer", "X-Key"]);
    assert!(streams[0].needs_unsupported_headers());
    assert_eq!((streams[0].size_bytes, streams[0].subtitles.len()), (Some(1000), 1));
}

#[tokio::test]
async fn paging_continues_from_what_the_addon_sent() {
    let web = Web::default();
    web.set("GET /catalog/movie/top.json", r#"{"metas":[{"id":"1","type":"movie","name":"One"},{"id":"bad"}]}"#);
    web.set("GET /catalog/movie/top/skip=2.json", r#"{"metas":[]}"#);
    let client = AddonClient::new(web.http());
    let source = CatalogRef { addon: InstalledAddon::new("https://a.example/manifest.json"), catalog: catalog("top", vec![extra("skip", false, &[])]) };
    let first = client.catalog(&source, 0, None, None).await.unwrap();
    assert_eq!((first.items.len(), first.next), (1, Some(2)));
    assert_eq!(client.catalog(&source, 2, None, None).await.unwrap().next, None);
}

#[tokio::test]
async fn unreadable_manifests_become_a_readable_error() {
    for body in ["<html>", "[]", "null", r#"{"id":5}"#] {
        let web = Web::default();
        web.set("GET /manifest.json", body);
        assert!(AddonClient::new(web.http()).manifest("https://a.example/manifest.json").await.is_err(), "{body}");
    }
}

#[tokio::test]
async fn addons_install_persist_and_answer() {
    let (folder, web) = (Folder::new(), Web::default());
    web.set("GET /manifest.json", r#"{"id":"x","name":"Test","version":"1","types":["movie"],"resources":["catalog","meta","stream","subtitles"],
        "catalogs":[{"type":"movie","id":"top","name":"Top"}]}"#);
    web.set("GET /meta/movie/f.json", r#"{"meta":{"id":"f","type":"movie","name":"Film","runtime":"90 min"}}"#);
    web.set("GET /subtitles/movie/f.json", r#"{"subtitles":[{"url":"https://a.example/f.srt","lang":"eng"}]}"#);
    let client = Arc::new(AddonClient::new(web.http()));
    let store = AddonStore::new(&folder, client.clone());
    store.install("a.example").await.unwrap();
    assert!(store.install("https://a.example/manifest.json").await.is_err());

    let reopened = AddonStore::new(&folder, client.clone());
    assert!(reopened.home_catalogs().is_empty());
    reopened.ensure_loaded().await;
    assert_eq!(reopened.home_catalogs().iter().map(CatalogRef::title).collect::<Vec<_>>(), ["Top · Movies"]);
    assert_eq!(reopened.details(&MediaItem::new("f", "movie", "Film")).await.unwrap().unwrap().runtime.as_deref(), Some("90 min"));
    assert_eq!(reopened.subtitles("movie", "f").await.len(), 1);
    assert_eq!(reopened.sources_for(&PlaybackTarget::movie(MediaItem::new("x", "movie", ""), "f")).len(), 1);
    assert!(reopened.sources_for(&PlaybackTarget::movie(MediaItem::new("x", "series", ""), "s")).is_empty());

    reopened.set_enabled("https://a.example/manifest.json", false).unwrap();
    assert!(reopened.home_catalogs().is_empty());
    assert!(!AddonStore::new(&folder, client).all()[0].enabled);
}

#[tokio::test]
async fn an_unreachable_addon_reports_why_and_stays_installed() {
    let folder = Folder::new();
    std::fs::write(folder.join("addons.json"), r#"[{"ManifestUrl":"https://gone.example/manifest.json","Enabled":true}]"#).unwrap();
    let store = AddonStore::new(&folder, Arc::new(AddonClient::new(Web::default().http())));
    store.ensure_loaded().await;
    assert_eq!(store.all().iter().map(|a| a.error.clone()).collect::<Vec<_>>(), [Some("The add-on answered with error 404.".into())]);
}
