//! Torrents. One video of a torrent is downloaded in the order it is watched, and handed to a player through an address on
//! this PC. Like any torrent program it also uploads parts to others, for as long as it is open.

use std::io;
use std::net::Ipv4Addr;
use std::num::NonZeroU32;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use librqbit::limits::LimitsConfig;
use librqbit::{AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ManagedTorrent, Session, SessionOptions, TorrentStatsState};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::fail;
use crate::models::Episode;
use crate::relay::{Relay, RelaySource};
use crate::util::*;

/// What an add-on says about a torrent. The file is its number in the torrent, if the add-on knows it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct TorrentLink {
    pub info_hash: String,
    pub trackers: Vec<String>,
    pub file_index: Option<i32>,
}

impl TorrentLink {
    /// Reads a magnet link. Returns none for anything else.
    pub fn from_magnet(url: &str) -> Option<Self> {
        let url = url::Url::parse(url).ok().filter(|u| u.scheme() == "magnet")?;
        let hash = url.query_pairs().filter(|(name, _)| name == "xt" || name.starts_with("xt."))
            .find_map(|(_, value)| hash_of(value.get(..9).filter(|p| p.eq_ignore_ascii_case("urn:btih:")).map(|_| &value[9..])?))?;
        let trackers = url.query_pairs().filter(|(name, _)| name == "tr" || name.starts_with("tr.")).map(|(_, value)| value.into_owned());
        Some(Self { info_hash: hash, trackers: reachable(trackers), file_index: None })
    }

    /// Reads the fields of a stream. Sources are written as "tracker:udp://..." or "dht:...".
    pub fn from_stream(info_hash: &str, sources: &[String], file_index: Option<i32>) -> Option<Self> {
        let trackers = sources.iter().filter_map(|s| s.get(..8).filter(|p| p.eq_ignore_ascii_case("tracker:")).map(|_| s[8..].to_owned()));
        is_hash(info_hash).then(|| Self { info_hash: info_hash.into(), trackers: reachable(trackers), file_index })
    }

    pub fn magnet(&self) -> String {
        self.trackers.iter().fold(format!("magnet:?xt=urn:btih:{}", self.info_hash), |url, tracker| format!("{url}&tr={}", escape(tracker)))
    }
}

