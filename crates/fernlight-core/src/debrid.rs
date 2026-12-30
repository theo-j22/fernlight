//! Services that have already downloaded many torrents and hand them out as ordinary links, so that this PC never joins the
//! torrent. Only torrents that the service has ready are used. Nothing is queued there.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use reqwest::{Method, RequestBuilder};
use serde_json::{Value, json};
use tokio::time::Instant;

use crate::connections::{Connections, GetConnections};
use crate::fail;
use crate::models::*;
use crate::servers;
use crate::torrents::{self, TorrentLink};
use crate::util::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebridFile {
    pub url: String,
    pub name: Option<String>,
    pub size: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Service {
    TorBox,
    Premiumize,
    RealDebrid,
}

#[derive(Clone)]
pub struct Debrid {
    http: Http,
    key: String,
    service: Service,
}

const TORBOX: &str = "https://api.torbox.app/v1/api/torrents";
const PREMIUMIZE: &str = "https://www.premiumize.me/api";
const REAL_DEBRID: &str = "https://api.real-debrid.com/rest/1.0";

impl Debrid {
    /// The one that the user has connected.
    pub fn new(connections: &Connections, http: &Http) -> Option<Self> {
        [("debrid:torbox", Service::TorBox), ("debrid:premiumize", Service::Premiumize), ("debrid:realdebrid", Service::RealDebrid)].into_iter()
            .find_map(|(name, service)| Some(Self { http: http.clone(), key: connections.key(name)?.into(), service }))
    }

    pub fn name(&self) -> &'static str {
        match self.service {
            Service::TorBox => "TorBox",
            Service::Premiumize => "Premiumize",
            Service::RealDebrid => "Real-Debrid",
        }
    }

    /// Which of these torrents are ready, in small letters, or none if the service cannot tell.
    pub async fn find_ready(&self, hashes: &[String]) -> Result<Option<HashSet<String>>> {
        match self.service {
            Service::TorBox => {
                let hashes: Vec<_> = hashes.iter().map(|h| h.to_lowercase()).collect();
                let answer = self.read(self.request(Method::POST, &format!("{TORBOX}/checkcached?format=object")).json(&json!({ "hashes": hashes }))).await?;
                Ok(Some(answer.at("data").as_object().map(|o| o.keys().map(|k| k.to_lowercase()).collect()).unwrap_or_default()))
            }
            Service::Premiumize => {
                let form: Vec<_> = hashes.iter().map(|h| ("items[]", h)).collect();
                let answer = self.read(self.request(Method::POST, &format!("{PREMIUMIZE}/cache/check")).form(&form)).await?;
                self.check_answer(&answer)?;
                Ok(Some(answer.list("response").iter().zip(hashes).filter(|(ready, _)| **ready == Value::Bool(true)).map(|(_, h)| h.to_lowercase()).collect()))
            }
            Service::RealDebrid => Ok(None),
        }
    }

    /// The link to the wanted video, or none if the torrent is not ready.
    pub async fn get(&self, link: &TorrentLink, hint: Option<&str>, episode: Option<&Episode>) -> Result<Option<DebridFile>> {
        match self.service {
            Service::TorBox => self.torbox(link, hint, episode).await,
            Service::Premiumize => self.premiumize(link, hint, episode).await,
            Service::RealDebrid => self.real_debrid(link, hint, episode).await,
        }
    }

    async fn torbox(&self, link: &TorrentLink, hint: Option<&str>, episode: Option<&Episode>) -> Result<Option<DebridFile>> {
        let form = reqwest::multipart::Form::new().text("magnet", link.magnet()).text("add_only_if_cached", "true").text("allow_zip", "false");
        let (status, created) = self.send(self.request(Method::POST, &format!("{TORBOX}/createtorrent")).multipart(form)).await?;
        if status == 409 || created.text("error").as_deref() == Some("DOWNLOAD_NOT_CACHED") {
            return Ok(None);
        }
        check(self.name(), status)?;
        let data = created.at("data");
        let Some(id) = data.text("torrent_id").or_else(|| data.text("id")) else { return Ok(None) };

        let found = self.read(self.request(Method::GET, &format!("{TORBOX}/mylist?id={}&bypass_cache=true", escape(&id)))).await?;
        let files = found.at("data").list("files");
        let path = |f: &Value| f.text("name").or_else(|| f.text("short_name")).unwrap_or_default();
        let Some(file) = pick(files, path, "size", link, hint, episode)? else { return Ok(None) };

        // This one request takes the key in the address and not in a header.
        let address = format!("{TORBOX}/requestdl?token={}&torrent_id={}&file_id={}&zip_link=false&redirect=false", escape(&self.key), escape(&id),
            escape(&file.text("id").unwrap_or_default()));
        let answer = self.read(self.http.get(&address)).await?;
        let name = file.text("short_name").or_else(|| file.text("name").map(|n| file_name(&n).into()));
        Ok(answer.text("data").map(|url| DebridFile { url, name, size: file.number("size").map(|s| s as i64) }))
    }

    async fn premiumize(&self, link: &TorrentLink, hint: Option<&str>, episode: Option<&Episode>) -> Result<Option<DebridFile>> {
        let answer = self.read(self.request(Method::POST, &format!("{PREMIUMIZE}/transfer/directdl")).form(&[("src", link.magnet())])).await?;
        if answer.text("status").as_deref() == Some("error")
            && answer.text("message").is_some_and(|m| contains_ignoring_case(&m, "cache") || contains_ignoring_case(&m, "not found"))
        {
            return Ok(None);
        }
        self.check_answer(&answer)?;
        let files: Vec<_> = answer.list("content").iter().filter(|f| f.text("link").is_some()).cloned().collect();
        let Some(file) = pick(&files, |f| f.text("path").unwrap_or_default(), "size", link, hint, episode)? else { return Ok(None) };
        Ok(Some(DebridFile { url: file.text("link").unwrap_or_default(), name: file.text("path").map(|p| file_name(&p).into()), size: file.number("size").map(|s| s as i64) }))
    }

    /// Premiumize reports failures inside a successful answer.
    fn check_answer(&self, answer: &Value) -> Result<()> {
        if answer.text("status").as_deref() == Some("error") {
            fail!("{}: {}", self.name(), answer.text("message").unwrap_or_else(|| "unknown error".into()));
        }
        Ok(())
    }

    /// Real-Debrid cannot say beforehand what is ready, so the torrent is added and removed again if it is not.
    async fn real_debrid(&self, link: &TorrentLink, hint: Option<&str>, episode: Option<&Episode>) -> Result<Option<DebridFile>> {
        let added = self.read(self.request(Method::POST, &format!("{REAL_DEBRID}/torrents/addMagnet")).form(&[("magnet", link.magnet())])).await?;
        let Some(id) = added.text("id") else { return Ok(None) };
        let mut unused = Added { service: self, id: Some(id.clone()) };

        let info = async || self.read(self.request(Method::GET, &format!("{REAL_DEBRID}/torrents/info/{id}"))).await;
        let listed = info().await?;
        let Some(file) = pick(listed.list("files"), |f| f.text("path").unwrap_or_default(), "bytes", link, hint, episode)? else { return Ok(None) };
        let choice = self.request(Method::POST, &format!("{REAL_DEBRID}/torrents/selectFiles/{id}")).form(&[("files", file.text("id").unwrap_or_default())]);
        check(self.name(), self.send(choice).await?.0)?;
        let info = info().await?;
        let Some(part) = info.list("links").first().and_then(Value::as_str).filter(|_| info.text("status").as_deref() == Some("downloaded")) else { return Ok(None) };
        let answer = self.read(self.request(Method::POST, &format!("{REAL_DEBRID}/unrestrict/link")).form(&[("link", part)])).await?;
        let Some(url) = answer.text("download") else { return Ok(None) };
        unused.id = None;
        Ok(Some(DebridFile { url, name: answer.text("filename"), size: answer.number("filesize").map(|s| s as i64) }))
    }

    fn request(&self, method: Method, url: &str) -> RequestBuilder {
        self.http.request(method, url).bearer_auth(&self.key)
    }

    async fn send(&self, request: RequestBuilder) -> Result<(u16, Value)> {
        ask(&self.http, self.name(), request).await
    }

    async fn read(&self, request: RequestBuilder) -> Result<Value> {
        read(&self.http, self.name(), request).await
    }
}

