//! Saves videos in the background, two at a time. Everything unfinished is remembered and goes on the next time the app runs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_repr::{Deserialize_repr, Serialize_repr};
use tokio::io::AsyncWriteExt;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::fail;
use crate::models::*;
use crate::progress::PlaybackTarget;
use crate::storage::JsonFile;
use crate::torrents;
use crate::util::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum DownloadState {
    #[default]
    Waiting,
    Running,
    Paused,
    Done,
    Failed,
}

/// A video that is, or will be, stored on this PC.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Download {
    pub id: String,
    /// The account and profile it was saved with. Empty without an account.
    pub owner: String,
    pub item: MediaItem,
    pub video_id: String,
    pub episode: Option<Episode>,
    pub source: StreamSource,
    /// Where the finished video belongs.
    pub file: PathBuf,
    pub state: DownloadState,
    pub bytes: i64,
    pub total: Option<i64>,
    pub problem: Option<String>,
    pub subtitles: Vec<SubtitleTrack>,
    pub added_at: Time,
    #[serde(skip)]
    pub bytes_per_second: i64,
    /// For torrents: how many others are connected.
    #[serde(skip)]
    pub peers: Option<i32>,
}

impl Download {
    pub fn target(&self) -> PlaybackTarget {
        PlaybackTarget { item: self.item.clone(), video_id: self.video_id.clone(), episode: self.episode.clone() }
    }

    pub fn fraction(&self) -> f64 {
        match self.total {
            _ if self.state == DownloadState::Done => 1.0,
            Some(total) if total > 0 => (self.bytes as f64 / total as f64).clamp(0.0, 1.0),
            _ => 0.0,
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self.state, DownloadState::Waiting | DownloadState::Running)
    }

    pub fn is_playable(&self) -> bool {
        self.state == DownloadState::Done && self.file.exists()
    }

    /// The stored video, as a source for the player.
    pub fn local(&self) -> StreamSource {
        StreamSource {
            file_name: self.file.file_name().map(|n| n.to_string_lossy().into_owned()),
            group: self.source.group.clone(),
            subtitles: self.subtitles.iter().filter(|s| path_of(&s.url).is_some_and(|p| p.exists())).cloned().collect(),
            ..StreamSource::direct("Saved on this PC", &file_url(&self.file))
        }
    }
}

type Resolve = Box<dyn Fn(StreamSource, Option<Episode>) -> BoxFuture<'static, Result<StreamSource>> + Send + Sync>;
type FindSubtitles = Box<dyn Fn(Download) -> BoxFuture<'static, Vec<SubtitleTrack>> + Send + Sync>;

/// What the downloads need from the rest of the app.
pub struct DownloadHelp {
    /// The folder for new downloads.
    pub folder: Box<dyn Fn() -> PathBuf + Send + Sync>,
    /// Turns a source into one with a link, if there is a way. Asked again for every attempt, because links expire.
    pub resolve: Resolve,
    pub subtitles: FindSubtitles,
    pub retry_delay: fn(u32) -> Duration,
}

impl DownloadHelp {
    pub fn new(folder: impl Fn() -> PathBuf + Send + Sync + 'static) -> Self {
        Self {
            folder: Box::new(folder),
            resolve: Box::new(|source, _| Box::pin(async { Ok(source) })),
            subtitles: Box::new(|_| Box::pin(async { vec![] })),
            retry_delay: |attempt| Duration::from_secs(1 << attempt.min(6)).min(Duration::from_secs(60)),
        }
    }
}

/// A running download's figures, which change too often to store.
#[derive(Debug, Clone, Default)]
struct Figures {
    bytes: i64,
    speed: i64,
    total: Option<i64>,
    peers: Option<i32>,
    problem: Option<String>,
}

#[derive(Clone)]
struct Job {
    cancel: CancellationToken,
    /// Cancelled once nothing writes to the files any more.
    ended: CancellationToken,
    now: Arc<Mutex<Figures>>,
}

struct State {
    all: Vec<Download>,
    jobs: HashMap<String, Job>,
    stopping: bool,
}

pub struct DownloadManager {
    me: Weak<Self>,
    state: Mutex<State>,
    file: JsonFile<Vec<Download>>,
    torrents: PathBuf,
    http: Http,
    help: DownloadHelp,
    /// A download was added, removed or changed its state. Progress has to be asked for.
    pub changed: Event,
    /// A video is complete.
    pub finished: Event<Download>,
}

