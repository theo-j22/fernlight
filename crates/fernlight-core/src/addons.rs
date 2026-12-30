//! Add-ons: their addresses, their answers, and the questions the app asks of all of them together.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures::future::{BoxFuture, join_all};
use futures::stream::{FuturesUnordered, StreamExt};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::collections::FolderSource;
use crate::fail;
use crate::models::*;
use crate::progress::PlaybackTarget;
use crate::sources::{SourcePicker, SourceWish};
use crate::storage::JsonFile;
use crate::torrents::TorrentLink;
use crate::util::*;

// Addresses

const MANIFEST: &str = "/manifest.json";

/// Turns what a user pastes into a manifest address, or returns none if it cannot be one.
pub fn manifest_url(input: &str) -> Option<String> {
    let text = input.trim();
    if text.is_empty() {
        return None;
    }
    const APP: &str = "stremio://";
    let text = if text.get(..APP.len()).is_some_and(|t| t.eq_ignore_ascii_case(APP)) {
        format!("https://{}", &text[APP.len()..])
    } else if !text.contains("://") {
        format!("https://{text}")
    } else {
        text.to_owned()
    };
    if text.contains(char::is_whitespace) {
        return None;
    }
    let url = web(&text)?;
    let path = url.path().trim_end_matches('/');
    let path = path.strip_suffix("/configure").unwrap_or(path);
    let path = if path.ends_with(MANIFEST) { path.to_owned() } else { format!("{path}{MANIFEST}") };
    let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
    Some(format!("{}{path}{query}", origin(&url)))
}

/// Scheme, name and port.
fn origin(url: &url::Url) -> String {
    let user = match (url.username(), url.password()) {
        ("", None) => String::new(),
        (name, None) => format!("{name}@"),
        (name, Some(password)) => format!("{name}:{password}@"),
    };
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    format!("{}://{user}{}{port}", url.scheme(), url.host_str().unwrap_or_default())
}

pub fn resource_url(manifest_url: &str, resource: &str, kind: &str, id: &str, extra: &[(&str, &str)]) -> String {
    let (root, query) = manifest_url.find('?').map_or((manifest_url, ""), |at| manifest_url.split_at(at));
    let root = root.strip_suffix(MANIFEST).unwrap_or(root);
    let mut url = format!("{root}/{}/{}/{}", escape(resource), escape(kind), escape(id));
    for (index, (name, value)) in extra.iter().enumerate() {
        url.push(if index == 0 { '/' } else { '&' });
        url.push_str(&format!("{}={}", escape(name), escape(value)));
    }
    url + ".json" + query
}