fn is_hash(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The hash in hexadecimal digits. Some links write it in base 32.
fn hash_of(text: &str) -> Option<String> {
    if is_hash(text) {
        return Some(text.to_uppercase());
    }
    if text.len() != 32 {
        return None;
    }
    let (mut bits, mut count, mut bytes) = (0u32, 0, vec![]);
    for letter in text.bytes() {
        let value = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".iter().position(|&c| c == letter.to_ascii_uppercase())?;
        bits = bits << 5 | value as u32;
        count += 5;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    Some(hex(&bytes).to_uppercase())
}

fn reachable(trackers: impl Iterator<Item = String>) -> Vec<String> {
    distinct_by(trackers.filter(|t| url::Url::parse(t).is_ok_and(|u| matches!(u.scheme(), "udp" | "http" | "https"))), String::clone)
}

// Choosing a file

const VIDEO_TYPES: [&str; 13] = [".mkv", ".mp4", ".avi", ".m4v", ".mov", ".webm", ".ts", ".m2ts", ".mpg", ".mpeg", ".wmv", ".flv", ".ogv"];

/// By the ending of a name, with its dot and in small letters.
pub fn is_video(extension: &str) -> bool {
    VIDEO_TYPES.contains(&extension)
}

/// Picks the add-on's file if it is a video, else the named one, the episode, or the largest video. Sure means giving up
/// instead of taking the largest video when another could be the episode.
pub fn choose(files: &[(String, i64)], index: Option<i32>, hint: Option<&str>, episode: Option<&Episode>, sure: bool) -> Option<usize> {
    static CODE: OnceLock<Regex> = OnceLock::new();
    let mut videos: Vec<_> = (0..files.len()).filter(|&i| is_video(&extension(&files[i].0))).collect();
    if let Some(known) = index.and_then(|i| usize::try_from(i).ok()).filter(|i| videos.contains(i)) {
        return Some(known);
    }
    if let Some(named) = videos.iter().find(|&&i| hint.is_some_and(|h| file_name(&files[i].0).to_lowercase() == h.to_lowercase())) {
        return Some(*named);
    }
    if let Some((season, number)) = episode.and_then(|e| Some((e.season?, e.number?))) {
        let code = CODE.get_or_init(|| Regex::new(r"[sS](\d{1,2})[ ._-]*[eE](\d{1,3})|\b(\d{1,2})x(\d{2,3})\b").unwrap());
        let is_it = |name: &str| code.captures_iter(name).any(|c| {
            let part = |a, b| c.get(a).or(c.get(b)).and_then(|m| m.as_str().parse::<i32>().ok());
            part(1, 3) == Some(season) && part(2, 4) == Some(number)
        });
        let matching: Vec<_> = videos.iter().copied().filter(|&i| is_it(file_name(&files[i].0))).collect();
        if !matching.is_empty() {
            videos = matching;
        } else if sure && videos.len() > 1 {
            return None;
        }
    }
    videos.into_iter().rev().max_by_key(|&i| files[i].1)
}

// Downloading

const UPLOAD_LIMIT: u32 = 1024 * 1024; // Bytes per second, so that it does not fill the connection.
const SPARE_SPACE: u64 = 512 * 1024 * 1024;
const SEARCH_TIME: Duration = Duration::from_secs(90);

async fn session(folder: &Path) -> anyhow::Result<Arc<Session>> {
    // Connects to others but does not wait for them, so neither the firewall nor the router has to be opened.
    Session::new_with_opts(folder.into(), SessionOptions {
        dht: Some(DhtSessionConfig { persistence: None, ..DhtSessionConfig::default() }),
        listen: None,
        persistence: None,
        disable_local_service_discovery: true,
        ratelimits: LimitsConfig { upload_bps: NonZeroU32::new(UPLOAD_LIMIT), download_bps: None },
        ..SessionOptions::default()
    }).await
}

struct Found {
    torrent: Arc<ManagedTorrent>,
    file: usize,
    name: String,
    path: PathBuf,
    length: u64,
}

/// Finds others who have the torrent and starts it, but leaves out every file except the video.
async fn find_video(session: &Arc<Session>, link: &TorrentLink, hint: Option<&str>, episode: Option<&Episode>, folder: &Path) -> Result<Found> {
    let explain = |error: anyhow::Error| Error::new(format!("This torrent could not be opened. {error}"));
    let look = AddTorrentOptions { list_only: true, ..AddTorrentOptions::default() };
    let searching = session.add_torrent(AddTorrent::from_url(link.magnet()), Some(look));
    let listed = match tokio::time::timeout(SEARCH_TIME, searching).await {
        Ok(Ok(AddTorrentResponse::ListOnly(listed))) => listed,
        Ok(Err(error)) => return Err(explain(error)),
        Ok(Ok(_)) => fail!("This torrent could not be opened."),
        Err(_) => fail!("Nobody who shares this torrent could be reached."),
    };
    let files: Vec<_> = listed.info.iter_file_details().map(|f| (f.filename.to_pathbuf(), f.len)).collect();
    let names: Vec<_> = files.iter().map(|(path, length)| (path.to_string_lossy().into_owned(), *length as i64)).collect();
    let Some(file) = choose(&names, link.file_index, hint, episode, false) else { fail!("This torrent has no video that can be played.") };
    // The names come from strangers.
    let (inside, length) = &files[file];
    if !inside.components().all(|c| matches!(c, Component::Normal(_))) {
        fail!("This torrent has an unsafe file name.");
    }
    let start = AddTorrentOptions {
        only_files: Some(vec![file]),
        overwrite: true,
        output_folder: Some(folder.to_string_lossy().into_owned()),
        initial_peers: Some(listed.seen_peers),
        trackers: Some(link.trackers.clone()),
        ..AddTorrentOptions::default()
    };
    let added = session.add_torrent(AddTorrent::from_bytes(listed.torrent_bytes), Some(start)).await.map_err(explain)?;
    let torrent = added.into_handle().ok_or_else(|| Error::new("This torrent could not be opened."))?;
    Ok(Found { torrent, file, name: file_name(&names[file].0).into(), path: folder.join(inside), length: *length })
}

fn figures(torrent: &ManagedTorrent) -> (i64, i32) {
    torrent.stats().live.map_or((0, 0), |live| ((live.download_speed.mbps * 1024.0 * 1024.0) as i64, live.snapshot.peer_stats.live as i32))
}

/// Ends the torrent when it goes, however that comes about.
struct Seat {
    session: Arc<Session>,
    /// A folder to delete afterwards, and the file that says it is in use.
    folder: Option<(PathBuf, std::fs::File)>,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let (session, folder) = (self.session.clone(), self.folder.take());
        spawn(async move {
            session.stop().await;
            drop(session);
            if let Some((folder, in_use)) = folder {
                drop(in_use);
                for _ in 0..5 {
                    if delete(&folder) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        });
    }
}

/// A video that plays while it is being downloaded. The files are deleted afterwards.
pub struct TorrentVideo {
    // The address closes before the torrent does.
    relay: Relay,
    torrent: Arc<ManagedTorrent>,
    pub file_name: String,
    _seat: Seat,
}

impl TorrentVideo {
    /// Files are kept in a folder of their own inside the given one. Hint is the file name that the add-on gave.
    pub async fn open(root: &Path, link: &TorrentLink, hint: Option<&str>, episode: Option<&Episode>) -> Result<Self> {
        let folder = root.join(random_name());
        std::fs::create_dir_all(&folder)?;
        let in_use = std::fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(0).open(folder.join(IN_USE))?;
        let session = session(&folder).await.map_err(|e| Error::new(format!("This torrent could not be opened. {e}")))?;
        let seat = Seat { session: session.clone(), folder: Some((folder.clone(), in_use)) };
        let found = find_video(&session, link, hint, episode, &folder).await?;
        if free_space(&folder).is_some_and(|free| free < found.length + SPARE_SPACE) {
            fail!("This video needs {:.1} GB of free space on this PC while it plays.", found.length as f64 / 1e9);
        }
        let (torrent, file, length) = (found.torrent.clone(), found.file, found.length);
        // Fails now, and not only once the player asks.
        torrent.wait_until_initialized().await.map_err(|e| Error::new(format!("This torrent could not be opened. {e}")))?;
        let open = RelaySource::Stream(Arc::new(move || {
            let torrent = torrent.clone();
            Box::pin(async move {
                let stream = torrent.stream(file).await.map_err(|e| Error::new(e.to_string()))?;
                Ok((Box::new(stream) as _, length))
            })
        }));
        let relay = Relay::new(Ipv4Addr::LOCALHOST.into(), Ipv4Addr::LOCALHOST.into(), open, "application/octet-stream")?;
        Ok(Self { relay, torrent: found.torrent, file_name: found.name, _seat: seat })
    }

    /// The address for the player.
    pub fn url(&self) -> &str {
        &self.relay.url
    }

    /// Bytes per second, and how many others are connected.
    pub fn figures(&self) -> (i64, i32) {
        figures(&self.torrent)
    }

    /// Removes what an app that ended early has left behind, but nothing that is still in use.
    pub fn clean_up(root: &Path) {
        for old in std::fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
            delete(&old);
        }
    }
}

const IN_USE: &str = "in-use";

fn delete(folder: &Path) -> bool {
    // Fails while another copy of the app has it open.
    match std::fs::remove_file(folder.join(IN_USE)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => false,
        _ => std::fs::remove_dir_all(folder).is_ok(),
    }
}

/// How much of a saved torrent is here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SaveProgress {
    pub bytes: i64,
    pub total: i64,
    pub bytes_per_second: i64,
    pub peers: i32,
}

/// Downloads the whole video into the folder and returns its path. What is there from an earlier attempt is used again.
/// The check gets the number of bytes still missing, and fails if they do not fit.
pub async fn save(
    link: &TorrentLink, hint: Option<&str>, episode: Option<&Episode>, folder: &Path, report: impl Fn(SaveProgress), check: impl Fn(u64) -> Result<()>,
) -> Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let session = session(folder).await.map_err(|e| Error::new(format!("This torrent could not be saved. {e}")))?;
    let _seat = Seat { session: session.clone(), folder: None };
    let found = find_video(&session, link, hint, episode, folder).await?;
    let mut checked = false;
    loop {
        let stats = found.torrent.stats();
        match stats.state {
            TorrentStatsState::Error => fail!("The torrent stopped. {}", stats.error.unwrap_or_default().lines().next().unwrap_or_default()),
            // First it checks what is already there.
            TorrentStatsState::Initializing { .. } => {}
            _ => {
                let bytes = stats.file_progress.get(found.file).copied().unwrap_or(0).min(found.length);
                if !checked {
                    check(found.length - bytes)?;
                    checked = true;
                }
                let (bytes_per_second, peers) = figures(&found.torrent);
                report(SaveProgress { bytes: bytes as i64, total: found.length as i64, bytes_per_second, peers });
                if bytes == found.length {
                    session.stop().await;
                    return Ok(found.path);
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Bytes that are free on the drive of this folder, if Windows knows.
pub fn free_space(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let existing = folder.ancestors().find(|p| p.is_dir())?;
    let name: Vec<u16> = existing.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the name ends with a zero, and the other pointers may be null.
    let done = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(name.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
    };
    (done != 0).then_some(free)
}

#[cfg(test)]
mod tests {
    include!("tests/torrents.rs");
}

#[cfg(test)]
pub mod testing {
    use std::net::SocketAddr;

    use librqbit::{CreateTorrentOptions, create_torrent};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::testing::Folder;

    /// Another program on this PC that shares a film, and a tracker that names it.
    pub struct Seed {
        _root: Folder,
        session: Arc<Session>,
        tracker: tokio::task::JoinHandle<()>,
        pub video: Vec<u8>,
        pub link: TorrentLink,
    }

    impl Drop for Seed {
        fn drop(&mut self) {
            self.tracker.abort();
            let session = self.session.clone();
            spawn(async move { session.stop().await });
        }
    }

    impl Seed {
        pub async fn start() -> Self {
            let root = Folder::new();
            let shared = root.join("shared").join("Film");
            std::fs::create_dir_all(&shared).unwrap();
            let mut video = vec![0; 6_000_000];
            rand::RngCore::fill_bytes(&mut rand::rng(), &mut video);
            std::fs::write(shared.join("film.mkv"), &video).unwrap();
            std::fs::write(shared.join("other.bin"), vec![0; 3_000_000]).unwrap();

            let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let tracker_port = listener.local_addr().unwrap().port();
            let tracker = tokio::spawn(async move {
                while let Ok((mut client, _)) = listener.accept().await {
                    let mut request = [0; 4096];
                    _ = client.read(&mut request).await;
                    let mut body = b"d8:intervali60e5:peers6:\x7f\x00\x00\x01".to_vec();
                    body.extend(port.to_be_bytes());
                    body.push(b'e');
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    client.write_all(&[head.as_bytes(), &body].concat()).await.ok();
                }
            });
            let created = create_torrent(&shared, CreateTorrentOptions::default(), &librqbit::spawn_utils::BlockingSpawner::new(1)).await.unwrap();
            let session = Session::new_with_opts(root.join("shared"), SessionOptions {
                dht: None, persistence: None, disable_local_service_discovery: true,
                listen: Some(librqbit::ListenerOptions { listen_addr: SocketAddr::from(([127, 0, 0, 1], port)), ..Default::default() }),
                ..SessionOptions::default()
            }).await.unwrap();
            let options = AddTorrentOptions { overwrite: true, output_folder: Some(shared.to_string_lossy().into_owned()), ..AddTorrentOptions::default() };
            let added = session.add_torrent(AddTorrent::from_bytes(created.as_bytes().unwrap()), Some(options)).await.unwrap();
            added.into_handle().unwrap().wait_until_completed().await.unwrap();
            let link = TorrentLink { info_hash: created.info_hash().as_string(), trackers: vec![format!("http://127.0.0.1:{tracker_port}/announce")], file_index: None };
            Self { _root: root, session, tracker, video, link }
        }
    }
}