const AT_ONCE: usize = 2;
const MOST_ATTEMPTS: u32 = 30;
const MOST_SUBTITLE_BYTES: usize = 5 * 1024 * 1024;
const SPARE_SPACE: u64 = 512 * 1024 * 1024;
const SILENCE: Duration = Duration::from_secs(60);
const IN_PIECES: &str = "This is a live-style stream in many pieces, which cannot be saved yet.";

impl DownloadManager {
    pub fn new(root: &Path, http: Http, help: DownloadHelp) -> Arc<Self> {
        let file = JsonFile::<Vec<Download>>::new(root.join("downloads.json"));
        // What was running when the app ended goes on.
        let all = file.load().into_iter().map(|d| if d.state == DownloadState::Running { Download { state: DownloadState::Waiting, ..d } } else { d }).collect();
        Arc::new_cyclic(|me| Self {
            me: me.clone(), state: Mutex::new(State { all, jobs: HashMap::new(), stopping: false }), file, torrents: root.join("saving"), http, help,
            changed: Event::default(), finished: Event::default(),
        })
    }

    /// Newest first, with the latest figures.
    pub fn all(&self) -> Vec<Download> {
        let state = self.state.hold();
        state.all.iter().map(|d| now(&state, d)).collect()
    }

    pub fn has_active(&self) -> bool {
        self.state.hold().all.iter().any(Download::is_active)
    }

    /// The finished download of a film or episode.
    pub fn find(&self, target: &PlaybackTarget, owner: &str) -> Option<Download> {
        let key = target.key();
        self.state.hold().all.iter().find(|d| d.owner == owner && d.target().key() == key && d.is_playable()).cloned()
    }

    /// All downloads of a film or series, finished or not.
    pub fn of(&self, item: &MediaItem, owner: &str) -> Vec<Download> {
        let state = self.state.hold();
        state.all.iter().filter(|d| d.owner == owner && d.item.id == item.id).map(|d| now(&state, d)).collect()
    }

    /// The saved episodes that follow without a gap, for the time when no add-on can say what comes next.
    pub fn following(&self, download: &Download) -> Vec<Episode> {
        let Some((first, mut number)) = download.episode.as_ref().and_then(|e| Some((e, e.number?))) else { return vec![] };
        let state = self.state.hold();
        let mut list = vec![first.clone()];
        while let Some(next) = state.all.iter().filter(|d| d.owner == download.owner && d.item.id == download.item.id && d.is_playable())
            .find_map(|d| d.episode.as_ref().filter(|e| e.season == first.season && e.number == Some(number + 1)))
        {
            list.push(next.clone());
            number += 1;
        }
        list
    }

    /// Queues a video. An earlier download of the same film or episode is replaced.
    pub fn add(&self, target: &PlaybackTarget, source: &StreamSource, owner: &str, at: Time) -> Result<Download> {
        if let Some(reason) = why_not(source) {
            fail!("{reason}");
        }
        let added = {
            let mut state = self.state.hold();
            let key = target.key();
            for old in state.all.iter().filter(|d| d.owner == owner && d.target().key() == key).cloned().collect::<Vec<_>>() {
                self.remove_from(&mut state, &old);
            }
            let added = Download {
                id: random_name(),
                owner: owner.into(),
                item: target.item.clone(),
                video_id: target.video_id.clone(),
                episode: target.episode.clone().map(|e| Episode { streams: vec![], ..e }),
                source: source.clone(),
                file: free_path(&state, (self.help.folder)().join(file_name_for(target, source))),
                total: source.size_bytes,
                added_at: at,
                ..Download::default()
            };
            state.all.insert(0, added.clone());
            added
        };
        self.pump();
        Ok(added)
    }

    pub fn pause(&self, id: &str) {
        self.set(id, |d| if !matches!(d.state, DownloadState::Done | DownloadState::Failed) { (d.state, d.problem) = (DownloadState::Paused, None) }, true);
    }

    /// Goes on after a pause or a failure.
    pub fn resume(&self, id: &str) {
        self.set(id, |d| if matches!(d.state, DownloadState::Paused | DownloadState::Failed) { (d.state, d.problem) = (DownloadState::Waiting, None) }, false);
    }