// What add-ons offer

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonResource {
    pub name: String,
    pub types: Vec<String>,
    pub id_prefixes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogExtra {
    pub name: String,
    pub is_required: bool,
    pub options: Vec<String>,
    /// The value the add-on wants when the user has not chosen one.
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonCatalog {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub extra: Vec<CatalogExtra>,
    /// Whether the add-on wants this as a row on Home, if it says.
    pub show_in_home: Option<bool>,
}

impl AddonCatalog {
    fn find(&self, name: &str) -> Option<&CatalogExtra> {
        self.extra.iter().find(|e| e.name.eq_ignore_ascii_case(name))
    }

    pub fn supports_paging(&self) -> bool {
        self.find("skip").is_some()
    }

    /// The genre to ask for when the add-on needs one and says which.
    pub fn default_genre(&self) -> Option<&str> {
        self.find("genre").filter(|g| g.is_required)?.default.as_deref()
    }

    /// Can be shown without asking the user anything first.
    pub fn is_browsable(&self) -> bool {
        self.extra.iter().all(|e| !e.is_required || (e.name.eq_ignore_ascii_case("genre") && e.default.is_some()))
    }

    /// Belongs on Home, unless the add-on says otherwise.
    pub fn is_for_home(&self) -> bool {
        self.is_browsable() && self.show_in_home != Some(false)
    }

    fn needs_only(&self, wanted: &CatalogExtra) -> bool {
        self.extra.iter().all(|e| !e.is_required || std::ptr::eq(e, wanted))
    }

    /// Accepts a search term and needs nothing else.
    pub fn is_searchable(&self) -> bool {
        self.find("search").is_some_and(|s| self.needs_only(s))
    }

    /// Can list the titles of this genre, spelled the way the add-on spells it.
    pub fn match_genre(&self, genre: &str) -> Option<&str> {
        let filter = self.find("genre").filter(|g| self.needs_only(g))?;
        filter.options.iter().find(|o| o.eq_ignore_ascii_case(genre)).map(String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddonManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub resources: Vec<AddonResource>,
    pub catalogs: Vec<AddonCatalog>,
    pub configuration_required: bool,
}

impl AddonManifest {
    pub fn supports(&self, resource: &str, kind: &str, id: &str) -> bool {
        self.resources.iter().any(|r| {
            r.name == resource && r.types.iter().any(|t| t == kind) && (r.id_prefixes.is_empty() || r.id_prefixes.iter().any(|p| id.starts_with(p)))
        })
    }
}

/// An add-on the user installed. The manifest is missing until it has loaded once.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct InstalledAddon {
    pub manifest_url: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// A name the user gave it in their Nuvio account.
    pub custom_name: Option<String>,
    #[serde(skip)]
    pub manifest: Option<Arc<AddonManifest>>,
    #[serde(skip)]
    pub error: Option<String>,
}

fn yes() -> bool {
    true
}

impl InstalledAddon {
    pub fn new(manifest_url: &str) -> Self {
        Self { manifest_url: manifest_url.into(), enabled: true, ..Self::default() }
    }

    pub fn display_name(&self) -> String {
        self.custom_name.clone().or_else(|| self.manifest.as_ref().map(|m| m.name.clone())).unwrap_or_else(|| host(&self.manifest_url))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogRef {
    pub addon: InstalledAddon,
    pub catalog: AddonCatalog,
}

impl CatalogRef {
    pub fn title(&self) -> String {
        format!("{} · {}", self.catalog.name, type_label(&self.catalog.kind))
    }

    /// Tells it from every other catalogue.
    pub fn key(&self) -> String {
        format!("{} {} {}", self.addon.manifest.as_ref().map_or("", |m| &m.id), self.catalog.kind, self.catalog.id)
    }
}

pub fn type_label(kind: &str) -> String {
    match kind.to_lowercase().as_str() {
        "movie" => "Movies".into(),
        "series" => "Series".into(),
        "tv" => "TV".into(),
        "channel" => "Channels".into(),
        "" => "Other".into(),
        _ => {
            let mut letters = kind.chars();
            letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
        }
    }
}

// Reading answers. Add-ons are written by many people, so an entry that is missing something essential is skipped and a
// field of the wrong type is treated as absent.

pub mod parser {
    use super::*;

    const NOT_JSON: &str = "The add-on sent something that is not valid JSON.";

    fn parse(json: &str) -> Result<Value> {
        serde_json::from_str(json).map_err(|_| Error::new(NOT_JSON))
    }

    pub fn manifest(json: &str) -> Result<AddonManifest> {
        let root = parse(json)?;
        let (types, prefixes) = (strings(&root, "types"), strings(&root, "idPrefixes"));
        let required = |name: &str| text(&root, name).ok_or_else(|| Error::new(format!("The add-on manifest has no \"{name}\".")));
        Ok(AddonManifest {
            id: required("id")?,
            name: required("name")?,
            version: text(&root, "version").unwrap_or_else(|| "0.0.0".into()),
            description: text(&root, "description").unwrap_or_default(),
            configuration_required: root.at("behaviorHints").is("configurationRequired"),
            resources: root.list("resources").iter().filter_map(|r| resource(r, &types, &prefixes)).collect(),
            catalogs: root.list("catalogs").iter().filter_map(catalog).collect(),
        })
    }

    /// The titles, and how many entries the add-on sent.
    pub fn catalog_items(json: &str) -> Result<(Vec<MediaItem>, usize)> {
        let root = parse(json)?;
        let metas = root.list("metas");
        Ok((distinct_by(metas.iter().filter_map(item), MediaItem::key), metas.len()))
    }

    pub fn details(json: &str, addon: &str) -> Result<Option<MediaDetails>> {
        let root = parse(json)?;
        let meta = root.at("meta");
        let Some(item) = item(meta) else { return Ok(None) };
        let trailers = meta.list("trailerStreams").iter().map(|t| text(t, "ytId"))
            .chain(meta.list("trailers").iter().map(|t| text(t, "source").or_else(|| text(t, "ytId"))))
            .flatten().filter(|id| is_youtube_id(id));
        let mut episodes = distinct_by(meta.list("videos").iter().filter_map(|v| video(v, addon)), |v| v.id.clone());
        episodes.sort_by_key(|v| (v.season.unwrap_or(1), v.number.unwrap_or(i32::MAX), v.released));
        Ok(Some(MediaDetails {
            item,
            runtime: text(meta, "runtime"),
            logo: text(meta, "logo"),
            tmdb_id: text(meta, "moviedb_id").filter(|n| n.bytes().all(|b| b.is_ascii_digit())),
            default_video_id: text(meta.at("behaviorHints"), "defaultVideoId"),
            trailers: distinct_by(trailers, String::clone).into_iter().enumerate()
                .map(|(index, id)| Trailer { name: if index == 0 { "Trailer".into() } else { format!("Trailer {}", index + 1) }, youtube_id: id }).collect(),
            genres: names(meta, &["genres", "genre"]),
            directors: names(meta, &["director", "directors"]),
            cast: names(meta, &["cast"]),
            episodes,
        }))
    }

    pub fn streams(json: &str, addon: &str) -> Result<Vec<StreamSource>> {
        Ok(stream_list(&parse(json)?, addon))
    }

    pub fn subtitles(json: &str) -> Result<Vec<SubtitleTrack>> {
        Ok(subtitle_list(&parse(json)?))
    }

    fn resource(e: &Value, types: &[String], prefixes: &[String]) -> Option<AddonResource> {
        if let Value::String(name) = e {
            return Some(AddonResource { name: name.clone(), types: types.to_vec(), id_prefixes: prefixes.to_vec() });
        }
        let or = |own: Vec<String>, all: &[String]| if own.is_empty() { all.to_vec() } else { own };
        Some(AddonResource { name: text(e, "name")?, types: or(strings(e, "types"), types), id_prefixes: or(strings(e, "idPrefixes"), prefixes) })
    }

    fn catalog(e: &Value) -> Option<AddonCatalog> {
        let (kind, id) = (text(e, "type")?, text(e, "id")?);
        let mut extra: Vec<_> = e.list("extra").iter().filter_map(|x| {
            Some(CatalogExtra { name: text(x, "name")?, is_required: x.is("isRequired"), options: strings(x, "options"), default: text(x, "default") })
        }).collect();
        // Older manifests list the same information as plain names.
        if extra.is_empty() {
            let required = strings(e, "extraRequired");
            let all = strings(e, "extraSupported").into_iter().chain(required.clone());
            extra = distinct_by(all, String::clone).into_iter()
                .map(|name| CatalogExtra { is_required: required.contains(&name), name, options: vec![], default: None }).collect();
        }
        Some(AddonCatalog { name: text(e, "name").unwrap_or_else(|| id.clone()), kind, id, extra, show_in_home: e.at("showInHome").as_bool() })
    }

    fn item(e: &Value) -> Option<MediaItem> {
        Some(MediaItem {
            id: text(e, "id")?,
            kind: text(e, "type")?,
            name: text(e, "name")?,
            poster: text(e, "poster"),
            background: text(e, "background").or_else(|| text(e, "banner")),
            description: text(e, "description"),
            release_info: text(e, "releaseInfo").or_else(|| text(e, "year")),
            rating: text(e, "imdbRating"),
            shape: match text(e, "posterShape").map(|s| s.to_lowercase()).as_deref() {
                Some("square") => ArtworkShape::Square,
                Some("landscape") => ArtworkShape::Landscape,
                _ => ArtworkShape::Poster,
            },
        })
    }

    fn video(e: &Value, addon: &str) -> Option<Episode> {
        let id = text(e, "id")?;
        let number = integer(e, "episode").or_else(|| integer(e, "number"));
        let title = text(e, "title").or_else(|| text(e, "name")).or_else(|| number.map(|n| format!("Episode {n}")))?;
        Some(Episode {
            id,
            title,
            season: integer(e, "season"),
            number,
            thumbnail: text(e, "thumbnail"),
            overview: text(e, "overview").or_else(|| text(e, "description")),
            released: text(e, "released").and_then(|t| date(&t)),
            streams: stream_list(e, addon),
        })
    }

    fn stream_list(parent: &Value, addon: &str) -> Vec<StreamSource> {
        parent.list("streams").iter().filter_map(|s| stream(s, addon)).collect()
    }

    fn stream(e: &Value, addon: &str) -> Option<StreamSource> {
        e.as_object()?;
        let (url, external, hints) = (text(e, "url"), text(e, "externalUrl"), e.at("behaviorHints"));
        let is_web = |u: &Option<String>| u.as_deref().is_some_and(|u| web(u).is_some());
        let is_torrent = |u: &Option<String>| u.as_deref().map(str::to_lowercase).is_some_and(|u| u.starts_with("magnet:") || u.starts_with("torrent:"));
        let hash = text(e, "infoHash");
        let mut torrent = None;
        let (kind, target) = if is_web(&url) {
            (SourceKind::Direct, url)
        } else if is_torrent(&url) || is_torrent(&external) || hash.is_some() {
            let sources = strings(e, "sources");
            torrent = hash.and_then(|h| TorrentLink::from_stream(&h, &sources, integer(e, "fileIdx")))
                .or_else(|| TorrentLink::from_magnet(&url?)).or_else(|| TorrentLink::from_magnet(&external?));
            (SourceKind::Torrent, None)
        } else if text(e, "nzbUrl").is_some() {
            (SourceKind::Usenet, None)
        } else if is_web(&external) {
            (SourceKind::External, external)
        } else if text(e, "ytId").is_some() {
            (SourceKind::YouTube, None)
        } else if url.is_some() || external.is_some() || e.at("clientResolve").is_object() {
            (SourceKind::Unsupported, None)
        } else {
            return None;
        };
        Some(StreamSource {
            kind,
            addon_name: addon.into(),
            url: target,
            torrent,
            name: text(e, "name"),
            description: text(e, "description").or_else(|| text(e, "title")),
            file_name: text(hints, "filename"),
            group: text(hints, "bingeGroup"),
            size_bytes: text(hints, "videoSize").and_then(|s| s.parse().ok()).filter(|&s| s > 0),
            ready_at: None,
            server_id: None,
            request_headers: headers(hints.at("proxyHeaders").at("request")),
            subtitles: subtitle_list(e),
        })
    }

    /// What a plugin answered: a list of sources that names things a little differently from an add-on.
    pub fn plugin_sources(json: &str, plugin: &str) -> Result<Vec<StreamSource>> {
        let root = parse(json)?;
        Ok(root.as_array().map_or(vec![], |list| list.iter().filter_map(|s| plugin_source(s, plugin)).collect()))
    }

    fn plugin_source(e: &Value, plugin: &str) -> Option<StreamSource> {
        e.as_object()?;
        let url = shown(e, "url").or_else(|| shown(e.at("url"), "url"));
        let torrent = shown(e, "infoHash").and_then(|h| TorrentLink::from_stream(&h, &[], integer(e, "fileIdx")))
            .or_else(|| TorrentLink::from_magnet(url.as_deref()?));
        let direct = torrent.is_none() && url.as_deref().is_some_and(|u| web(u).is_some());
        if torrent.is_none() && !direct {
            return None;
        }
        // Encrypted video needs a key exchange that the players do not have.
        let keys = e.at("behaviorHints").at("clearKeys");
        let locked = keys.is_object() || keys.is_array() || keys.is_string();
        let (name, title, size) = (shown(e, "name"), shown(e, "title"), shown(e, "size"));
        let other_title = title.clone().filter(|_| title != name);
        let facts = distinct_by([other_title, shown(e, "quality"), size.clone(), shown(e, "language")].into_iter().flatten(), String::clone).join(" · ");
        Some(StreamSource {
            kind: if locked { SourceKind::Unsupported } else if direct { SourceKind::Direct } else { SourceKind::Torrent },
            addon_name: plugin.into(),
            url: url.filter(|_| direct),
            torrent,
            name: name.or(title).or_else(|| Some(plugin.into())),
            description: Some(facts).filter(|f| !f.is_empty()),
            size_bytes: size.and_then(|s| size_of(&s)),
            request_headers: headers(e.at("headers")),
            subtitles: subtitle_list(e),
            ..StreamSource::default()
        })
    }

    /// Text to show. Careless plugins turn objects into text, which nobody can read.
    fn shown(e: &Value, name: &str) -> Option<String> {
        text(e, name).filter(|t| !t.contains("[object"))
    }

    fn size_of(text: &str) -> Option<i64> {
        static SIZE: OnceLock<Regex> = OnceLock::new();
        let found = SIZE.get_or_init(|| Regex::new(r"(?i)(\d{1,5}(?:[.,]\d{1,3})?)\s*([KMGT])i?B").unwrap()).captures(text)?;
        let number: f64 = found[1].replace(',', ".").parse().ok()?;
        let unit: i64 = match found[2].to_uppercase().as_str() { "T" => 1 << 40, "G" => 1 << 30, "M" => 1 << 20, _ => 1 << 10 };
        Some((number * unit as f64) as i64)
    }

    fn headers(from: &Value) -> BTreeMap<String, String> {
        let mut found: BTreeMap<String, String> = BTreeMap::new();
        for (name, value) in from.as_object().into_iter().flatten() {
            // A line break in a value could smuggle in another header.
            if let Some(value) = scalar(value).filter(|v| !v.contains(['\n', '\r'])) {
                found.retain(|n, _| !n.eq_ignore_ascii_case(name));
                found.insert(name.clone(), value);
            }
        }
        found
    }

    fn subtitle_list(parent: &Value) -> Vec<SubtitleTrack> {
        parent.list("subtitles").iter().filter_map(|s| {
            Some(SubtitleTrack {
                url: text(s, "url").filter(|u| web(u).is_some())?,
                language: text(s, "lang").or_else(|| text(s, "language")).unwrap_or_else(|| "und".into()),
                name: text(s, "label").or_else(|| text(s, "name")),
            })
        }).collect()
    }

    fn text(e: &Value, name: &str) -> Option<String> {
        scalar(e.at(name))
    }

    fn scalar(value: &Value) -> Option<String> {
        let text = match value {
            Value::String(text) => text.trim().to_owned(),
            Value::Number(number) => number.to_string(),
            _ => return None,
        };
        Some(text).filter(|t| !t.is_empty())
    }

    fn integer(e: &Value, name: &str) -> Option<i32> {
        text(e, name)?.parse().ok()
    }

    fn strings(e: &Value, name: &str) -> Vec<String> {
        e.list(name).iter().filter_map(scalar).collect()
    }

    /// People and genres arrive as a list of names, a list of objects, or one comma-separated string.
    fn names(e: &Value, fields: &[&str]) -> Vec<String> {
        for field in fields {
            let list = distinct_by(e.list(field).iter().filter_map(|x| scalar(x).or_else(|| text(x, "name"))), String::clone);
            if !list.is_empty() {
                return list;
            }
            if let Some(text) = text(e, field) {
                return text.split(',').map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned).collect();
            }
        }
        vec![]
    }
}

// Asking one of them

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CatalogResult {
    pub items: Vec<MediaItem>,
    /// Where the next page begins, if there may be one.
    pub next: Option<usize>,
}

pub struct AddonClient {
    http: Http,
}

impl AddonClient {
    const MOST: usize = 24 * 1024 * 1024;

    pub fn new(http: Http) -> Self {
        Self { http }
    }

    pub fn http() -> Http {
        Http::new(Some(Duration::from_secs(25)))
    }

    async fn fetch<T>(&self, url: &str, parse: impl FnOnce(&str) -> Result<T>) -> Result<T> {
        let explain = |failure| match failure {
            Failure::TooSlow => Error::temporary("The add-on took too long to answer."),
            _ => Error::temporary("The add-on could not be reached."),
        };
        let response = self.http.send(self.http.get(url)).await.map_err(explain)?;
        if !response.status().is_success() {
            fail!("The add-on answered with error {}.", response.status().as_u16());
        }
        parse(&text_of(read_all(response, Self::MOST).await.map_err(explain)?))
    }

    pub async fn manifest(&self, url: &str) -> Result<AddonManifest> {
        self.fetch(url, parser::manifest).await
    }

    pub async fn catalog(&self, source: &CatalogRef, skip: usize, search: Option<&str>, genre: Option<&str>) -> Result<CatalogResult> {
        let catalog = &source.catalog;
        let genre = genre.or_else(|| catalog.default_genre().filter(|_| search.is_none()));
        let skipped = skip.to_string();
        let mut extra = vec![];
        extra.extend(search.map(|s| ("search", s)));
        extra.extend(genre.map(|g| ("genre", g)));
        extra.extend((skip > 0).then_some(("skip", skipped.as_str())));
        let url = resource_url(&source.addon.manifest_url, "catalog", &catalog.kind, &catalog.id, &extra);
        self.fetch(&url, |json| {
            let (items, sent) = parser::catalog_items(json)?;
            // Counts what the add-on sent, not what survived parsing, or the next page would overlap.
            Ok(CatalogResult { items, next: (catalog.supports_paging() && sent > 0).then_some(skip + sent) })
        }).await
    }

    pub async fn details(&self, addon: &InstalledAddon, kind: &str, id: &str) -> Result<Option<MediaDetails>> {
        self.fetch(&resource_url(&addon.manifest_url, "meta", kind, id, &[]), |json| parser::details(json, &addon.display_name())).await
    }

    pub async fn streams(&self, addon: &InstalledAddon, kind: &str, video: &str) -> Result<Vec<StreamSource>> {
        self.fetch(&resource_url(&addon.manifest_url, "stream", kind, video, &[]), |json| parser::streams(json, &addon.display_name())).await
    }

    pub async fn subtitles(&self, addon: &InstalledAddon, kind: &str, video: &str) -> Result<Vec<SubtitleTrack>> {
        self.fetch(&resource_url(&addon.manifest_url, "subtitles", kind, video, &[]), parser::subtitles).await
    }
}

// All of them together

pub type Loading = BoxFuture<'static, Result<Vec<StreamSource>>>;

/// Someone who may have sources for a video.
#[derive(Clone)]
pub struct SourceProvider {
    pub name: String,
    /// One of many, and failing often is part of its work.
    pub is_plugin: bool,
    pub load: Arc<dyn Fn() -> Loading + Send + Sync>,
}

impl SourceProvider {
    pub fn new<F>(name: String, load: impl Fn() -> F + Send + Sync + 'static) -> Self
    where
        F: Future<Output = Result<Vec<StreamSource>>> + Send + 'static,
    {
        Self { name, is_plugin: false, load: Arc::new(move || Box::pin(load())) }
    }
}

type Providers = Box<dyn Fn(&PlaybackTarget) -> Vec<SourceProvider> + Send + Sync>;
type Checker = Arc<dyn Fn(Vec<StreamSource>) -> BoxFuture<'static, Vec<StreamSource>> + Send + Sync>;

/// What the rest of the app adds to the add-ons.
#[derive(Default)]
struct Helpers {
    own: OnceLock<Providers>,
    plugins: OnceLock<Providers>,
    check: OnceLock<Checker>,
}

struct Installed {
    file: JsonFile<Vec<InstalledAddon>>,
    addons: Vec<InstalledAddon>,
    locked: Option<String>,
    /// Counts the lists that were opened, so that late answers do not end up in another one.
    list: u64,
    loaded: Arc<tokio::sync::OnceCell<()>>,
}

pub struct AddonStore {
    pub client: Arc<AddonClient>,
    state: Mutex<Installed>,
    helpers: Helpers,
    pub changed: Event,
    /// The user installed or switched an add-on (its new state) or removed it (none).
    pub edited: Event<(String, Option<InstalledAddon>)>,
}

impl AddonStore {
    pub fn new(folder: &Path, client: Arc<AddonClient>) -> Arc<Self> {
        let file = JsonFile::new(folder.join("addons.json"));
        let state = Installed { addons: file.load(), file, locked: None, list: 0, loaded: Arc::default() };
        Arc::new(Self { client, state: Mutex::new(state), helpers: Helpers::default(), changed: Event::default(), edited: Event::default() })
    }

    /// Why add-ons cannot be changed here, or none if they can.
    pub fn locked(&self) -> Option<String> {
        self.state.hold().locked.clone()
    }

    pub fn set_locked(&self, reason: Option<String>) {
        self.state.hold().locked = reason;
    }

    /// Switches to the add-ons in another folder.
    pub fn open(&self, folder: &Path) {
        {
            let mut state = self.state.hold();
            state.file = JsonFile::new(folder.join("addons.json"));
            state.addons = state.file.load();
            state.locked = None;
            state.list += 1;
            state.loaded = Arc::default();
        }
        self.changed.raise(&());
    }

    /// Takes over the list from an account, keeping manifests that are already loaded.
    pub async fn replace(&self, addons: Vec<InstalledAddon>) -> Result<()> {
        {
            let mut state = self.state.hold();
            let next: Vec<_> = distinct_by(addons, |a| a.manifest_url.clone()).into_iter().map(|a| {
                match state.addons.iter().find(|o| o.manifest_url == a.manifest_url) {
                    Some(old) => InstalledAddon { manifest: old.manifest.clone(), error: old.error.clone(), ..a },
                    None => a,
                }
            }).collect();
            if next == state.addons {
                return Ok(());
            }
            state.addons = next;
            state.file.save(&state.addons)?;
        }
        self.reload_some(|a| a.manifest.is_none()).await;
        Ok(())
    }

    pub fn all(&self) -> Vec<InstalledAddon> {
        self.state.hold().addons.clone()
    }

    fn active(&self) -> Vec<(InstalledAddon, Arc<AddonManifest>)> {
        self.all().into_iter().filter(|a| a.enabled).filter_map(|a| a.manifest.clone().map(|m| (a, m))).collect()
    }

    /// Loads every manifest once. Later calls wait for the same work.
    pub async fn ensure_loaded(&self) {
        let loaded = self.state.hold().loaded.clone();
        loaded.get_or_init(|| self.reload_some(|a| a.manifest.is_none())).await;
    }

    pub async fn reload(&self) {
        self.reload_some(|_| true).await;
    }

    async fn reload_some(&self, which: impl Fn(&InstalledAddon) -> bool) {
        let (list, addons) = {
            let state = self.state.hold();
            (state.list, state.addons.iter().filter(|a| which(a)).cloned().collect::<Vec<_>>())
        };
        join_all(addons.into_iter().map(async |addon| {
            let answer = self.client.manifest(&addon.manifest_url).await;
            let mut state = self.state.hold();
            if state.list != list {
                return;
            }
            if let Some(known) = state.addons.iter_mut().find(|a| a.manifest_url == addon.manifest_url) {
                match answer {
                    Ok(manifest) => (known.manifest, known.error) = (Some(Arc::new(manifest)), None),
                    Err(error) => known.error = Some(error.message),
                }
            }
        })).await;
        self.changed.raise(&());
    }

    pub async fn install(&self, input: &str) -> Result<InstalledAddon> {
        const TWICE: &str = "That add-on is already installed.";
        if let Some(reason) = self.locked() {
            fail!("{reason}");
        }
        let Some(url) = manifest_url(input) else { fail!("That is not a web address.") };
        if self.all().iter().any(|a| a.manifest_url == url) {
            fail!("{TWICE}");
        }
        let manifest = self.client.manifest(&url).await?;
        if manifest.configuration_required {
            fail!("{} has to be configured on its website first. Paste the address it gives you afterwards.", manifest.name);
        }
        let addon = InstalledAddon { manifest: Some(Arc::new(manifest)), ..InstalledAddon::new(&url) };
        {
            let mut state = self.state.hold();
            if state.addons.iter().any(|a| a.manifest_url == url) {
                fail!("{TWICE}");
            }
            state.addons.push(addon.clone());
            state.file.save(&state.addons)?;
        }
        self.edited.raise(&(url, Some(addon.clone())));
        self.changed.raise(&());
        Ok(addon)
    }

    pub fn remove(&self, url: &str) -> Result<()> {
        {
            let mut state = self.state.hold();
            if state.locked.is_some() {
                return Ok(());
            }
            state.addons.retain(|a| a.manifest_url != url);
            state.file.save(&state.addons)?;
        }
        self.edited.raise(&(url.into(), None));
        self.changed.raise(&());
        Ok(())
    }

    pub fn set_enabled(&self, url: &str, enabled: bool) -> Result<()> {
        let addon = {
            let mut state = self.state.hold();
            if state.locked.is_some() {
                return Ok(());
            }
            let Some(addon) = state.addons.iter_mut().find(|a| a.manifest_url == url && a.enabled != enabled) else { return Ok(()) };
            addon.enabled = enabled;
            let addon = addon.clone();
            state.file.save(&state.addons)?;
            addon
        };
        self.edited.raise(&(url.into(), Some(addon)));
        self.changed.raise(&());
        Ok(())
    }

    fn catalogs(&self, filter: impl Fn(&AddonCatalog) -> bool) -> Vec<CatalogRef> {
        self.active().into_iter().flat_map(|(addon, manifest)| {
            manifest.catalogs.iter().filter(|c| filter(c)).map(|c| CatalogRef { addon: addon.clone(), catalog: c.clone() }).collect::<Vec<_>>()
        }).collect()
    }

    pub fn home_catalogs(&self) -> Vec<CatalogRef> {
        self.catalogs(AddonCatalog::is_for_home)
    }

    pub fn search_catalogs(&self) -> Vec<CatalogRef> {
        self.catalogs(AddonCatalog::is_searchable)
    }

    /// The first catalogue that lists one of these genres, trying the title's main genre first.
    pub fn genre_catalog(&self, kind: &str, genres: &[String]) -> Option<(CatalogRef, String)> {
        let catalogs = self.catalogs(|c| c.kind == kind);
        genres.iter().find_map(|genre| catalogs.iter().find_map(|c| c.catalog.match_genre(genre).map(|m| (c.clone(), m.to_owned()))))
    }

    /// The catalogue a folder names. Another add-on may have the same one, for example after a reinstall.
    pub fn catalog_for(&self, source: &FolderSource) -> Option<CatalogRef> {
        let same = self.catalogs(|c| Some(&c.kind) == source.kind.as_ref());
        let wanted = source.catalog_id.as_deref()?;
        let own = |id: &str| same.iter().find(|c| c.addon.manifest.as_ref().map(|m| &m.id) == source.addon_id.as_ref() && c.catalog.id == id);
        own(wanted).or_else(|| own(wanted.split(',').next()?)).or_else(|| same.iter().find(|c| c.catalog.id == wanted)).cloned()
    }

    /// Asks add-ons in order until one knows the title.
    pub async fn details(&self, item: &MediaItem) -> Result<Option<MediaDetails>> {
        let mut failure = None;
        for (addon, manifest) in self.active() {
            if !manifest.supports("meta", &item.kind, &item.id) {
                continue;
            }
            match self.client.details(&addon, &item.kind, &item.id).await {
                Ok(Some(details)) => return Ok(Some(details)),
                Ok(None) => {}
                Err(error) => failure = failure.or(Some(error)),
            }
        }
        failure.map_or(Ok(None), Err)
    }

    /// Places other than add-ons to look for sources, which come first.
    pub fn set_own_sources(&self, find: impl Fn(&PlaybackTarget) -> Vec<SourceProvider> + Send + Sync + 'static) {
        self.helpers.own.set(Box::new(find)).ok();
    }

    /// Plugins, which are slower and come last.
    pub fn set_plugin_sources(&self, find: impl Fn(&PlaybackTarget) -> Vec<SourceProvider> + Send + Sync + 'static) {
        self.helpers.plugins.set(Box::new(find)).ok();
    }

    /// Has a last look at the sources of an add-on.
    pub fn set_checker(&self, check: impl Fn(Vec<StreamSource>) -> BoxFuture<'static, Vec<StreamSource>> + Send + Sync + 'static) {
        self.helpers.check.set(Arc::new(check)).ok();
    }

    /// Everyone who may have sources for a film or episode.
    pub fn sources_for(&self, target: &PlaybackTarget) -> Vec<SourceProvider> {
        let check = self.helpers.check.get().cloned();
        let checked = move |load: Arc<dyn Fn() -> Loading + Send + Sync>| -> Arc<dyn Fn() -> Loading + Send + Sync> {
            let check = check.clone();
            Arc::new(move || {
                let (loading, check) = (load(), check.clone());
                Box::pin(async move {
                    let sources = loading.await?;
                    Ok(match check {
                        Some(check) => check(sources).await,
                        None => sources,
                    })
                })
            })
        };
        let mut all = self.helpers.own.get().map_or(vec![], |find| find(target));
        for (addon, manifest) in self.active() {
            if !manifest.supports("stream", &target.item.kind, &target.video_id) {
                continue;
            }
            let (client, kind, video, name) = (self.client.clone(), target.item.kind.clone(), target.video_id.clone(), addon.display_name());
            let provider = SourceProvider::new(name, move || {
                let (client, addon, kind, video) = (client.clone(), addon.clone(), kind.clone(), video.clone());
                async move { client.streams(&addon, &kind, &video).await }
            });
            all.push(SourceProvider { load: checked(provider.load), ..provider });
        }
        if let Some(find) = self.helpers.plugins.get() {
            all.extend(find(target).into_iter().map(|p| SourceProvider { load: checked(p.load), ..p }));
        }
        all
    }

    /// Finds a source without asking the user. Returns none if none will do.
    pub async fn find_source(&self, target: &PlaybackTarget, wish: SourceWish, limit: Duration) -> Option<StreamSource> {
        self.ensure_loaded().await;
        let providers = self.sources_for(target);
        let mut picker = SourcePicker::new(wish, providers.len() + 1);
        if let Some(own) = picker.add(0, target.episode.as_ref().map_or(vec![], |e| e.streams.clone())) {
            return Some(own);
        }
        let end = tokio::time::Instant::now() + limit;
        let mut asking: FuturesUnordered<_> = providers.iter().enumerate().map(|(index, provider)| {
            let loading = (provider.load)();
            async move { (index, tokio::time::timeout_at(end, loading).await.ok().and_then(|r| r.ok()).unwrap_or_default()) }
        }).collect();
        while let Some((index, sources)) = asking.next().await {
            if let Some(found) = picker.add(index + 1, sources) {
                return Some(found);
            }
        }
        None
    }

    pub async fn subtitles(&self, kind: &str, video: &str) -> Vec<SubtitleTrack> {
        let asked = self.active().into_iter().filter(|(_, m)| m.supports("subtitles", kind, video));
        let lists = join_all(asked.map(async |(addon, _)| self.client.subtitles(&addon, kind, video).await.unwrap_or_default())).await;
        distinct_by(lists.into_iter().flatten(), |s| s.url.clone())
    }
}

#[cfg(test)]
mod tests {
    include!("tests/addons.rs");
}
