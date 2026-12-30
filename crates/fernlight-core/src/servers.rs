//! Finds the user's own films and episodes on a media server. Playing asks for the file as it is, never for a conversion.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use serde_json::Value;
use tokio::time::Instant;

use crate::connections::{Connections, MediaServer, ServerLibrary};
use crate::fail;
use crate::models::*;
use crate::progress::PlaybackTarget;
use crate::util::*;

/// One film or series on a server, with the ids that other catalogues know it by.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    id: String,
    imdb: Option<String>,
    tmdb: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Jellyfin,
    Emby,
    Plex,
}

#[derive(Clone)]
pub struct ServerClient {
    http: Http,
    pub server: MediaServer,
    kind: Kind,
}

const PAGE: usize = 1000;
const MOST: usize = 50_000;
const INDEX_AGE: Duration = Duration::from_secs(15 * 60);

type Index = Shared<BoxFuture<'static, Result<Arc<Vec<Entry>>>>>;
static INDEXES: OnceLock<Mutex<HashMap<String, (Index, Instant)>>> = OnceLock::new();

fn kind_of(server: &MediaServer) -> Option<Kind> {
    match server.kind.as_str() {
        "jellyfin" => Some(Kind::Jellyfin),
        "emby" => Some(Kind::Emby),
        "plex" => Some(Kind::Plex),
        _ => None,
    }
}

/// Adds the token. It is kept out of the source until then, because sources are written to disk.
pub fn authorize(source: StreamSource, connections: &Connections) -> Result<StreamSource> {
    let server = connections.servers.iter().find(|s| Some(&s.id) == source.server_id.as_ref());
    let own = |url: &str, server: &MediaServer| url.strip_prefix(&server.address).is_some_and(|rest| rest.starts_with('/'));
    let Some((server, kind, url)) = server.and_then(|s| Some((s, kind_of(s)?, source.url.clone().filter(|u| own(u, s))?))) else {
        fail!("This media server is not connected any more.");
    };
    // For players that cannot send headers.
    let parameter = match kind { Kind::Jellyfin => "ApiKey", Kind::Emby => "api_key", Kind::Plex => "X-Plex-Token" };
    let sign = |url: &str| format!("{url}{}{parameter}={}", if url.contains('?') { '&' } else { '?' }, escape(&server.token));
    let subtitles = source.subtitles.into_iter().map(|s| if own(&s.url, server) { SubtitleTrack { url: sign(&s.url), ..s } } else { s }).collect();
    Ok(StreamSource { server_id: None, url: Some(sign(&url)), subtitles, ..source })
}

/// How the app introduces itself to Jellyfin and Emby.
pub fn who(server: &str, token: Option<&str>) -> String {
    let token = token.map(|t| format!(", Token=\"{}\"", t.replace('"', ""))).unwrap_or_default();
    format!("MediaBrowser Client=\"Fernlight\", Device=\"Windows PC\", DeviceId=\"fernlight-{}\", Version=\"0.3\"{token}", server.replace('"', ""))
}

/// How the app introduces itself to Plex.
pub fn identify(request: reqwest::RequestBuilder, client: &str, token: Option<&str>) -> reqwest::RequestBuilder {
    let request = request.header("X-Plex-Product", "Fernlight").header("X-Plex-Version", "0.3").header("X-Plex-Client-Identifier", client)
        .header("X-Plex-Platform", "Windows").header("X-Plex-Device-Name", "Fernlight on Windows");
    match token {
        Some(token) => request.header("X-Plex-Token", token),
        None => request,
    }
}

impl ServerClient {
    pub fn new(server: MediaServer, http: Http) -> Option<Self> {
        kind_of(&server).map(|kind| Self { http, server, kind })
    }

    fn is_emby(&self) -> bool {
        self.kind == Kind::Emby
    }

    pub fn can_have(&self, kind: &str) -> bool {
        matches!(kind, "movie" | "series") && self.server.libraries.iter().any(|l| l.holds(kind))
    }

