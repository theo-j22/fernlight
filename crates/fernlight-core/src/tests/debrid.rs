use super::*;
use std::sync::Arc;
use crate::sources::{SourceTag, TagGroup};
use crate::testing::Web;

const HASH: &str = "0123456789abcdef0123456789abcdef01234567";

fn torrent() -> StreamSource {
    let link = TorrentLink { info_hash: HASH.into(), trackers: vec!["udp://a.example:80".into()], file_index: None };
    StreamSource { kind: SourceKind::Torrent, addon_name: "Add-on".into(), torrent: Some(link), ..StreamSource::default() }
}

fn second() -> Episode {
    Episode { id: "tt5:1:2".into(), title: "Two".into(), season: Some(1), number: Some(2), ..Episode::default() }
}

fn resolver(web: &Web, service: &str, torrents: bool) -> SourceResolver {
    let connections = Connections { keys: [(format!("debrid:{service}"), "secret".to_owned())].into(), ..Connections::default() };
    SourceResolver::new(web.http(), Arc::new(move || connections.clone()), move || torrents, || true)
}

#[tokio::test]
async fn torbox_marks_and_resolves_what_it_has() {
    let web = Web::default();
    web.set("POST /v1/api/torrents/checkcached", &format!(r#"{{"success":true,"data":{{"{HASH}":{{"name":"x"}}}}}}"#));
    web.set("POST /v1/api/torrents/createtorrent", r#"{"success":true,"data":{"torrent_id":12}}"#);
    web.set("GET /v1/api/torrents/mylist", r#"{"data":{"files":[{"id":3,"name":"Show/Show.S01E01.mkv","short_name":"Show.S01E01.mkv","size":9},{"id":4,"name":"Show/Show.S01E02.mkv","short_name":"Show.S01E02.mkv","size":5}]}}"#);
    web.set("GET /v1/api/torrents/requestdl", r#"{"data":"https://cdn.example/file"}"#);
    let resolver = resolver(&web, "torbox", false);
    let marked = resolver.mark(vec![torrent()]).await.remove(0);
    assert_eq!(marked.ready_at.as_deref(), Some("TorBox"));
    assert!(!resolver.needs_consent(&marked));
    assert!(SourceTag::of(&marked).contains(&SourceTag::new(TagGroup::Kind, "TorBox")));

    let found = resolver.resolve(marked.clone(), Some(&second())).await.unwrap();
    assert_eq!((found.url.as_deref(), found.file_name.as_deref(), found.torrent), (Some("https://cdn.example/file"), Some("Show.S01E02.mkv"), None));
    assert!(web.last().contains("file_id=4"));
    let asked = web.asked().len();
    resolver.resolve(marked, Some(&second())).await.unwrap(); // The link is still fresh.
    assert_eq!(web.asked().len(), asked);
}

#[tokio::test]
async fn a_torrent_is_only_joined_with_consent_and_without_a_promise() {
    let web = Web::default();
    web.set_status("POST /v1/api/torrents/createtorrent", 409, "");
    assert!(resolver(&web, "torbox", false).needs_consent(&torrent()));
    assert!(resolver(&web, "torbox", false).resolve(torrent(), None).await.is_err());
    assert!(resolver(&web, "torbox", true).resolve(StreamSource { ready_at: Some("TorBox".into()), ..torrent() }, None).await.is_err());
    assert!(resolver(&web, "torbox", true).resolve(torrent(), None).await.unwrap().torrent.is_some());
}

#[tokio::test]
async fn premiumize_answers_errors_inside_success() {
    let web = Web::default();
    web.set("POST /api/cache/check", r#"{"status":"success","response":[true]}"#);
    web.set("POST /api/transfer/directdl", r#"{"status":"success","content":[{"path":"a/film.mkv","size":7,"link":"https://p.example/1"},{"path":"a/x.txt","size":1,"link":"https://p.example/2"}]}"#);
    let resolver = resolver(&web, "premiumize", false);
    assert_eq!(resolver.mark(vec![torrent()]).await[0].ready_at.as_deref(), Some("Premiumize"));
    assert_eq!(resolver.resolve(torrent(), None).await.unwrap().url.as_deref(), Some("https://p.example/1"));
    web.set("POST /api/cache/check", r#"{"status":"error","message":"no"}"#);
    assert_eq!(resolver.mark(vec![torrent()]).await[0].ready_at, None);
}

#[tokio::test]
async fn realdebrid_removes_what_is_not_ready() {
    for (status, ready) in [("downloaded", true), ("queued", false)] {
        let web = Web::default();
        web.set("POST /rest/1.0/torrents/addMagnet", r#"{"id":"R1"}"#);
        web.set("GET /rest/1.0/torrents/info/R1", &format!(r#"{{"status":"{status}","files":[{{"id":1,"path":"/film.mkv","bytes":5}}],"links":["https://r.example/l"]}}"#));
        web.set_status("POST /rest/1.0/torrents/selectFiles/R1", 204, "");
        web.set_status("DELETE /rest/1.0/torrents/delete/R1", 204, "");
        web.set("POST /rest/1.0/unrestrict/link", r#"{"download":"https://r.example/film","filename":"film.mkv","filesize":5}"#);
        let found = resolver(&web, "realdebrid", false).resolve(torrent(), None).await;
        assert_eq!(found.ok().and_then(|f| f.url).as_deref(), ready.then_some("https://r.example/film"));
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        assert_eq!(web.asked().iter().any(|a| a.what.starts_with("DELETE")), !ready, "{status}");
    }
}
