//! Reads YouTube the way its website and apps do, because the official access does not hand out videos. It stops working when
//! YouTube changes something, until Fernlight has followed. How to ask was learned from YoutubeExplode, see the notices.

mod playback;
mod suggestions;

pub use playback::{YouTubeFormat, YouTubePlayback, YouTubePreview};
pub use suggestions::{YouTubeSuggestions, next_unwatched};

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine;
use base64::prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use chrono::Utc;
use futures::stream::{BoxStream, StreamExt, TryStreamExt};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::OnceCell;
use tokio::time::Instant;

use crate::models::*;
use crate::progress::{PlaybackTarget, ProgressEntry};
use crate::storage::JsonFile;
use crate::util::*;

pub const ITEM_TYPE: &str = "youtube";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct YouTubeVideo {
    pub id: String,
    pub title: String,
    pub picture: Option<String>,
    pub channel: String,
    pub channel_id: Option<String>,
    pub duration: Option<Duration>,
    pub published: Option<Time>,
}

impl YouTubeVideo {
    pub fn page(&self) -> String {
        format!("https://www.youtube.com/watch?v={}", self.id)
    }

    /// YouTube gives neither a length nor a date for what is going on right now.
    pub fn is_live(&self) -> bool {
        self.duration.is_none() && self.published.is_none()
    }

    /// Files its progress apart from films and series, whose ids look different.
    pub fn item(&self) -> MediaItem {
        MediaItem {
            background: self.picture.clone(), release_info: Some(self.channel.clone()), shape: ArtworkShape::Landscape,
            ..MediaItem::new(&format!("yt:{}", self.id), ITEM_TYPE, &self.title)
        }
    }

    pub fn target(&self) -> PlaybackTarget {
        PlaybackTarget::movie(self.item(), &self.id)
    }