    /// The files of a film or episode.
    pub async fn find(&self, target: &PlaybackTarget) -> Result<Vec<StreamSource>> {
        let kind = target.item.kind.as_str();
        let Some((imdb, tmdb)) = ids_of(target).filter(|_| self.can_have(kind)) else { return Ok(vec![]) };
        let mut found = vec![];
        for library in self.server.libraries.iter().filter(|l| l.holds(kind)) {
            let index = self.index(library, kind).await?;
            for entry in index.iter().filter(|e| (imdb.is_some() && e.imdb == imdb) || (tmdb.is_some() && e.tmdb == tmdb)) {
                let mut id = entry.id.clone();
                if kind == "series" {
                    let (Some(season), Some(number)) = (target.season(), target.number()) else { return Ok(vec![]) };
                    let Some(episode) = self.find_episode(&id, season, number).await? else { continue };
                    id = episode;
                }
                found.extend(self.sources(&id).await?);
            }
        }
        Ok(distinct_by(found, |s| s.url.clone()))
    }

    /// What was added last, newest first, as kinds and IMDb ids. Titles without one are left out, because add-ons need it to
    /// describe them.
    pub async fn latest(&self, library: &ServerLibrary, count: usize) -> Result<Vec<(&'static str, String)>> {
        let mut latest = vec![];
        for kind in ["movie", "series"] {
            if library.holds(kind) {
                let (entries, _) = self.list(library, kind, 0, count * 2, true).await?;
                latest.extend(entries.into_iter().filter_map(|e| e.imdb).take(count).map(|imdb| (kind, imdb)));
            }
        }
        Ok(latest)
    }

    /// The ids of all titles in a library, read once and shared by everyone who asks.
    fn index(&self, library: &ServerLibrary, kind: &str) -> Index {
        let key = format!("{} {} {} {kind}", self.server.id, self.server.user_id, library.id);
        let mut indexes = INDEXES.get_or_init(Mutex::default).hold();
        if let Some((known, at)) = indexes.get(&key) && at.elapsed() < INDEX_AGE && !matches!(known.peek(), Some(Err(_))) {
            return known.clone();
        }
        let (me, library, kind) = (self.clone(), library.clone(), kind.to_owned());
        let loading = spawn(async move {
            let mut all = vec![];
            for start in (0..MOST).step_by(PAGE) {
                let (page, total) = me.list(&library, &kind, start, PAGE, false).await?;
                let empty = page.is_empty();
                all.extend(page);
                if empty || start + PAGE >= total {
                    break;
                }
            }
            Ok(Arc::new(all))
        });
        let index = loading.map(|done| done.unwrap_or_else(|_| Err(Error::new("The media server could not be read.")))).boxed().shared();
        indexes.insert(key, (index.clone(), Instant::now()));
        index
    }

    async fn read(&self, path: &str) -> Result<Value> {
        let server = &self.server;
        let request = match self.kind {
            Kind::Plex => identify(self.http.get(&format!("{}{path}", server.address)), &format!("fernlight-{}", server.id), Some(&server.token)),
            _ => {
                let name = if self.is_emby() { "X-Emby-Authorization" } else { "Authorization" };
                self.http.get(&format!("{}{path}", self.root())).header(name, who(&server.id, Some(&server.token)))
            }
        };
        read(&self.http, &server.name, request).await
    }

    fn root(&self) -> String {
        format!("{}{}", self.server.address, if self.is_emby() { "/emby" } else { "" })
    }

    fn user(&self) -> String {
        format!("userId={}", escape(&self.server.user_id))
    }

    fn items(&self) -> String {
        if self.is_emby() { format!("/Users/{}/Items", escape(&self.server.user_id)) } else { "/Items".into() }
    }

    /// The libraries with films or series that the user may see.
    pub async fn libraries(&self) -> Result<Vec<ServerLibrary>> {
        if self.kind == Kind::Plex {
            let body = self.read("/library/sections").await?;
            return Ok(body.at("MediaContainer").list("Directory").iter().filter_map(|d| {
                let kind = match d.text("type")?.as_str() { "movie" => "movie", "show" => "series", _ => return None };
                Some(ServerLibrary { id: d.text("key")?, name: d.text("title").unwrap_or_default(), kind: kind.into() })
            }).collect());
        }
        let path = if self.is_emby() { format!("/Users/{}/Views", escape(&self.server.user_id)) } else { format!("/UserViews?{}", self.user()) };
        Ok(self.read(&path).await?.list("Items").iter().filter_map(|v| {
            let kind = match v.text("CollectionType").map(|t| t.to_lowercase()).as_deref() {
                Some("movies") => "movie",
                Some("tvshows") => "series",
                None | Some("mixed") if v.text("Type").as_deref() == Some("CollectionFolder") => "mixed",
                _ => return None,
            };
            Some(ServerLibrary { id: v.text("Id")?, name: v.text("Name").unwrap_or_default(), kind: kind.into() })
        }).collect())
    }

