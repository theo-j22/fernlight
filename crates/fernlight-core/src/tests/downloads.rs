use super::*;
use crate::torrents::TorrentLink;
use crate::testing::*;
use tokio::sync::Semaphore;

fn at(seconds: i64) -> Time {
    date("2026-12-22T12:00:00Z").unwrap() + chrono::TimeDelta::seconds(seconds)
}

fn film(id: &str, name: &str) -> PlaybackTarget {
    PlaybackTarget::movie(MediaItem::new(id, "movie", name), id)
}

fn usual() -> PlaybackTarget {
    film("tt1", "A: Film?")
}

fn part(number: i32) -> PlaybackTarget {
    let episode = Episode { id: format!("tt9:1:{number}"), title: format!("Part {number}"), season: Some(1), number: Some(number), ..Episode::default() };
    PlaybackTarget::episode(MediaItem::new("tt9", "series", "Show"), episode)
}

fn link(path: &str) -> StreamSource {
    StreamSource::direct("Test", &format!("https://files.example/{path}"))
}

/// A server that breaks off at the given place, and waits after the first piece if told to.
#[derive(Clone, Default)]
struct Server(Arc<Mutex<Behaviour>>);

#[derive(Default)]
struct Behaviour {
    starts: Vec<usize>,
    break_after: Option<usize>,
    ignores_ranges: bool,
    content_type: Option<&'static str>,
    hold: Option<Arc<Semaphore>>,
}

fn video() -> Vec<u8> {
    (0..1_000_000usize).map(|i| (i * 7 / 3) as u8).collect()
}

impl Server {
    fn http(&self) -> Http {
        let me = self.0.clone();
        Http::fake(move |request| {
            let name = request.url().path().trim_start_matches('/').to_owned();
            let file = match name.as_str() {
                "film.mp4" => video(),
                "a.srt" => b"1\n00:00:01,000 --> 00:00:02,000\nHi".to_vec(),
                _ => vec![],
            };
            let mut me = me.hold();
            let range = request.headers().get("range").and_then(|r| r.to_str().ok()?.trim_start_matches("bytes=").split('-').next()?.parse().ok());
            let from = range.filter(|_| !me.ignores_ranges).unwrap_or(0);
            if name == "film.mp4" {
                me.starts.push(from);
            }
            let until = me.break_after.map_or(file.len(), |n| file.len().min(from + n));
            let mut response = http::Response::builder().status(if file.is_empty() { 404 } else if from > 0 { 206 } else { 200 });
            if let Some(kind) = me.content_type {
                response = response.header("content-type", kind);
            }
            if !file.is_empty() {
                response = response.header("content-length", file.len() - from);
            }
            if from > 0 {
                response = response.header("content-range", format!("bytes {from}-{}/{}", file.len() - 1, file.len()));
            }
            let hold = me.hold.clone();
            let pieces = futures::stream::try_unfold(from, move |place| {
                let piece = file[place.min(until)..until.min(place + 100_000)].to_vec();
                let (whole, hold) = (until == file.len(), hold.clone().filter(|_| place > from));
                async move {
                    if let Some(hold) = hold {
                        hold.acquire().await.unwrap().forget();
                    }
                    match piece.len() {
                        0 if whole => Ok(None),
                        0 => Err(std::io::Error::other("broken")),
                        n => Ok(Some((piece, place + n))),
                    }
                }
            });
            let response = response.body(reqwest::Body::wrap_stream(pieces)).unwrap();
            async { Ok(response.into()) }
        })
    }
}

struct Place {
    root: Folder,
    server: Server,
}

impl Place {
    fn new() -> Self {
        Self { root: Folder::new(), server: Server::default() }
    }

    fn videos(&self) -> PathBuf {
        self.root.join("videos")
    }

    fn help(&self) -> DownloadHelp {
        let folder = self.videos();
        DownloadHelp { retry_delay: |_| Duration::from_millis(5), ..DownloadHelp::new(move || folder.clone()) }
    }

    fn manager(&self) -> Arc<DownloadManager> {
        self.with(self.help())
    }

    fn with(&self, help: DownloadHelp) -> Arc<DownloadManager> {
        DownloadManager::new(&self.root, self.server.http(), help)
    }
}