/// Removes a torrent from Real-Debrid again, unless it was of use.
struct Added<'a> {
    service: &'a Debrid,
    id: Option<String>,
}

impl Drop for Added<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let service = self.service.clone();
            spawn(async move { service.send(service.request(Method::DELETE, &format!("{REAL_DEBRID}/torrents/delete/{id}"))).await.ok() });
        }
    }
}

/// None if there are no files at all.
fn pick<'a>(
    files: &'a [Value], path: impl Fn(&Value) -> String, size: &str, link: &TorrentLink, hint: Option<&str>, episode: Option<&Episode>,
) -> Result<Option<&'a Value>> {
    if files.is_empty() {
        return Ok(None);
    }
    let names: Vec<_> = files.iter().map(|f| (path(f), f.number(size).unwrap_or(0.0) as i64)).collect();
    // The numbers of the files can differ from those in the torrent, so names come first.
    let index = if hint.is_none() && episode.is_none() { link.file_index } else { None };
    match torrents::choose(&names, index, hint, episode, true) {
        Some(index) => Ok(Some(&files[index])),
        None => Err(Error::new("This torrent does not say clearly which of its files is the right one. Choose another source.")),
    }
}

/// Turns what an add-on or media server names into something that can be played, just before it is needed.
pub struct SourceResolver {
    http: Http,
    connections: GetConnections,
    allow_torrents: Box<dyn Fn() -> bool + Send + Sync>,
    use_debrid: Box<dyn Fn() -> bool + Send + Sync>,
    links: Mutex<HashMap<String, (DebridFile, Instant)>>,
}