    async fn list(&self, library: &ServerLibrary, kind: &str, start: usize, count: usize, newest: bool) -> Result<(Vec<Entry>, usize)> {
        let library = escape(&library.id);
        if self.kind == Kind::Plex {
            let body = self.read(&format!(
                "/library/sections/{library}/all?type={}&includeGuids=1&sort={}&X-Plex-Container-Start={start}&X-Plex-Container-Size={count}",
                if kind == "movie" { 1 } else { 2 }, if newest { "addedAt:desc" } else { "titleSort" })).await?;
            let body = body.at("MediaContainer");
            let guid = |item: &Value, scheme: &str| item.list("Guid").iter().find_map(|g| g.text("id")?.strip_prefix(scheme).map(str::to_owned));
            let entries = body.list("Metadata").iter().filter_map(|m| Some(Entry { id: m.text("ratingKey")?, imdb: guid(m, "imdb://"), tmdb: guid(m, "tmdb://") }));
            return Ok((entries.collect(), body.number("totalSize").unwrap_or(0.0) as usize));
        }
        let body = self.read(&format!(
            "{}?{}&parentId={library}&recursive=true&includeItemTypes={}&fields=ProviderIds&enableImages=false&enableUserData=false&enableTotalRecordCount=true\
             &{}&startIndex={start}&limit={count}", self.items(), self.user(), if kind == "movie" { "Movie" } else { "Series" },
            if newest { "sortBy=DateCreated&sortOrder=Descending" } else { "sortBy=SortName" })).await?;
        let provider = |item: &Value, name: &str| {
            let ids = item.at("ProviderIds");
            ids.as_object()?.keys().find(|k| k.eq_ignore_ascii_case(name)).and_then(|k| ids.text(k))
        };
        let entries = body.list("Items").iter().filter_map(|i| Some(Entry { id: i.text("Id")?, imdb: provider(i, "imdb"), tmdb: provider(i, "tmdb") }));
        Ok((entries.collect(), body.number("TotalRecordCount").unwrap_or(0.0) as usize))
    }

    async fn find_episode(&self, series: &str, season: i32, number: i32) -> Result<Option<String>> {
        let (series, wanted, number) = (escape(series), Some(f64::from(season)), f64::from(number));
        if self.kind == Kind::Plex {
            let body = self.read(&format!("/library/metadata/{series}/allLeaves")).await?;
            return Ok(body.at("MediaContainer").list("Metadata").iter()
                .find(|e| e.number("parentIndex") == wanted && e.number("index") == Some(number)).and_then(|e| e.text("ratingKey")));
        }
        let body = self.read(&format!("/Shows/{series}/Episodes?{}&season={season}&enableImages=false&enableUserData=false", self.user())).await?;
        Ok(body.list("Items").iter().find(|e| e.number("ParentIndexNumber") == wanted && e.text("LocationType").as_deref() != Some("Virtual")
            && e.number("IndexNumber").is_some_and(|first| number >= first && number <= e.number("IndexNumberEnd").unwrap_or(first))).and_then(|e| e.text("Id")))
    }

    async fn sources(&self, id: &str) -> Result<Vec<StreamSource>> {
        if self.kind == Kind::Plex { self.plex_sources(id).await } else { self.browser_sources(id).await }
    }

    async fn browser_sources(&self, id: &str) -> Result<Vec<StreamSource>> {
        let id = escape(id);
        let item = self.read(&if self.is_emby() { format!("{}/{id}?fields=MediaSources", self.items()) } else { format!("/Items/{id}?{}&fields=MediaSources", self.user()) }).await?;
        Ok(item.list("MediaSources").iter().filter(|s| s.text("Type").as_deref() != Some("Placeholder")).filter_map(|s| {
            let streams = s.list("MediaStreams");
            let of = |kind: &str| streams.iter().find(|m| m.text("Type").as_deref() == Some(kind)).unwrap_or(&Value::Null);
            let (video, audio, source) = (of("Video"), of("Audio"), escape(&s.text("Id")?));
            let stream = format!("{}/Videos/{id}", self.root());
            let subtitles = streams.iter().filter(|m| m.text("Type").as_deref() == Some("Subtitle") && m.is("IsExternal") && m.is("IsTextSubtitleStream"))
                .filter_map(|m| {
                    let kind = if matches!(m.text("Codec").as_deref(), Some("ass" | "ssa")) { "ass" } else { "srt" };
                    Some(SubtitleTrack {
                        url: format!("{stream}/{source}/Subtitles/{}/0/Stream.{kind}", m.number("Index")? as i64),
                        language: m.text("Language").unwrap_or_else(|| "und".into()), name: m.text("DisplayTitle"),
                    })
                }).collect();
            let title = [quality(video.number("Width"), video.number("Height")).map(str::to_owned), s.text("Name")];
            let facts = [video.text("DisplayTitle"), audio.text("DisplayTitle"), s.text("Container").map(|c| c.to_uppercase())];
            Some(self.source(Some(join(title, " ")), join(facts, ", "), s.text("Path"), s.number("Size"), format!("{stream}/stream?static=true&mediaSourceId={source}"), subtitles))
        }).collect())
    }

