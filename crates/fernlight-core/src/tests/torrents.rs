use super::testing::Seed;
use super::*;
use crate::testing::Folder;
use std::sync::Mutex;

const HASH: &str = "0123456789abcdef0123456789ABCDEF01234567";

#[test]
fn links_keep_the_hash_trackers_and_file() {
    let sources = ["tracker:udp://a.example:80/announce".into(), format!("dht:{HASH}"), "tracker:file:///c:/x".into()];
    let link = TorrentLink::from_stream(HASH, &sources, Some(3)).unwrap();
    assert_eq!((link.info_hash.to_lowercase(), link.file_index), (HASH.to_lowercase(), Some(3)));
    assert_eq!(link.trackers, ["udp://a.example:80/announce"]);
    assert_eq!(TorrentLink::from_stream("not a hash", &[], None), None);
    let magnet = TorrentLink::from_magnet(&format!("magnet:?xt=urn:btih:{HASH}&tr=http%3A%2F%2Fa.example%2Fannounce")).unwrap();
    assert_eq!((magnet.info_hash.to_lowercase(), magnet.trackers), (HASH.to_lowercase(), vec!["http://a.example/announce".to_owned()]));
    assert_eq!(TorrentLink::from_magnet("https://a.example"), None);
}

fn episode(number: i32) -> Episode {
    Episode { season: Some(1), number: Some(number), ..Episode::default() }
}

fn files(all: &[(&str, i64)]) -> Vec<(String, i64)> {
    all.iter().map(|(name, size)| ((*name).into(), *size)).collect()
}

#[test]
fn chooses_a_video_and_never_another_kind_of_file() {
    let all = files(&[("Show/readme.exe", 900), ("Show/Show.S01E01.mkv", 50), ("Show/show 1x02.mp4", 40), ("Show/Extras.mkv", 70)]);
    assert_eq!(choose(&all, Some(1), None, None, false), Some(1));
    assert_eq!(choose(&all, Some(0), None, None, false), Some(3));
    assert_eq!(choose(&all, None, Some("SHOW 1x02.mp4"), None, false), Some(2));
    assert_eq!(choose(&all, None, None, Some(&episode(1)), false), Some(1));
    assert_eq!(choose(&all, None, None, Some(&episode(2)), false), Some(2));
    assert_eq!(choose(&files(&[("a.exe", 1)]), Some(0), Some("a.exe"), None, false), None);
}

#[test]
fn an_unclear_file_is_not_guessed_for_debrid() {
    let all = files(&[("Pack/first part.mkv", 9), ("Pack/second part.mkv", 5)]);
    assert_eq!(choose(&all, None, None, Some(&episode(2)), true), None);
    assert_eq!(choose(&all, None, None, Some(&episode(2)), false), Some(0));
    assert_eq!(choose(&all[..1], None, None, Some(&episode(2)), true), Some(0));
}

/// Everything on this PC: one program shares a file, a tracker names it, and the player's side reads it.
#[tokio::test(flavor = "multi_thread")]
async fn plays_from_another_program_and_cleans_up() {
    let (seed, folder) = (Seed::start().await, Folder::new());
    let playing = TorrentVideo::open(&folder, &seed.link, None, None).await.unwrap();
    assert_eq!(playing.file_name, "film.mkv");
    let read = async |from: usize| {
        let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(60)).build().unwrap();
        let answer = client.get(playing.url()).header("Range", format!("bytes={from}-")).send().await.unwrap();
        assert_eq!(answer.status(), 206);
        answer.bytes().await.unwrap()
    };
    // First the end, as a player does to find the index, then the whole from the start.
    assert!(read(5_900_000).await == seed.video[5_900_000..]);
    assert!(read(0).await == seed.video[..]);
    TorrentVideo::clean_up(&folder); // Must leave alone what is in use, on Windows by its lock.
    assert_eq!(std::fs::read_dir(&*folder).unwrap().count(), 1);
    drop(playing);
    for _ in 0..500 {
        if std::fs::read_dir(&*folder).unwrap().count() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("The files are still there.");
}

#[tokio::test(flavor = "multi_thread")]
async fn saves_the_whole_video_and_can_go_on_after_a_stop() {
    let (seed, folder) = (Seed::start().await, Folder::new());
    let started = tokio::sync::Notify::new();
    tokio::select! {
        saved = save(&seed.link, None, None, &folder, |_| started.notify_one(), |_| Ok(())) => assert!(saved.is_ok()),
        () = started.notified() => {}
    }
    let (last, missing) = (Mutex::new(0), Mutex::new(None));
    let path = tokio::time::timeout(Duration::from_secs(60), save(&seed.link, None, None, &folder, |p| *last.hold() = p.bytes, |needed| { *missing.hold() = Some(needed); Ok(()) }));
    let path = path.await.unwrap().unwrap();
    assert!(std::fs::read(path).unwrap() == seed.video);
    assert_eq!(*last.hold(), seed.video.len() as i64);
    assert!(missing.hold().unwrap() <= seed.video.len() as u64);
}