async fn wait(manager: &DownloadManager, id: &str, until: impl Fn(&Download) -> bool) -> Download {
    for _ in 0..3000 {
        if let Some(found) = manager.all().into_iter().find(|d| d.id == id && until(d)) {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("Still {:?}", manager.all().iter().find(|d| d.id == id));
}

fn is(state: DownloadState) -> impl Fn(&Download) -> bool {
    move |d| d.state == state
}

#[tokio::test]
async fn saves_a_video_with_its_subtitles_and_deletes_both() {
    let place = Place::new();
    let track = |url: &str, language: &str| SubtitleTrack { url: url.into(), language: language.into(), name: None };
    let found = vec![track("https://files.example/a.srt", "eng"), track("https://files.example/gone.srt", "ger")];
    let manager = place.with(DownloadHelp { subtitles: Box::new(move |_| { let found = found.clone(); Box::pin(async { found }) }), ..place.help() });
    let id = manager.add(&usual(), &link("film.mp4"), "", at(0)).unwrap().id;
    let done = wait(&manager, &id, is(DownloadState::Done)).await;

    assert_eq!(Path::new(&done.file), place.videos().join("A Film").join("A Film.mp4"));
    assert!(std::fs::read(&done.file).unwrap() == video());
    let local = manager.find(&usual(), "").unwrap().local();
    assert_eq!(local.url.unwrap(), file_url(&done.file));
    assert_eq!(local.subtitles.len(), 1);
    assert!(local.subtitles[0].url.ends_with("A%20Film.eng.1.srt"), "{}", local.subtitles[0].url);
    assert!(manager.find(&usual(), "someone else").is_none());
    assert!(place.manager().find(&usual(), "").is_some()); // Also after a restart.

    manager.remove(&id);
    assert!(manager.all().is_empty());
    for _ in 0..200 {
        if std::fs::read_dir(place.videos()).unwrap().count() == 0 { return; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("The files are still there.");
}

#[tokio::test]
async fn goes_on_where_the_connection_broke() {
    let place = Place::new();
    place.server.0.hold().break_after = Some(300_000);
    let manager = place.manager();
    let id = manager.add(&usual(), &link("film.mp4"), "", at(0)).unwrap().id;
    let done = wait(&manager, &id, is(DownloadState::Done)).await;
    assert!(std::fs::read(done.file).unwrap() == video());
    assert_eq!(place.server.0.hold().starts[..2], [0, 300_000]);
}

#[tokio::test]
async fn starts_over_when_the_server_cannot_resume() {
    let place = Place::new();
    {
        let mut b = place.server.0.hold();
        (b.break_after, b.ignores_ranges) = (Some(700_000), true);
    }
    let manager = place.manager();
    let id = manager.add(&usual(), &link("film.mp4"), "", at(0)).unwrap().id;
    wait(&manager, &id, |d| d.problem.is_some()).await;
    place.server.0.hold().break_after = None;
    let done = wait(&manager, &id, is(DownloadState::Done)).await;
    assert!(std::fs::read(done.file).unwrap() == video());
}

#[tokio::test]
async fn says_why_it_cannot_go_on() {
    for (path, kind, problem) in [
        ("gone.mp4", None, "does not work any more"), ("film.mp4", Some("text/html"), "web page"), ("film.mp4", Some("application/vnd.apple.mpegurl"), "many pieces"),
    ] {
        let place = Place::new();
        place.server.0.hold().content_type = kind;
        let manager = place.manager();
        let id = manager.add(&usual(), &link(path), "", at(0)).unwrap().id;
        let failed = wait(&manager, &id, is(DownloadState::Failed)).await;
        assert!(failed.problem.as_ref().unwrap().contains(problem), "{:?}", failed.problem);
        assert!(!Path::new(&failed.file).exists());
    }
}

#[tokio::test]
async fn pauses_goes_on_and_survives_a_restart() {
    let place = Place::new();
    place.server.0.hold().hold = Some(Arc::new(Semaphore::new(0)));
    let manager = place.manager();
    let id = manager.add(&usual(), &link("film.mp4"), "", at(0)).unwrap().id;
    wait(&manager, &id, |d| d.bytes > 0).await;
    manager.pause(&id);
    let paused = wait(&manager, &id, is(DownloadState::Paused)).await;
    assert!(!manager.has_active());
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(manager.all()[0].state, DownloadState::Paused);
    assert!(Path::new(&format!("{}.part", paused.file.display())).exists());

    manager.resume(&id);
    wait(&manager, &id, is(DownloadState::Running)).await;
    manager.stop().await;
    place.server.0.hold().hold = None;
    let next = place.manager();
    assert!(next.has_active());
    next.start();
    let done = wait(&next, &id, is(DownloadState::Done)).await;
    assert!(std::fs::read(done.file).unwrap() == video());
}

#[tokio::test]
async fn runs_two_at_a_time_in_order_and_replaces_the_same_title() {
    use DownloadState::{Running, Waiting};
    let place = Place::new();
    place.server.0.hold().hold = Some(Arc::new(Semaphore::new(0)));
    let manager = place.manager();
    let ids: Vec<_> = (1..4).map(|i| manager.add(&film(&format!("tt{i}"), &format!("Film {i}")), &link("film.mp4"), "", at(i)).unwrap().id).collect();
    let state = |id: &String| manager.all().into_iter().find(|d| d.id == *id).unwrap().state;
    assert_eq!(ids.iter().map(state).collect::<Vec<_>>(), [Running, Running, Waiting]);
    manager.remove(&ids[0]);
    wait(&manager, &ids[2], is(Running)).await;
    let again = manager.add(&film("tt2", "Film 2"), &link("film.mp4"), "", at(0)).unwrap();
    assert_eq!(manager.all().len(), 2);
    assert!(!manager.all().iter().any(|d| d.id == ids[1]));
    assert_ne!(again.id, ids[1]);
    manager.stop().await;
}

#[tokio::test]
async fn resolves_links_again_for_each_attempt() {
    let (place, asked) = (Place::new(), Arc::new(Mutex::new(0)));
    let count = asked.clone();
    let resolve: Resolve = Box::new(move |source, _| {
        *count.hold() += 1;
        let first = *count.hold() == 1;
        Box::pin(async move { if first { Err(Error::temporary("offline")) } else { Ok(StreamSource { url: Some("https://files.example/film.mp4".into()), ..source }) } })
    });
    let manager = place.with(DownloadHelp { resolve, ..place.help() });
    let torrent = StreamSource {
        kind: SourceKind::Torrent, file_name: Some("x.avi".into()), torrent: Some(TorrentLink { info_hash: "a".repeat(40), ..TorrentLink::default() }), ..StreamSource::default()
    };
    let id = manager.add(&usual(), &torrent, "", at(0)).unwrap().id;
    let done = wait(&manager, &id, is(DownloadState::Done)).await;
    assert_eq!(*asked.hold(), 2);
    assert!(done.file.extension().is_some_and(|e| e == "avi"));
}

#[tokio::test(flavor = "multi_thread")]
async fn saves_a_torrent() {
    let (seed, place) = (crate::torrents::testing::Seed::start().await, Place::new());
    let manager = place.manager();
    let source = StreamSource { kind: SourceKind::Torrent, torrent: Some(seed.link.clone()), ..StreamSource::default() };
    let id = manager.add(&usual(), &source, "", at(0)).unwrap().id;
    let done = wait(&manager, &id, |d| matches!(d.state, DownloadState::Done | DownloadState::Failed)).await;
    assert_eq!(done.problem, None);
    assert!(std::fs::read(done.file).unwrap() == seed.video);
    assert_eq!(std::fs::read_dir(place.root.join("saving")).unwrap().count(), 0);
}

#[tokio::test]
async fn lists_saved_episodes_that_follow_without_a_gap() {
    let place = Place::new();
    let manager = place.manager();
    for number in [1, 2, 4] {
        let id = manager.add(&part(number), &link("film.mp4"), "", at(0)).unwrap().id;
        wait(&manager, &id, is(DownloadState::Done)).await;
    }
    let first = manager.find(&part(1), "").unwrap();
    assert_eq!(manager.following(&first).iter().map(|e| e.number.unwrap()).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(manager.of(&part(1).item, "").len(), 3);
    assert!(Path::new(&manager.find(&part(4), "").unwrap().file).ends_with("Show/Show S01E04 Part 4.mp4"));
}

#[test]
fn names_are_safe_and_live_streams_are_refused() {
    assert_eq!(file_name_for(&film("tt1", "CON"), &link("x")), Path::new("_CON/_CON.mkv"));
    assert_eq!(file_name_for(&film("tt1", "../.."), &link("x.exe")), Path::new("Video/Video.mkv"));
    assert!(why_not(&link("live/index.m3u8?x=1")).is_some());
    assert!(why_not(&StreamSource::direct("Test", "file:///c:/x.mkv")).is_some());
    assert!(why_not(&link("film.mp4")).is_none());
}

#[test]
fn prefers_wished_subtitles() {
    let track = |i: &str, language: &str| SubtitleTrack { url: format!("https://a.example/{i}"), language: language.into(), name: None };
    let found: Vec<_> = ["eng", "eng", "ger", "eng", "eng", "ger", "fre"].iter().enumerate().map(|(i, l)| track(&i.to_string(), l)).collect();
    let chosen = choose_subtitles(&[track("own", "jpn")], &found, "en");
    assert_eq!(chosen.iter().map(|s| s.language.as_str()).collect::<Vec<_>>(), ["jpn", "eng", "eng", "eng", "ger", "fre"]);
}