    /// Stops it if need be, and deletes the video.
    pub fn remove(&self, id: &str) {
        {
            let mut state = self.state.hold();
            let Some(download) = state.all.iter().find(|d| d.id == id).cloned() else { return };
            self.remove_from(&mut state, &download);
        }
        self.pump();
    }

    /// Ends all transfers, which go on at the next start.
    pub async fn stop(&self) {
        let jobs: Vec<_> = {
            let mut state = self.state.hold();
            state.stopping = true;
            state.jobs.values().cloned().collect()
        };
        for job in &jobs {
            job.cancel.cancel();
        }
        for job in jobs {
            job.ended.cancelled().await;
        }
    }

    fn set(&self, id: &str, change: impl FnOnce(&mut Download), stop: bool) {
        {
            let mut state = self.state.hold();
            let Some(index) = state.all.iter().position(|d| d.id == id) else { return };
            let mut next = now(&state, &state.all[index]);
            change(&mut next);
            state.all[index] = next;
            if let Some(job) = state.jobs.get(id).filter(|_| stop) {
                job.cancel.cancel();
            }
        }
        self.pump();
    }

    /// Forgets a download. Its files go once nothing writes to them any more.
    fn remove_from(&self, state: &mut State, download: &Download) {
        state.all.retain(|d| d.id != download.id);
        let (job, download, folder) = (state.jobs.get(&download.id).cloned(), download.clone(), self.torrents.join(&download.id));
        if job.is_none() && delete_files(&download, &folder) {
            return;
        }
        spawn(async move {
            if let Some(job) = job {
                job.cancel.cancel();
                job.ended.cancelled().await;
            }
            // Windows does not delete a file while a player still has it open, which can take a moment to end.
            for _ in 0..20 {
                if delete_files(&download, &folder) {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }

    /// Starts what waits, as far as there is room.
    pub fn start(&self) {
        self.pump();
    }

    fn pump(&self) {
        {
            let mut state = self.state.hold();
            // One that is still stopping keeps its place, so that nobody else writes to its file.
            while !state.stopping && state.jobs.len() < AT_ONCE {
                let Some(index) = state.all.iter().rposition(|d| d.state == DownloadState::Waiting && !state.jobs.contains_key(&d.id)) else { break };
                let (Some(me), next) = (self.me.upgrade(), &mut state.all[index]) else { break };
                (next.state, next.problem) = (DownloadState::Running, None);
                let download = next.clone();
                let now = Figures { bytes: download.bytes, total: download.total, ..Figures::default() };
                let job = Job { cancel: CancellationToken::new(), ended: CancellationToken::new(), now: Arc::new(Mutex::new(now)) };
                state.jobs.insert(download.id.clone(), job.clone());
                spawn(async move { me.run(download, job).await });
            }
            self.file.save_or_log(&state.all);
        }
        self.changed.raise(&());
    }

    async fn run(&self, download: Download, job: Job) {
        let fetched = job.cancel.run_until_cancelled(async {
            if let Some(folder) = download.file.parent() {
                std::fs::create_dir_all(folder)?;
            }
            self.fetch(&download, &job.now).await?;
            let size = std::fs::metadata(&download.file)?.len() as i64;
            Ok::<_, Error>((size, self.save_subtitles(&download).await))
        }).await;
        let mut done = None;
        {
            let mut state = self.state.hold();
            state.jobs.remove(&download.id);
            let now = job.now.hold().clone();
            if let Some(kept) = state.all.iter_mut().find(|d| d.id == download.id) {
                (kept.bytes, kept.total) = (now.bytes, now.total.or(kept.total));
                match fetched {
                    Some(Ok((size, subtitles))) => {
                        (kept.state, kept.bytes, kept.total, kept.subtitles) = (DownloadState::Done, size, Some(size), subtitles);
                        done = Some(kept.clone());
                    }
                    // After a pause or while the app closes the state has been decided already.
                    Some(Err(error)) if kept.state != DownloadState::Paused => (kept.state, kept.problem) = (DownloadState::Failed, Some(error.message)),
                    _ => {}
                }
            }
        }
        job.ended.cancel();
        self.pump();
        if let Some(done) = done {
            self.finished.raise(&done);
        }
    }

    async fn fetch(&self, download: &Download, now: &Mutex<Figures>) -> Result<()> {
        if download.file.exists() {
            return Ok(()); // The app ended between the video and its subtitles.
        }
        let part = download.file.with_added_extension("part");
        let mut attempt = 0;
        loop {
            let before = now.hold().bytes;
            let Err(error) = self.try_once(download, &part, now).await else { return Ok(()) };
            if error.full {
                fail!("There is not enough space on the drive.");
            }
            if !error.temporary {
                return Err(error);
            }
            attempt = if now.hold().bytes > before { 1 } else { attempt + 1 };
            if attempt > MOST_ATTEMPTS {
                fail!("The connection was lost and did not come back.");
            }
            {
                let mut now = now.hold();
                (now.speed, now.problem) = (0, Some("The connection was lost. Trying again.".into()));
            }
            tokio::time::sleep((self.help.retry_delay)(attempt)).await;
        }
    }

    async fn try_once(&self, download: &Download, part: &Path, now: &Mutex<Figures>) -> Result<()> {
        let source = (self.help.resolve)(download.source.clone(), download.episode.clone()).await?;
        now.hold().problem = None;
        if let Some(link) = source.torrent.as_ref().filter(|_| source.url.is_none()) {
            let folder = self.torrents.join(&download.id);
            let report = |p: torrents::SaveProgress| {
                let mut now = now.hold();
                (now.bytes, now.total, now.speed, now.peers) = (p.bytes, Some(p.total), p.bytes_per_second, Some(p.peers));
            };
            let check = |needed| check_space(&folder, needed);
            let file = torrents::save(link, download.source.file_name.as_deref(), download.episode.as_ref(), &folder, report, check).await?;
            // Another drive means copying, which must not leave half a file under the final name.
            if tokio::fs::rename(&file, part).await.is_err() {
                tokio::fs::copy(&file, part).await?;
            }
            std::fs::rename(part, &download.file)?;
            std::fs::remove_dir_all(folder).ok();
        } else {
            self.copy_web(&source, part, now).await?;
            std::fs::rename(part, &download.file)?;
        }
        Ok(())
    }

    /// Goes on from what an earlier attempt has left, if the server allows it.
    async fn copy_web(&self, source: &StreamSource, part: &Path, now: &Mutex<Figures>) -> Result<()> {
        if let Some(reason) = why_not(source) {
            fail!("{reason}");
        }
        let mut have = std::fs::metadata(part).map_or(0, |m| m.len());
        let mut response = self.ask(source, have).await?;
        let mut range = content_range(&response);
        if have > 0 {
            let known = now.hold().total.filter(|&t| Some(t) != source.size_bytes).map(|t| t as u64);
            let fits = response.status() == 206 && range.is_some_and(|(from, total)| from == have && known.zip(total).is_none_or(|(k, t)| k == t));
            if !fits {
                // The server starts from the beginning, or offers a different file than before.
                let again = response.status() != 200;
                have = 0;
                range = None;
                if again {
                    response = self.ask(source, 0).await?;
                }
            }
        }
        let code = response.status().as_u16();
        if matches!(code, 408 | 429 | 500..) {
            return Err(Error::temporary(format!("Error {code}")));
        }
        if !response.status().is_success() {
            fail!("The link does not work any more (error {code}). Remove it and choose another source.");
        }
        let kind = response.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default().to_lowercase();
        match kind.split(';').next().unwrap_or_default().trim() {
            "application/vnd.apple.mpegurl" | "application/x-mpegurl" | "audio/mpegurl" | "audio/x-mpegurl" | "application/dash+xml" => fail!("{IN_PIECES}"),
            "text/html" | "application/json" => fail!("The link leads to a web page instead of a video."),
            _ => {}
        }
        let total = if have > 0 { range.and_then(|(_, total)| total) } else { response.content_length() };
        if let Some(total) = total {
            check_space(part, total.saturating_sub(have))?;
        }
        {
            let mut now = now.hold();
            (now.bytes, now.total) = (have as i64, total.map(|t| t as i64));
        }

        let file = tokio::fs::OpenOptions::new().create(true).write(true).append(have > 0).truncate(have == 0).open(part).await?;
        let mut file = tokio::io::BufWriter::with_capacity(1 << 18, file);
        let (mut since, mut counted) = (Instant::now(), 0);
        let lost = |_| Error::temporary("The connection was lost.");
        let ended = loop {
            let next = tokio::time::timeout(SILENCE, response.chunk()).await.map_err(|_| Error::temporary("The connection was lost."));
            match next.and_then(|n| n.map_err(lost)) {
                Ok(Some(bytes)) => {
                    file.write_all(&bytes).await?;
                    counted += bytes.len() as i64;
                    let mut now = now.hold();
                    now.bytes += bytes.len() as i64;
                    // The speed over a few seconds.
                    let elapsed = since.elapsed();
                    if elapsed >= Duration::from_secs(2) {
                        now.speed = counted * 1000 / elapsed.as_millis() as i64;
                        (since, counted) = (Instant::now(), 0);
                    }
                }
                Ok(None) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        file.flush().await?;
        file.into_inner().sync_data().await?;
        ended?;
        // A connection that ends early must not pass for a complete video.
        if total.is_some_and(|t| now.hold().bytes < t as i64) {
            return Err(Error::temporary("The connection ended early."));
        }
        Ok(())
    }

    async fn ask(&self, source: &StreamSource, from: u64) -> Result<reqwest::Response> {
        let url = source.url.as_deref().unwrap_or_default();
        let mut request = source.request_headers.iter().fold(self.http.get(url), |r, (name, value)| r.header(name, value)).header("Accept-Encoding", "identity");
        if from > 0 {
            request = request.header("Range", format!("bytes={from}-"));
        }
        let lost = || Error::temporary("The connection was lost.");
        tokio::time::timeout(SILENCE, self.http.send(request)).await.map_err(|_| lost())?.map_err(|_| lost())
    }

    // Subtitles

    /// Puts them next to the video, where other players find them too. The video does not depend on them.
    async fn save_subtitles(&self, download: &Download) -> Vec<SubtitleTrack> {
        let saved = Mutex::new(vec![]);
        tokio::time::timeout(Duration::from_secs(120), async {
            for track in (self.help.subtitles)(download.clone()).await {
                let Some((bytes, extension)) = self.read_subtitle(&track.url).await else { continue };
                let language = Some(clean(&track.language)).filter(|l| !l.is_empty()).unwrap_or_else(|| "und".into());
                let number = saved.hold().len() + 1;
                let path = download.file.with_extension("").with_added_extension(format!("{language}.{number}.{extension}"));
                if std::fs::write(&path, bytes).is_err() {
                    break;
                }
                saved.hold().push(SubtitleTrack { url: file_url(&path), ..track });
            }
        }).await.ok();
        saved.into_inner().unwrap_or_default()
    }

    async fn read_subtitle(&self, url: &str) -> Option<(Vec<u8>, &'static str)> {
        web(url)?;
        let reading = async {
            let response = self.http.send(self.http.get(url)).await.ok().filter(|r| r.status().is_success())?;
            read_all(response, MOST_SUBTITLE_BYTES).await.ok()
        };
        let bytes = tokio::time::timeout(Duration::from_secs(20), reading).await.ok()??;
        let start: String = bytes.iter().take(4096).filter(|&&b| b != 0).map(|&b| b as char).collect();
        let extension = if start.contains("WEBVTT") { "vtt" } else if start.contains("[Script Info]") { "ass" } else if start.contains("-->") { "srt" } else { return None };
        Some((bytes, extension))
    }
}

fn now(state: &State, download: &Download) -> Download {
    match state.jobs.get(&download.id) {
        Some(job) if download.state == DownloadState::Running => {
            let now = job.now.hold().clone();
            Download { bytes: now.bytes, total: now.total.or(download.total), bytes_per_second: now.speed, peers: now.peers, problem: now.problem, ..download.clone() }
        }
        _ => download.clone(),
    }
}

/// Where the answer begins, and how long the whole file is.
fn content_range(response: &reqwest::Response) -> Option<(u64, Option<u64>)> {
    let (range, total) = response.headers().get("content-range")?.to_str().ok()?.strip_prefix("bytes ")?.split_once('/')?;
    Some((range.split('-').next()?.trim().parse().ok()?, total.trim().parse().ok()))
}

fn check_space(path: &Path, needed: u64) -> Result<()> {
    if torrents::free_space(path).is_some_and(|free| free < needed + SPARE_SPACE) {
        fail!("This video needs {:.1} GB more free space on the drive.", needed as f64 / 1e9);
    }
    Ok(())
}

/// Why a source cannot be saved, or none if it is worth trying.
pub fn why_not(source: &StreamSource) -> Option<&'static str> {
    if source.torrent.is_some() || source.server_id.is_some() {
        return None;
    }
    let Some(url) = source.url.as_deref().and_then(web).filter(|_| source.kind == SourceKind::Direct) else { return Some("This kind of source cannot be saved.") };
    matches!(extension(url.path()).as_str(), ".m3u8" | ".mpd").then_some(IN_PIECES)
}

/// All that came with the source, then a few in the wished languages, and one in each other language.
pub fn choose_subtitles(own: &[SubtitleTrack], found: &[SubtitleTrack], wished: &str) -> Vec<SubtitleTrack> {
    let wishes: Vec<_> = wished.split(',').map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).collect();
    // "en" also stands for "eng" and "English".
    let is_wished = |language: &str| wishes.iter().any(|w| language.starts_with(w.as_str()) || w.starts_with(language));
    let mut groups: Vec<(String, Vec<&SubtitleTrack>)> = vec![];
    for track in found {
        let language = track.language.to_lowercase();
        match groups.iter_mut().find(|(l, _)| *l == language) {
            Some((_, tracks)) => tracks.push(track),
            None => groups.push((language, vec![track])),
        }
    }
    let (first, rest): (Vec<_>, Vec<_>) = groups.into_iter().partition(|(language, _)| is_wished(language));
    let first = first.into_iter().flat_map(|(_, tracks)| tracks.into_iter().take(3));
    let rest = rest.into_iter().map(|(_, tracks)| tracks[0]);
    distinct_by(own.iter().chain(first).chain(rest).cloned(), |s| s.url.clone()).into_iter().take(20).collect()
}

// Names and files

/// For example "Title\Title S01E02 Episode.mkv".
pub fn file_name_for(target: &PlaybackTarget, source: &StreamSource) -> PathBuf {
    let title = Some(clean(&target.item.name)).filter(|t| !t.is_empty()).unwrap_or_else(|| "Video".into());
    let name = match &target.episode {
        Some(e) => {
            let (season, number) = (e.season.map(|s| format!("S{s:02}")).unwrap_or_default(), e.number.map(|n| format!("E{n:02}")).unwrap_or_default());
            format!("{title} {season}{number} {}", clean(&e.title)).trim().to_owned()
        }
        None => title.clone(),
    };
    let address = source.url.as_deref().and_then(|u| url::Url::parse(u).ok()).map(|u| unescape(u.path()));
    let extension = [source.file_name.clone(), address].into_iter().flatten().map(|n| extension(&n)).find(|e| torrents::is_video(e)).unwrap_or_else(|| ".mkv".into());
    Path::new(&title).join(format!("{}{extension}", cut(&name, 120).trim_end_matches([' ', '.'])))
}

/// Leaves only what Windows accepts in a file name.
pub fn clean(text: &str) -> String {
    let text: String = text.chars().map(|c| if c < ' ' || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
    let text = text.split(' ').filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    let text = cut(text.trim_matches([' ', '.']), 80).trim_end_matches([' ', '.']);
    let stem = text.split('.').next().unwrap_or_default().to_uppercase();
    let numbered = |name: &str| stem.strip_prefix(name).is_some_and(|rest| rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit());
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") { format!("_{text}") } else { text.into() }
}

fn free_path(state: &State, path: PathBuf) -> PathBuf {
    let taken = |path: &Path| path.exists() || path.with_added_extension("part").exists()
        || state.all.iter().any(|d| d.file.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase());
    let (stem, extension) = (path.with_extension("").to_string_lossy().into_owned(), path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default());
    let mut free = path;
    let mut number = 2;
    while taken(&free) {
        free = format!("{stem} ({number}).{extension}").into();
        number += 1;
    }
    free
}

/// False if something is still in use.
fn delete_files(download: &Download, torrent: &Path) -> bool {
    let gone = |path: &Path| !path.exists() || std::fs::remove_file(path).is_ok();
    std::fs::remove_dir_all(torrent).ok();
    let subtitles = download.subtitles.iter().filter_map(|s| path_of(&s.url));
    let files = [download.file.clone(), download.file.with_added_extension("part")].into_iter().chain(subtitles);
    // Tries every file, even after one that could not go.
    if files.filter(|f| !gone(f)).count() > 0 {
        return false;
    }
    // Only the title's own folder, and only if nothing else is in it.
    if let Some(folder) = download.file.parent() {
        std::fs::remove_dir(folder).ok();
    }
    true
}

#[cfg(test)]
mod tests {
    include!("tests/downloads.rs");
}