    async fn plex_sources(&self, id: &str) -> Result<Vec<StreamSource>> {
        let body = self.read(&format!("/library/metadata/{}?includeGuids=1", escape(id))).await?;
        let media = body.at("MediaContainer").list("Metadata").first().map_or(&[][..], |m| m.list("Media"));
        Ok(media.iter().filter_map(|media| {
            // A film in several parts would play only the first, so it is left out.
            let [part] = media.list("Part") else { return None };
            let own = |key: Option<String>| key.filter(|k| k.starts_with('/')).map(|k| format!("{}{k}", self.server.address));
            let resolution = media.text("videoResolution").map(|r| if r.bytes().all(|b| b.is_ascii_digit()) { format!("{r}p") } else { r.to_uppercase() });
            let facts = ["videoCodec", "audioCodec", "container"].map(|n| media.text(n).map(|t| t.to_uppercase()));
            let subtitles = part.list("Stream").iter()
                .filter(|s| s.number("streamType") == Some(3.0) && matches!(s.text("codec").as_deref(), Some("srt" | "subrip" | "ass" | "ssa" | "vtt" | "webvtt")))
                .filter_map(|s| Some(SubtitleTrack { url: own(s.text("key"))?, language: s.text("languageCode").unwrap_or_else(|| "und".into()), name: s.text("displayTitle") }))
                .collect();
            Some(self.source(resolution, join(facts, ", "), part.text("file"), part.number("size"), own(part.text("key"))?, subtitles))
        }).collect())
    }

    fn source(&self, title: Option<String>, description: String, path: Option<String>, size: Option<f64>, url: String, subtitles: Vec<SubtitleTrack>) -> StreamSource {
        StreamSource {
            kind: SourceKind::Direct, addon_name: self.server.name.clone(), server_id: Some(self.server.id.clone()), description: Some(description),
            file_name: path.map(|p| file_name(&p).into()), size_bytes: size.map(|s| s as i64), url: Some(url), subtitles,
            group: Some(format!("{} {}", self.server.id, title.as_deref().unwrap_or_default())), name: title, ..StreamSource::default()
        }
    }
}

fn join<const N: usize>(parts: [Option<String>; N], between: &str) -> String {
    parts.into_iter().flatten().collect::<Vec<_>>().join(between)
}

/// Reads "tt123" and "tmdb:123".
fn ids_of(target: &PlaybackTarget) -> Option<(Option<String>, Option<String>)> {
    [&target.item.id, &target.video_id].into_iter().find_map(|id| {
        let mut parts = id.split(':');
        match parts.next()? {
            first if first.starts_with("tt") => Some((Some(first.into()), None)),
            "tmdb" => Some((None, Some(parts.next()?.into()))),
            _ => None,
        }
    })
}

/// The standard size that is nearest. Black bars are often cut away, so the width counts as if the picture were 16:9.
pub fn quality(width: Option<f64>, height: Option<f64>) -> Option<&'static str> {
    const SIZES: [(f64, &str); 8] =
        [(2160.0, "4K"), (1440.0, "1440p"), (1080.0, "1080p"), (720.0, "720p"), (576.0, "576p"), (480.0, "480p"), (360.0, "360p"), (240.0, "240p")];
    let lines = height.unwrap_or(0.0).max(width.unwrap_or(0.0) * 9.0 / 16.0);
    let distance = |size: f64| (size / lines).ln().abs();
    (lines > 0.0).then(|| SIZES.into_iter().min_by(|a, b| distance(a.0).total_cmp(&distance(b.0))).map(|s| s.1)).flatten()
}

#[cfg(test)]
mod tests {
    include!("tests/servers.rs");
}