    /// What was watched before. Its channel is only known by name.
    pub fn from_progress(entry: &ProgressEntry) -> Self {
        Self {
            id: entry.video_id.clone(), title: entry.item.name.clone(), picture: Some(wide_picture(&entry.video_id)), channel: entry.item.release_info.clone().unwrap_or_default(),
            duration: (entry.duration_ms > 0).then(|| Duration::from_millis(entry.duration_ms as u64)), ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct YouTubeChannel {
    pub id: String,
    pub title: String,
    pub picture: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct YouTubePlaylist {
    pub id: String,
    pub title: String,
    pub picture: Option<String>,
    pub channel: Option<String>,
}

/// Something found at YouTube.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum YouTubeItem {
    Video(YouTubeVideo),
    Channel(YouTubeChannel),
    Playlist(YouTubePlaylist),
}

impl YouTubeItem {
    pub fn id(&self) -> &str {
        match self {
            Self::Video(v) => &v.id,
            Self::Channel(c) => &c.id,
            Self::Playlist(p) => &p.id,
        }
    }

    /// Its address on the website.
    pub fn page(&self) -> String {
        match self {
            Self::Video(v) => v.page(),
            Self::Channel(c) => format!("https://www.youtube.com/channel/{}", c.id),
            Self::Playlist(p) => format!("https://www.youtube.com/playlist?list={}", p.id),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum YouTubeKind {
    #[default]
    Videos,
    Channels,
    Playlists,
}

// Pictures

/// Names of a video's pictures: 1280, 640 and 480 wide. The first is missing for some videos, the last for none. The smaller
/// ones have black bars above and below, which a wide card cuts off.
const PICTURES: [&str; 3] = ["hq720.jpg", "sddefault.jpg", "hqdefault.jpg"];
const PICTURE_START: &str = "https://i.ytimg.com/vi/";

pub fn wide_picture(id: &str) -> String {
    format!("{PICTURE_START}{id}/{}", PICTURES[0])
}

/// A picture that every video has, for Windows, which does not try another one.
pub fn certain_picture(id: &str) -> String {
    format!("{PICTURE_START}{id}/{}", PICTURES[2])
}

/// The next one to try if a picture is missing.
pub fn smaller_picture(url: &str) -> Option<String> {
    let (start, name) = url.rsplit_once('/').filter(|_| url.starts_with(PICTURE_START))?;
    let index = PICTURES.iter().position(|p| *p == name)?;
    Some(format!("{start}/{}", PICTURES.get(index + 1)?))
}

/// The largest of several.
fn picture(sources: &[Value]) -> Option<String> {
    let area = |p: &&Value| (p.number("width").unwrap_or(0.0) * p.number("height").unwrap_or(0.0)) as i64;
    let url = sources.iter().filter(|p| p.text("url").is_some()).max_by_key(area)?.text("url")?;
    Some(if url.starts_with("//") { format!("https:{url}") } else { url })
}

// Problems

/// Why YouTube did not give what it was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Problem {
    /// It has a file, but does not give it to this visitor.
    Refused,
    /// It takes this app for a robot.
    Suspicious,
    /// It does not play this video here.
    Unplayable(Error),
    Other(Error),
}

impl From<Error> for Problem {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

impl From<Problem> for Error {
    fn from(problem: Problem) -> Self {
        match problem {
            Problem::Refused => Error::temporary("YouTube refuses to send this video. Try again in a few minutes."),
            Problem::Suspicious => Error::temporary("YouTube wants this connection to sign in first, which Fernlight cannot do. Try again later."),
            Problem::Unplayable(error) | Problem::Other(error) => error,
        }
    }
}

impl From<Failure> for Problem {
    fn from(failure: Failure) -> Self {
        Self::Other(Error::temporary(if failure == Failure::TooSlow { "YouTube took too long to answer." } else { "YouTube could not be reached." }))
    }
}

fn unreadable() -> Error {
    Error::new("YouTube's answer could not be read. It may have changed something, which a newer version of Fernlight has to follow.")
}

fn check_status(status: u16) -> Result<()> {
    match status {
        200..=299 => Ok(()),
        429 => Err(Error::temporary("YouTube does not answer this connection for now, because of too many requests. Try again later.")),
        _ => Err(Error::temporary(format!("YouTube answered with error {status}."))),
    }
}

fn unplayable(reason: Option<String>) -> Problem {
    let reason = reason.unwrap_or_default();
    if contains_ignoring_case(&reason, "not a bot") {
        return Problem::Suspicious;
    }
    Problem::Unplayable(Error::new(match reason.trim().trim_end_matches('.') {
        "" => "YouTube does not play this video here.".into(),
        reason => format!("YouTube does not play this video here: {reason}."),
    }))
}

// Asking

/// Whom YouTube takes this app for. It gives every new visitor a name, and now and then refuses all files to one of them.
#[derive(Default)]
struct Visitor {
    name: OnceCell<String>,
    cookies: Mutex<BTreeMap<String, String>>,
}

pub struct YouTube {
    http: Http,
    visitor: Mutex<Arc<Visitor>>,
    feeds: Mutex<HashMap<String, (Instant, Vec<YouTubeVideo>)>>,
}

const SITE: &str = "https://www.youtube.com";
const BROWSER: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/89.0.4389.114 Safari/537.36";
const ANDROID: &str = "com.google.android.youtube/21.26.364 (Linux; U; Android 11) gzip";
const VISION: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const MOST_BYTES: usize = 32 * 1024 * 1024;
const VISITORS: usize = 4;
const TRIES: usize = 4;
const FEED_LIMIT: usize = 60;
const FEEDS_AT_ONCE: usize = 6;
const FEED_AGE: Duration = Duration::from_secs(10 * 60);

impl YouTube {
    /// For requests to YouTube. Cookies are kept with each visitor: kept here too, a new visitor would be the old one again.
    pub fn http() -> Http {
        Http::new(Some(Duration::from_secs(30)))
    }

    pub fn new(http: Http) -> Arc<Self> {
        Arc::new(Self { http, visitor: Mutex::default(), feeds: Mutex::default() })
    }

    fn visitor(&self) -> Arc<Visitor> {
        self.visitor.hold().clone()
    }

    async fn send(&self, visitor: &Visitor, request: reqwest::RequestBuilder, agent: &str) -> Result<String> {
        let (cookies, mut tries) = (cookie_header(visitor), TRIES);
        loop {
            tries -= 1;
            let again = request.try_clone().ok_or_else(unreadable)?;
            let again = again.header("Origin", SITE).header("User-Agent", agent).header("Cookie", &cookies);
            let response = self.http.send(again).await.map_err(Problem::from)?;
            let status = response.status().as_u16();
            if status >= 500 && tries > 0 {
                continue;
            }
            check_status(status)?;
            for cookie in response.headers().get_all("set-cookie") {
                let pair = cookie.to_str().ok().and_then(|c| c.split(';').next()?.split_once('='));
                if let Some((name, value)) = pair {
                    visitor.cookies.hold().insert(name.trim().into(), value.trim().into());
                }
            }
            return Ok(text_of(read_all(response, MOST_BYTES).await.map_err(Problem::from)?));
        }
    }

    async fn page(&self, path: &str) -> Result<String> {
        let mark = if path.contains('?') { '&' } else { '?' };
        self.send(&self.visitor(), self.http.get(&format!("{SITE}/{path}{mark}hl=en")), BROWSER).await
    }

    /// Asks what the website, or one of the apps, would ask.
    async fn ask(&self, visitor: &Visitor, what: &str, mut question: Value, client: Value, agent: &str) -> Result<Value> {
        question["context"] = json!({ "client": client });
        let request = self.http.post(&format!("{SITE}/youtubei/v1/{what}?prettyPrint=false&hl=en")).json(&question);
        serde_json::from_str(&self.send(visitor, request, agent).await?).map_err(|_| unreadable())
    }

    async fn ask_site(&self, what: &str, question: Value, visitor: Option<&str>) -> Result<Value> {
        let client = json!({ "clientName": "WEB", "clientVersion": "2.20210408.08.00", "hl": "en", "gl": "US", "utcOffsetMinutes": 0, "visitorData": visitor });
        self.ask(&self.visitor(), what, question, client, BROWSER).await
    }

    // Looking around

    pub fn search(self: &Arc<Self>, query: &str, kind: YouTubeKind) -> YouTubePages {
        let (me, query) = (self.clone(), query.to_owned());
        YouTubePages::new(move || {
            let (me, query) = (me.clone(), query.clone());
            // Nothing asked yet, then the mark of the next part, or none at the end.
            futures::stream::try_unfold(Some(None::<String>), move |next| {
                let (me, query) = (me.clone(), query.clone());
                async move {
                    let Some(mark) = next else { return Ok(None) };
                    let filter = match kind { YouTubeKind::Videos => "EgIQAQ%3D%3D", YouTubeKind::Channels => "EgIQAg%3D%3D", YouTubeKind::Playlists => "EgIQAw%3D%3D" };
                    let answer = me.ask_site("search", json!({ "query": query, "params": filter, "continuation": mark }), None).await?;
                    let (items, mark) = read_search(&answer, kind);
                    Ok((!items.is_empty() || mark.is_some()).then(|| (items, mark.map(Some))))
                }
            }).boxed()
        })
    }

    pub fn uploads(self: &Arc<Self>, channel: &YouTubeChannel) -> YouTubePages {
        self.videos(&format!("UU{}", channel.id.get(2..).unwrap_or_default()))
    }

    /// The videos of a playlist, by its id.
    pub fn videos(self: &Arc<Self>, playlist: &str) -> YouTubePages {
        #[derive(Clone, Default)]
        struct Place {
            video: Option<String>,
            index: i64,
            visitor: Option<String>,
            seen: HashSet<String>,
        }
        let (me, playlist) = (self.clone(), playlist.to_owned());
        YouTubePages::new(move || {
            let (me, playlist) = (me.clone(), playlist.clone());
            futures::stream::try_unfold(Place::default(), move |mut place| {
                let (me, playlist) = (me.clone(), playlist.clone());
                async move {
                    let Some(list) = me.playlist_part(&playlist, place.video.as_deref(), place.index, place.visitor.as_deref()).await? else { return Ok(None) };
                    if place.visitor.is_none() {
                        place.visitor = list.at("responseContext").text("visitorData");
                    }
                    let mut videos = vec![];
                    for entry in playlist_of(&list).list("contents").iter().map(|e| e.at("playlistPanelVideoRenderer")).filter(|e| e.is_object()) {
                        let Some(id) = entry.text("videoId") else { continue };
                        place.video = Some(id.clone());
                        place.index = entry.at("navigationEndpoint").at("watchEndpoint").number("index").unwrap_or(0.0) as i64;
                        if place.seen.insert(id) && let Some(video) = read_renderer(entry) {
                            videos.push(YouTubeItem::Video(video));
                        }
                    }
                    Ok((!videos.is_empty()).then_some((videos, place)))
                }
            }).boxed()
        })
    }

    /// None at the end of the list.
    async fn playlist_part(&self, playlist: &str, video: Option<&str>, index: i64, visitor: Option<&str>) -> Result<Option<Value>> {
        for attempt in 0..TRIES {
            let question = json!({ "playlistId": playlist, "videoId": video.unwrap_or_default(), "playlistIndex": index });
            let answer = self.ask_site("next", question, visitor).await?;
            if playlist_of(&answer).is_object() {
                return Ok(Some(answer));
            }
            if index == 0 && attempt == 0 {
                // Some lists that YouTube makes itself only exist once somebody has opened them.
                self.page(&format!("playlist?list={}", escape(playlist))).await.ok();
            } else if index == 0 {
                break;
            }
        }
        // After the first videos it only means that there are no more.
        if index > 0 { Ok(None) } else { Err(Error::new("This list is private or not there any more.")) }
    }

    async fn playlist(&self, id: &str) -> Result<YouTubePlaylist> {
        let answer = self.ask_site("browse", json!({ "browseId": format!("VL{id}") }), None).await?;
        let sidebar = answer.at("sidebar").at("playlistSidebarRenderer").list("items");
        let Some(first) = sidebar.first().map(|s| s.at("playlistSidebarPrimaryInfoRenderer")).filter(|f| f.is_object()) else {
            let part = self.playlist_part(id, None, 0, None).await?.ok_or_else(unreadable)?;
            let list = playlist_of(&part);
            let video = list.list("contents").iter().find_map(|e| e.at("playlistPanelVideoRenderer").text("videoId"));
            return Ok(YouTubePlaylist {
                id: id.into(), title: list.text("title").ok_or_else(unreadable)?, picture: video.map(|v| certain_picture(&v)), channel: label(list.at("ownerName")),
            });
        };
        let form = first.at("titleForm").at("inlineFormRenderer").at("formField").at("textInputFormFieldRenderer");
        let pictures = first.at("thumbnailRenderer").as_object().into_iter().flat_map(|o| o.values()).find_map(|r| picture(r.at("thumbnail").list("thumbnails")));
        Ok(YouTubePlaylist {
            id: id.into(), title: label(first.at("title")).or_else(|| form.text("value")).ok_or_else(unreadable)?, picture: pictures,
            channel: sidebar.get(1).and_then(|s| label(s.at("playlistSidebarSecondaryInfoRenderer").at("videoOwner").at("videoOwnerRenderer").at("title"))),
        })
    }

    pub async fn channel(&self, id: &str) -> Result<YouTubeChannel> {
        self.channel_page(&format!("channel/{}", escape(id))).await
    }

    async fn channel_page(&self, path: &str) -> Result<YouTubeChannel> {
        let page = self.page(path).await?;
        let about = |name| meta(&page, name);
        let id = about("og:url").and_then(|u| u.split_once("channel/").map(|(_, id)| id.to_owned())).ok_or_else(unreadable)?;
        Ok(YouTubeChannel { id, title: about("og:title").ok_or_else(unreadable)?, picture: about("og:image") })
    }

    /// Whose video it is. Those in the history only know the name.
    pub async fn channel_of(&self, video: &YouTubeVideo) -> Result<YouTubeChannel> {
        let id = match &video.channel_id {
            Some(id) => id.clone(),
            None => self.video(&video.id).await?.channel_id.ok_or_else(unreadable)?,
        };
        self.channel(&id).await
    }

    async fn video(&self, id: &str) -> Result<YouTubeVideo> {
        let page = self.page(&format!("watch?v={id}&bpctr=9999999999")).await?;
        let written = page.split_once("ytInitialPlayerResponse = ").and_then(|(_, rest)| serde_json::Deserializer::from_str(rest).into_iter::<Value>().next()?.ok());
        let player = match written.filter(|p| p.at("videoDetails").is_object()) {
            Some(player) => player,
            None => self.player(&self.visitor(), id).await?,
        };
        let about = player.at("videoDetails");
        let live = about.is("isLive");
        let published = player.at("microformat").at("playerMicroformatRenderer").text("uploadDate").and_then(|d| date(&d));
        Ok(YouTubeVideo {
            id: id.into(), title: about.text("title").unwrap_or_default(), picture: Some(wide_picture(id)), channel: about.text("author").ok_or_else(unreadable)?,
            channel_id: about.text("channelId"), duration: about.text("lengthSeconds").filter(|_| !live).and_then(|s| Some(Duration::from_secs(s.parse().ok()?))),
            published: published.filter(|_| !live),
        })
    }

    /// What an address at YouTube points to, or none if the text is something to search for.
    pub async fn find(&self, text: &str) -> Result<Option<YouTubeItem>> {
        Ok(match read_address(text).map(|a| point(&a)) {
            None => None,
            Some(Some(Pointer::Video(id))) => Some(YouTubeItem::Video(self.video(&id).await?)),
            Some(Some(Pointer::Playlist(id))) => Some(YouTubeItem::Playlist(self.playlist(&id).await?)),
            Some(Some(Pointer::Channel(path))) => Some(YouTubeItem::Channel(self.channel_page(&path).await?)),
            Some(None) => return Err(unreadable()),
        })
    }

    /// The latest videos of these channels, newest first, from the feeds that YouTube offers for this.
    pub async fn latest(&self, channels: &[YouTubeChannel]) -> Result<Vec<YouTubeVideo>> {
        let asks: Vec<futures::future::BoxFuture<_>> = channels.iter().map(|c| futures::FutureExt::boxed(self.feed(c))).collect();
        let answers: Vec<_> = futures::stream::iter(asks).buffer_unordered(FEEDS_AT_ONCE).collect().await;
        let mut found = vec![];
        let mut problem = None;
        for answer in answers {
            match answer {
                Ok(videos) => found.extend(videos),
                Err(error) => problem = Some(error),
            }
        }
        // One channel without an answer should not hide the others.
        if let Some(problem) = problem.filter(|_| found.is_empty()) {
            return Err(problem);
        }
        found.sort_by_key(|v| std::cmp::Reverse(v.published));
        found.truncate(FEED_LIMIT);
        Ok(found)
    }

    /// Asks for the latest videos again, however new the last answer is.
    pub fn forget_latest(&self) {
        self.feeds.hold().clear();
    }

    async fn feed(&self, channel: &YouTubeChannel) -> Result<Vec<YouTubeVideo>> {
        if let Some((at, videos)) = self.feeds.hold().get(&channel.id) && at.elapsed() < FEED_AGE {
            return Ok(videos.clone());
        }
        let response = self.http.send(self.http.get(&format!("{SITE}/feeds/videos.xml?channel_id={}", escape(&channel.id)))).await.map_err(Problem::from)?;
        check_status(response.status().as_u16())?;
        let videos = read_feed(&text_of(read_all(response, MOST_BYTES).await.map_err(Problem::from)?), channel).ok_or_else(unreadable)?;
        self.feeds.hold().insert(channel.id.clone(), (Instant::now(), videos.clone()));
        Ok(videos)
    }

    // Playing

    /// Finds out how to play a video, up to this height. Captions are kept in the folder while it is open. Live means that it
    /// has no length, as far as is known, so it may be going on right now.
    pub async fn open(&self, id: &str, height: i32, live: bool, folder: &Path) -> Result<YouTubePlayback> {
        if live && let Some(url) = self.live_address(id).await? {
            return Ok(YouTubePlayback::live(url));
        }
        match self.files(id).await {
            Ok((formats, captions)) => YouTubePlayback::new(self.http.clone(), formats, height, captions, folder),
            Err(Problem::Unplayable(error)) if !live => match self.live_address(id).await? {
                // Whoever listed it may not have known that it is live.
                Some(url) => Ok(YouTubePlayback::live(url)),
                None => Err(error),
            },
            Err(problem) => Err(problem.into()),
        }
    }

    /// A small picture without sound, to show while the mouse rests on a card. None if there is none.
    pub async fn open_preview(&self, id: &str) -> Result<Option<YouTubePreview>> {
        let (formats, _) = self.files(id).await?;
        YouTubePreview::choose(&formats).map(|f| YouTubePreview::new(self.http.clone(), f)).transpose()
    }

    async fn live_address(&self, id: &str) -> Result<Option<String>> {
        match self.player(&self.visitor(), id).await {
            Ok(player) => Ok(player.at("streamingData").text("hlsManifestUrl")),
            Err(Problem::Unplayable(_)) => Ok(None),
            Err(problem) => Err(problem.into()),
        }
    }

    /// Without a new visitor after a refusal no video would play until Fernlight is started again.
    async fn files(&self, id: &str) -> std::result::Result<(Vec<YouTubeFormat>, Vec<CaptionTrack>), Problem> {
        for left in (0..VISITORS).rev() {
            let visitor = self.visitor();
            match self.files_for(&visitor, id).await {
                Err(Problem::Refused) if left > 0 => {
                    let mut present = self.visitor.hold();
                    // Another video may have asked for a new visitor meanwhile.
                    if Arc::ptr_eq(&present, &visitor) {
                        *present = Arc::default();
                    }
                }
                answer => return answer,
            }
        }
        Err(Problem::Refused)
    }

    async fn files_for(&self, visitor: &Visitor, id: &str) -> std::result::Result<(Vec<YouTubeFormat>, Vec<CaptionTrack>), Problem> {
        let player = self.player(visitor, id).await?;
        let data = player.at("streamingData");
        // Some have no address, because YouTube only sends them in a way of its own.
        let listed: Vec<_> = data.list("formats").iter().chain(data.list("adaptiveFormats")).filter_map(playback::read_format).collect();
        let formats: Vec<_> = futures::stream::iter(listed.into_iter().map(|f| self.check(f))).buffered(8).try_collect().await?;
        let formats: Vec<_> = formats.into_iter().flatten().collect();
        if formats.is_empty() {
            return Err(unplayable(None));
        }
        let captions = player.at("captions").at("playerCaptionsTracklistRenderer").list("captionTracks").iter().filter_map(|t| {
            let code = t.text("languageCode")?;
            Some(CaptionTrack { url: t.text("baseUrl")?, name: label(t.at("name")).unwrap_or_else(|| code.clone()), code, automatic: t.text("vssId").is_some_and(|v| v.starts_with("a.")) })
        });
        Ok((formats, captions.collect()))
    }

    /// YouTube sometimes names a wrong size, so this tries whether the last bytes are there.
    async fn check(&self, format: YouTubeFormat) -> std::result::Result<Option<YouTubeFormat>, Problem> {
        let url = playback::part_of(&format.url, (format.size - 2).max(0), format.size - 1);
        let status = self.http.send(self.http.get(&url)).await?.status().as_u16();
        match status {
            403 => Err(Problem::Refused),
            404 => Ok(None),
            _ => check_status(status).map(|()| Some(format)).map_err(Problem::from),
        }
    }

    /// Asks as the app of a headset, which gets nearly every video, and else as the one of a phone, which gets some for children.
    async fn player(&self, visitor: &Visitor, id: &str) -> std::result::Result<Value, Problem> {
        let name = visitor.name.get_or_try_init(|| async {
            let request = self.http.get(&format!("{SITE}/sw.js_data?hl=en")).header("Accept", "application/json");
            let text = self.send(visitor, request, "com.google.android.youtube/20.10.38 (Linux; U; ANDROID 11) gzip").await?;
            let data: Value = serde_json::from_str(text.trim_start_matches(")]}'")).map_err(|_| unreadable())?;
            data.pointer("/0/2/0/0/13").and_then(Value::as_str).filter(|n| !n.is_empty()).map(str::to_owned).ok_or_else(unreadable)
        }).await?;
        let vision = json!({
            "clientName": "VISIONOS", "clientVersion": "1.02", "deviceMake": "Apple", "deviceModel": "RealityDevice17,1", "osName": "visionOS",
            "osVersion": "26.5.23O471", "visitorData": name, "hl": "en", "gl": "US", "utcOffsetMinutes": 0,
        });
        match self.player_as(visitor, id, vision, VISION).await {
            Err(Problem::Unplayable(_) | Problem::Suspicious) => {}
            answer => return answer,
        }
        let android = json!({
            "clientName": "ANDROID", "clientVersion": "21.26.364", "androidSdkVersion": 30, "osName": "Android", "osVersion": "11", "visitorData": name,
            "hl": "en", "gl": "US", "utcOffsetMinutes": 0,
        });
        self.player_as(visitor, id, android, ANDROID).await
    }

    async fn player_as(&self, visitor: &Visitor, id: &str, client: Value, agent: &str) -> std::result::Result<Value, Problem> {
        let answer = self.ask(visitor, "player", json!({ "videoId": id, "contentCheckOk": true, "racyCheckOk": true }), client, agent).await?;
        let state = answer.at("playabilityStatus");
        if state.at("errorScreen").as_object().is_some_and(|s| s.keys().any(|k| k.contains("TrailerRenderer"))) {
            return Err(Error::new("This video has to be bought at YouTube.").into());
        }
        if !state.text("status").is_some_and(|s| s.eq_ignore_ascii_case("ok")) || !answer.at("videoDetails").is_object() {
            return Err(unplayable(state.text("reason")));
        }
        Ok(answer)
    }
}

/// Captions that YouTube has for a video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptionTrack {
    pub url: String,
    pub code: String,
    pub name: String,
    pub automatic: bool,
}

/// Agrees to cookies the way the website's own question does, because it shows no list without an answer.
fn cookie_header(visitor: &Visitor) -> String {
    let day = Utc::now().timestamp() / 86_400 * 86_400;
    let mut answer = vec![0x08, 0x02, 0x12, 0x13, 0x08, 0x03, 0x12, 0x09];
    answer.extend(b"813836352\x1a\x02en\x20\x01\x1a");
    let mut time = vec![0x08];
    let mut left = day as u64;
    while left >= 0x80 {
        time.push(left as u8 | 0x80);
        left >>= 7;
    }
    time.push(left as u8);
    answer.push(time.len() as u8);
    answer.extend(time);
    let own = visitor.cookies.hold();
    let own = own.iter().filter(|(name, _)| *name != "SOCS").map(|(name, value)| format!("; {name}={value}"));
    format!("SOCS={}{}", BASE64_URL_SAFE_NO_PAD.encode(answer), own.collect::<String>())
}

// Reading answers

/// What a page says about itself.
fn meta(page: &str, name: &str) -> Option<String> {
    static META: OnceLock<Regex> = OnceLock::new();
    let tag = META.get_or_init(|| Regex::new(r#"<meta\s+property="([^"]+)"\s+content="([^"]*)""#).unwrap());
    let text = tag.captures_iter(page).find(|c| &c[1] == name)?[2].to_owned();
    let plain = [("&quot;", "\""), ("&#39;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")].iter().fold(text, |t, (from, to)| t.replace(from, to));
    Some(plain).filter(|t| !t.is_empty())
}

fn playlist_of(answer: &Value) -> &Value {
    answer.at("contents").at("twoColumnWatchNextResults").at("playlist").at("playlist")
}

/// A text comes whole or in pieces.
fn label(text: &Value) -> Option<String> {
    text.text("simpleText").or_else(|| {
        let pieces: String = text.list("runs").iter().filter_map(|r| r.at("text").as_str()).collect();
        (!pieces.is_empty()).then_some(pieces)
    })
}

/// Everything inside, with its name, in its order.
fn walk<'a>(from: &'a Value, found: &mut impl FnMut(&'a str, &'a Value)) {
    match from {
        Value::Array(list) => list.iter().for_each(|v| walk(v, found)),
        Value::Object(object) => for (name, value) in object {
            found(name, value);
            walk(value, found);
        },
        _ => {}
    }
}

/// All values with this name, however deep.
fn all_named<'a>(from: &'a Value, wanted: &str) -> Vec<&'a Value> {
    let mut all = vec![];
    walk(from, &mut |name, value| if name == wanted { all.push(value) });
    all
}

fn channel_id(from: &Value) -> Option<String> {
    all_named(from, "browseId").into_iter().filter_map(Value::as_str).find(|b| b.starts_with("UC")).map(str::to_owned)
}

/// "1:02:03" as a length.
fn length(text: &str) -> Option<Duration> {
    let parts: Vec<_> = text.trim().split(':').collect();
    let fits = (2..=3).contains(&parts.len()) && parts.iter().all(|p| !p.is_empty() && p.len() < 6 && p.bytes().all(|b| b.is_ascii_digit()));
    fits.then(|| Duration::from_secs(parts.iter().fold(0, |sum, part| sum * 60 + part.parse::<u64>().unwrap_or(0))))
}

/// A video as search results, playlists and older suggestions describe it. Without a length it is live, or has not begun yet.
fn read_renderer(item: &Value) -> Option<YouTubeVideo> {
    let id = item.text("videoId").filter(|id| is_youtube_id(id))?;
    let by = ["longBylineText", "ownerText", "shortBylineText"].into_iter().map(|n| item.at(n)).find(|v| v.is_object()).unwrap_or(&Value::Null);
    let seconds = item.text("lengthSeconds").and_then(|s| s.parse().ok()).map(Duration::from_secs);
    let status = || all_named(item, "thumbnailOverlayTimeStatusRenderer").into_iter().find_map(|s| length(&label(s.at("text"))?));
    Some(YouTubeVideo {
        title: label(item.at("title")).unwrap_or_default(), picture: Some(wide_picture(&id)), channel: by.list("runs").first().and_then(|r| r.text("text")).or_else(|| label(by)).unwrap_or_default(),
        channel_id: channel_id(by), duration: seconds.or_else(|| length(&label(item.at("lengthText"))?)).or_else(status), published: None, id,
    })
}

/// Also returns the mark of the next part.
fn read_search(answer: &Value, kind: YouTubeKind) -> (Vec<YouTubeItem>, Option<String>) {
    let root = ["contents", "onResponseReceivedCommands"].into_iter().map(|n| answer.at(n)).find(|v| !v.is_null()).unwrap_or(&Value::Null);
    let items = match kind {
        YouTubeKind::Videos => all_named(root, "videoRenderer").into_iter().filter_map(read_renderer).map(YouTubeItem::Video).collect(),
        YouTubeKind::Channels => all_named(root, "channelRenderer").into_iter().filter_map(|c| Some(YouTubeItem::Channel(YouTubeChannel {
            id: c.text("channelId")?, title: label(c.at("title"))?, picture: picture(c.at("thumbnail").list("thumbnails")),
        }))).collect(),
        YouTubeKind::Playlists => {
            let new = all_named(root, "lockupViewModel").into_iter().filter(|p| p.text("contentType").is_none_or(|t| t.contains("PLAYLIST"))).filter_map(|p| {
                let about = p.at("metadata").at("lockupMetadataViewModel");
                let first = all_named(about, "metadataParts").into_iter().find_map(|m| m.as_array()?.first()?.at("text").text("content"));
                let image = p.at("contentImage").at("collectionThumbnailViewModel").at("primaryThumbnail").at("thumbnailViewModel").at("image");
                Some(YouTubePlaylist { id: p.text("contentId")?, title: about.at("title").text("content")?, picture: picture(image.list("sources")), channel: first })
            });
            let old = all_named(root, "playlistRenderer").into_iter().filter_map(|p| Some(YouTubePlaylist {
                id: p.text("playlistId")?, title: label(p.at("title"))?, picture: all_named(p, "thumbnails").into_iter().find_map(|t| picture(t.as_array()?)),
                channel: label(p.at("longBylineText")),
            }));
            new.chain(old).map(YouTubeItem::Playlist).collect()
        }
    };
    (items, all_named(root, "continuationCommand").into_iter().find_map(|c| c.text("token")))
}

fn read_feed(text: &str, channel: &YouTubeChannel) -> Option<Vec<YouTubeVideo>> {
    let feed = roxmltree::Document::parse(text).ok()?;
    let entries = feed.descendants().filter(|n| n.tag_name().name() == "entry");
    Some(entries.filter_map(|entry| {
        let value = |name| entry.children().find(|c| c.tag_name().name() == name).and_then(|c| c.text());
        let id = value("videoId").filter(|id| is_youtube_id(id))?;
        Some(YouTubeVideo {
            id: id.into(), title: value("title").unwrap_or_default().into(), picture: Some(wide_picture(id)), channel: channel.title.clone(),
            channel_id: Some(channel.id.clone()), duration: None, published: value("published").and_then(date),
        })
    }).collect())
}

// Addresses

pub fn is_address(text: &str) -> bool {
    read_address(text).is_some()
}

/// The address in the text if it is one of YouTube's, always with https.
fn read_address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.contains(' ') {
        return None;
    }
    let url = web(&if text.contains("://") { text.to_owned() } else { format!("https://{text}") })?;
    let host = url.host_str()?;
    let own = matches!(host, "youtu.be" | "youtube.com") || host.ends_with(".youtube.com");
    let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
    (own && url.path().len() > 1).then(|| format!("https://{}{}{query}", if host == "youtu.be" { host } else { "www.youtube.com" }, url.path()))
}

#[derive(Debug, PartialEq, Eq)]
enum Pointer {
    Video(String),
    Playlist(String),
    /// The path of its page.
    Channel(String),
}

fn point(address: &str) -> Option<Pointer> {
    let url = url::Url::parse(address).ok()?;
    let parameter = |name: &str| url.query_pairs().find(|(n, _)| n == name).map(|(_, v)| v.into_owned());
    let parts: Vec<_> = url.path().split('/').filter(|p| !p.is_empty()).map(unescape).collect();
    let parts: Vec<_> = parts.iter().map(String::as_str).collect();
    let short = url.host_str() == Some("youtu.be");
    let video = match parts[..] {
        ["watch", ..] => parameter("v"),
        ["embed" | "shorts" | "live", id, ..] => Some(id.to_owned()),
        [id, ..] if short => Some(id.to_owned()),
        _ => None,
    };
    if let Some(id) = video.filter(|id| is_youtube_id(id)) {
        return Some(Pointer::Video(id));
    }
    let fits = |text: &str| text.len() >= 2 && text.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if let Some(list) = parameter("list").filter(|l| fits(l)) {
        return Some(Pointer::Playlist(list));
    }
    match parts[..] {
        [handle, ..] if handle.strip_prefix('@').is_some_and(fits) => Some(Pointer::Channel(format!("@{}", escape(&handle[1..])))),
        [kind @ ("channel" | "c" | "user"), name, ..] if fits(name) => Some(Pointer::Channel(format!("{kind}/{}", escape(name)))),
        _ => None,
    }
}

// Lists that come in parts

type Parts = BoxStream<'static, Result<Vec<YouTubeItem>>>;

/// A list that YouTube hands out in parts.
pub struct YouTubePages {
    open: Box<dyn Fn() -> Parts + Send + Sync>,
    seen: HashSet<String>,
    parts: Option<Parts>,
}

impl YouTubePages {
    pub fn new(open: impl Fn() -> Parts + Send + Sync + 'static) -> Self {
        Self { open: Box::new(open), seen: HashSet::new(), parts: None }
    }

    /// The next items that were not there before, or none at the end. Goes on after a failure.
    pub async fn next(&mut self) -> Result<Option<Vec<YouTubeItem>>> {
        let parts = self.parts.get_or_insert_with(|| (self.open)());
        loop {
            match parts.next().await {
                None => return Ok(None),
                Some(Ok(items)) => {
                    let fresh: Vec<_> = items.into_iter().filter(|i| self.seen.insert(i.id().into())).collect();
                    if !fresh.is_empty() {
                        return Ok(Some(fresh));
                    }
                }
                Some(Err(error)) => {
                    // It cannot go on after a failure, so the next try begins again and leaves out what it has seen.
                    self.parts = None;
                    return Err(error);
                }
            }
        }
    }
}

// Following

/// A channel that a profile follows here. YouTube does not hear about it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct FollowedChannel {
    owner: String,
    channel: YouTubeChannel,
}

/// The channels that are followed, for each profile.
pub struct YouTubeFollows {
    file: JsonFile<Vec<FollowedChannel>>,
    owner: Box<dyn Fn() -> String + Send + Sync>,
    all: Mutex<Vec<FollowedChannel>>,
    pub changed: Event,
}

impl YouTubeFollows {
    pub fn new(folder: &Path, owner: impl Fn() -> String + Send + Sync + 'static) -> Self {
        let file = JsonFile::<Vec<FollowedChannel>>::new(folder.join("youtube.json"));
        Self { all: Mutex::new(file.load()), file, owner: Box::new(owner), changed: Event::default() }
    }

    pub fn channels(&self) -> Vec<YouTubeChannel> {
        let owner = (self.owner)();
        let mut channels: Vec<_> = self.all.hold().iter().filter(|f| f.owner == owner).map(|f| f.channel.clone()).collect();
        channels.sort_by_key(|c| c.title.to_lowercase());
        channels
    }

    pub fn contains(&self, id: &str) -> bool {
        self.channels().iter().any(|c| c.id == id)
    }

    /// Whether a video's channel is followed. One from the history only knows its channel by name.
    pub fn contains_channel_of(&self, video: &YouTubeVideo) -> bool {
        self.channels().iter().any(|c| match &video.channel_id {
            Some(id) => c.id == *id,
            None => c.title == video.channel,
        })
    }

    pub fn toggle(&self, channel: &YouTubeChannel) {
        let owner = (self.owner)();
        {
            let mut all = self.all.hold();
            let before = all.len();
            all.retain(|f| f.owner != owner || f.channel.id != channel.id);
            if all.len() == before {
                all.push(FollowedChannel { owner, channel: channel.clone() });
            }
            self.file.save_or_log(&all);
        }
        self.changed.raise(&());
    }
}

/// Whether YouTube made a picture larger than what was uploaded. That is one of the notes that come with it.
fn is_upscaled(notes: &str) -> bool {
    let notes = notes.replace('-', "+").replace('_', "/");
    let notes = BASE64_STANDARD.decode(notes.trim_end_matches('=').to_owned() + &"=".repeat((4 - notes.trim_end_matches('=').len() % 4) % 4)).unwrap_or_default();
    notes.windows(7).any(|w| w == b"\x0a\x02sr\x12\x011")
}

#[cfg(test)]
mod tests {
    include!("tests/youtube.rs");
}
