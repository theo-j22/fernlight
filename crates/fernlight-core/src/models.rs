//! Titles, episodes and sources.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_repr::{Deserialize_repr, Serialize_repr};

use crate::torrents::TorrentLink;
use crate::util::Time;
use crate::youtube;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum ArtworkShape {
    #[default]
    Poster,
    Square,
    Landscape,
}

/// A title as it appears in a catalogue row, search result or the library.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct MediaItem {
    pub id: String,
    /// "movie", "series" or anything else that an add-on makes up.
    #[serde(rename = "Type")]
    pub kind: String,
    pub name: String,
    pub poster: Option<String>,
    pub background: Option<String>,
    pub description: Option<String>,
    pub release_info: Option<String>,
    pub rating: Option<String>,
    pub shape: ArtworkShape,
}

impl MediaItem {
    pub fn new(id: &str, kind: &str, name: &str) -> Self {
        Self { id: id.into(), kind: kind.into(), name: name.into(), ..Self::default() }
    }

    pub fn key(&self) -> String {
        format!("{}:{}", self.kind, self.id)
    }

    /// A single file, or a video of YouTube. Add-ons, trackers and the account know nothing about these.
    pub fn is_loose(&self) -> bool {
        self.kind == "file" || self.is_youtube()
    }

    pub fn is_youtube(&self) -> bool {
        self.kind == youtube::ITEM_TYPE
    }

    pub fn is_series(&self) -> bool {
        self.kind == "series"
    }

    pub fn is_movie(&self) -> bool {
        self.kind == "movie"
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Episode {
    pub id: String,
    pub title: String,
    pub season: Option<i32>,
    pub number: Option<i32>,
    pub released: Option<Time>,
    pub thumbnail: Option<String>,
    pub overview: Option<String>,
    /// Sources some add-ons embed in the episode itself instead of serving separately.
    pub streams: Vec<StreamSource>,
}

impl Episode {
    pub fn is_released(&self, now: Time) -> bool {
        self.released.is_none_or(|at| at <= now)
    }

    pub fn label(&self) -> String {
        match (self.season, self.number) {
            (Some(s), Some(n)) => format!("S{s} E{n}"),
            (None, Some(n)) => format!("Episode {n}"),
            _ => String::new(),
        }
    }

    pub fn is_special(&self) -> bool {
        self.season == Some(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct MediaDetails {
    pub item: MediaItem,
    pub runtime: Option<String>,
    /// A picture of the title's name.
    pub logo: Option<String>,
    pub default_video_id: Option<String>,
    /// Its number at TMDB, if the add-on says it.
    pub tmdb_id: Option<String>,
    pub genres: Vec<String>,
    pub directors: Vec<String>,
    pub cast: Vec<String>,
    pub episodes: Vec<Episode>,
    pub trailers: Vec<Trailer>,
}

impl MediaDetails {
    /// Seasons in viewing order, with specials (season 0) last.
    pub fn seasons(&self) -> Vec<i32> {
        seasons(&self.episodes)
    }
}

pub fn seasons(episodes: &[Episode]) -> Vec<i32> {
    let mut all: Vec<i32> = episodes.iter().map(|e| e.season.unwrap_or(1)).collect();
    all.sort_by_key(|&s| if s == 0 { i32::MAX } else { s });
    all.dedup();
    all
}

/// A trailer at YouTube.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Trailer {
    pub name: String,
    #[serde(rename = "YouTubeId")]
    pub youtube_id: String,
}

impl Trailer {
    pub fn page(&self) -> String {
        format!("https://www.youtube.com/watch?v={}", self.youtube_id)
    }
}

/// Anything else must not end up in an address.
pub fn is_youtube_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct SubtitleTrack {
    pub url: String,
    pub language: String,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum SourceKind {
    /// An http(s) address the player can open.
    Direct,
    /// A page that belongs in the browser.
    External,
    Torrent,
    Usenet,
    YouTube,
    /// Anything else, such as a debrid reference that a client has to resolve first.
    #[default]
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct StreamSource {
    pub kind: SourceKind,
    pub addon_name: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub url: Option<String>,
    pub torrent: Option<TorrentLink>,
    pub file_name: Option<String>,
    /// The add-on gives sources of the same release the same group, from one episode to the next.
    pub group: Option<String>,
    pub size_bytes: Option<i64>,
    /// The debrid service that has this torrent ready.
    pub ready_at: Option<String>,
    /// The media server that has this file. Its address only works once the token has been added.
    pub server_id: Option<String>,
    pub request_headers: BTreeMap<String, String>,
    pub subtitles: Vec<SubtitleTrack>,
}

impl StreamSource {
    pub fn direct(addon: &str, url: &str) -> Self {
        Self { kind: SourceKind::Direct, addon_name: addon.into(), url: Some(url.into()), ..Self::default() }
    }

    /// Headers other than the two that LibVLC can send.
    pub fn needs_unsupported_headers(&self) -> bool {
        self.request_headers.keys().any(|k| !k.eq_ignore_ascii_case("User-Agent") && !k.eq_ignore_ascii_case("Referer"))
    }
}