const LINK_AGE: Duration = Duration::from_secs(15 * 60);
const CHECK_LIMIT: Duration = Duration::from_secs(5);

impl SourceResolver {
    pub fn new(
        http: Http, connections: GetConnections, allow_torrents: impl Fn() -> bool + Send + Sync + 'static, use_debrid: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self { http, connections, allow_torrents: Box::new(allow_torrents), use_debrid: Box::new(use_debrid), links: Mutex::default() }
    }

    pub fn debrid(&self) -> Option<Debrid> {
        if (self.use_debrid)() { Debrid::new(&(self.connections)(), &self.http) } else { None }
    }

    /// Marks the torrents that the debrid service has ready.
    pub async fn mark(&self, sources: Vec<StreamSource>) -> Vec<StreamSource> {
        let hashes = sources.iter().filter_map(|s| s.torrent.as_ref()).map(|t| t.info_hash.clone());
        let mut hashes = distinct_by(hashes, |h| h.to_lowercase());
        hashes.truncate(100);
        let Some(debrid) = self.debrid().filter(|_| !hashes.is_empty()) else { return sources };
        let Ok(Ok(Some(ready))) = tokio::time::timeout(CHECK_LIMIT, debrid.find_ready(&hashes)).await else { return sources };
        sources.into_iter().map(|s| match &s.torrent {
            Some(link) if ready.contains(&link.info_hash.to_lowercase()) => StreamSource { ready_at: Some(debrid.name().into()), ..s },
            _ => s,
        }).collect()
    }

    /// Playing this could join the torrent from this PC, which the user has to agree to.
    pub fn needs_consent(&self, source: &StreamSource) -> bool {
        source.torrent.is_some() && source.ready_at.is_none() && !(self.allow_torrents)()
    }

    /// Returns a source with a link, or the torrent itself if it has to be downloaded here.
    pub async fn resolve(&self, source: StreamSource, episode: Option<&Episode>) -> Result<StreamSource> {
        if source.server_id.is_some() {
            return servers::authorize(source, &(self.connections)());
        }
        let Some(link) = source.torrent.clone().filter(|_| source.url.is_none()) else { return Ok(source) };
        let allowed = (self.allow_torrents)();
        let Some(debrid) = self.debrid() else {
            return match &source.ready_at {
                Some(service) if !allowed => Err(Error::new(format!("{service} is not connected any more. Choose another source."))),
                _ => Ok(source),
            };
        };
        let key = format!("{} {} {:?} {:?} {:?}", debrid.name(), link.info_hash, link.file_index, source.file_name, episode.map(|e| (e.season, e.number)));
        let known = self.links.hold().get(&key).filter(|(_, at)| at.elapsed() < LINK_AGE).map(|(file, _)| file.clone());
        let file = match known {
            Some(file) => Some(file),
            None => match debrid.get(&link, source.file_name.as_deref(), episode).await {
                // Without a debrid promise the torrent itself is as good.
                Err(_) if source.ready_at.is_none() && allowed => None,
                answer => answer?,
            },
        };
        if let Some(file) = file {
            self.links.hold().entry(key).or_insert_with(|| (file.clone(), Instant::now()));
            return Ok(StreamSource {
                kind: SourceKind::Direct, url: Some(file.url), torrent: None, file_name: file.name.or(source.file_name.clone()),
                size_bytes: file.size.or(source.size_bytes), request_headers: Default::default(), ..source
            });
        }
        // Joining a torrent after promising not to would be a nasty surprise.
        if source.ready_at.is_some() || !allowed {
            fail!("{} does not have this torrent ready. Choose another source.", debrid.name());
        }
        Ok(source)
    }

    /// A link that did not work must not be used again.
    pub fn forget(&self) {
        self.links.hold().clear();
    }
}

#[cfg(test)]
mod tests {
    include!("tests/debrid.rs");
}
