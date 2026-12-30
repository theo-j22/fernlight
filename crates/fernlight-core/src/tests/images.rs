use super::*;
use crate::testing::*;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Default)]
struct Host {
    requests: Arc<AtomicUsize>,
    gate: Option<Arc<tokio::sync::Notify>>,
}

impl Host {
    fn cache(&self, folder: &Folder) -> ImageCache {
        let me = self.clone();
        ImageCache::new(folder.to_path_buf(), Http::fake(move |request| {
            me.requests.fetch_add(1, Ordering::SeqCst);
            let (path, gate) = (request.url().path().to_owned(), me.gate.clone());
            async move {
                if let Some(gate) = gate {
                    gate.notified().await;
                }
                match path.as_str() {
                    "/missing" => reply(404, ""),
                    "/page" => reply_with(200, "<html>", &[("content-type", "text/html")]),
                    _ => reply_with(200, vec![0; 100], &[]),
                }
            }
        }))
    }

    fn asked(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

fn files(folder: &Folder) -> Vec<PathBuf> {
    std::fs::read_dir(&**folder).unwrap().map(|f| f.unwrap().path()).collect()
}

#[tokio::test]
async fn a_picture_is_downloaded_once_and_survives_a_restart() {
    let (folder, host) = (Folder::new(), Host::default());
    for _ in 0..2 {
        assert_eq!(host.cache(&folder).get("https://art.test/a").await.unwrap().len(), 100);
    }
    assert_eq!(host.asked(), 1);
}

#[tokio::test]
async fn cards_that_want_the_same_picture_share_one_download() {
    let gate = Arc::new(tokio::sync::Notify::new());
    let (folder, host) = (Folder::new(), Host { gate: Some(gate.clone()), ..Host::default() });
    let cache = host.cache(&folder);
    let open = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        gate.notify_one();
    };
    let (first, second, ()) = tokio::join!(cache.get("https://art.test/a"), cache.get("https://art.test/a"), open);
    assert!(first.is_some() && second.is_some());
    assert_eq!(host.asked(), 1);
}

#[tokio::test]
async fn anything_but_a_picture_from_the_web_gives_nothing() {
    let (folder, host) = (Folder::new(), Host::default());
    for url in ["", r"\\server\share\a.png", "file:///etc/hosts", "https://art.test/missing", "https://art.test/page"] {
        assert_eq!(host.cache(&folder).get(url).await, None, "{url}");
    }
    assert!(files(&folder).is_empty());
}

#[tokio::test]
async fn trimming_drops_what_was_shown_longest_ago() {
    let (folder, host) = (Folder::new(), Host::default());
    let cache = ImageCache { most: 250, ..host.cache(&folder) };
    cache.get("https://art.test/old").await;
    let before = std::time::SystemTime::now() - Duration::from_secs(2 * 86_400);
    for file in files(&folder) {
        std::fs::File::options().write(true).open(file).unwrap().set_times(std::fs::FileTimes::new().set_accessed(before)).unwrap();
    }
    cache.get("https://art.test/b").await;
    cache.get("https://art.test/c").await;
    cache.trim();
    assert_eq!(files(&folder).len(), 2);
    cache.get("https://art.test/b").await;
    assert_eq!(host.asked(), 3);
    cache.get("https://art.test/old").await;
    assert_eq!(host.asked(), 4);
}

#[tokio::test]
async fn takes_a_smaller_picture_when_the_large_one_is_missing() {
    let (folder, web) = (Folder::new(), Web::default());
    web.set("GET /vi/abcdefghijk/hqdefault.jpg", "12");
    let images = ImageCache::new(folder.to_path_buf(), web.http());
    assert_eq!(images.get(&youtube::wide_picture("abcdefghijk")).await.unwrap(), "12");
    let names: Vec<_> = web.asked().iter().map(|a| file_name(a.url.path()).to_owned()).collect();
    assert_eq!(names, ["hq720.jpg", "sddefault.jpg", "hqdefault.jpg"]);
    assert_eq!(images.get("https://p.test/hq720.jpg").await, None);
    assert_eq!(web.asked().len(), 4);
}
