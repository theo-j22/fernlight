//! Folders of catalogues that the user has put together in Nuvio.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::models::ArtworkShape;
use crate::util::*;

/// Where the titles of a folder come from: a catalogue of an add-on, or a list or search at TMDB.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct FolderSource {
    /// addon, tmdb or trakt.
    pub provider: String,
    pub title: Option<String>,
    pub addon_id: Option<String>,
    #[serde(rename = "Type")]
    pub kind: Option<String>,
    pub catalog_id: Option<String>,
    pub genre: Option<String>,
    /// LIST, COLLECTION, COMPANY, NETWORK, DISCOVER, PERSON or DIRECTOR.
    pub tmdb_kind: Option<String>,
    pub tmdb_id: Option<String>,
    pub is_series: bool,
    pub trakt_list_id: Option<String>,
    pub sort_by: Option<String>,
    pub sort_how: Option<String>,
    /// Conditions for a search, by the names that TMDB uses.
    pub filters: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct CollectionFolder {
    pub id: String,
    pub title: String,
    pub cover: Option<String>,
    pub emoji: Option<String>,
    pub shape: ArtworkShape,
    pub hide_title: bool,
    pub sources: Vec<FolderSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct MediaCollection {
    pub id: String,
    pub title: String,
    pub pin_to_top: bool,
    pub folders: Vec<CollectionFolder>,
}

impl MediaCollection {
    /// Reads what the account has. Leaves out what it cannot understand.
    pub fn read(answer: &Value) -> Vec<Self> {
        rows(answer).first().map_or(&[][..], |row| row.list("collections_json")).iter().filter_map(|c| {
            Some(Self {
                id: c.text("id")?, title: c.text("title").unwrap_or_else(|| "Collection".into()), pin_to_top: c.is("pinToTop"),
                folders: c.list("folders").iter().filter_map(folder).collect(),
            })
        }).filter(|c| !c.folders.is_empty()).collect()
    }
}

fn folder(folder: &Value) -> Option<CollectionFolder> {
    // Older versions of Nuvio knew add-on catalogues only and kept them under another name.
    let sources = if folder.list("sources").is_empty() { folder.list("catalogSources") } else { folder.list("sources") };
    Some(CollectionFolder {
        id: folder.text("id")?, title: folder.text("title").unwrap_or_default(), cover: folder.text("coverImageUrl"), emoji: folder.text("coverEmoji"),
        hide_title: folder.is("hideTitle"), sources: sources.iter().map(source).collect(),
        shape: match folder.text("tileShape").map(|s| s.to_lowercase()).as_deref() {
            Some("landscape" | "wide") => ArtworkShape::Landscape,
            Some("square") => ArtworkShape::Square,
            _ => ArtworkShape::Poster,
        },
    })
}

fn source(source: &Value) -> FolderSource {
    let kind = source.text("tmdbSourceType").map(|k| k.to_uppercase());
    let is_series = kind.as_deref() == Some("NETWORK") || matches!(source.text("mediaType").map(|m| m.to_lowercase()).as_deref(), Some("tv" | "series"));
    FolderSource {
        provider: source.text("provider").map_or_else(|| "addon".into(), |p| p.to_lowercase()),
        title: source.text("title"),
        addon_id: source.text("addonId"),
        kind: source.text("type"),
        catalog_id: source.text("catalogId"),
        genre: source.text("genre").map(|g| g.trim().to_owned()).filter(|g| !g.is_empty() && !g.eq_ignore_ascii_case("none")),
        tmdb_kind: kind,
        tmdb_id: source.text("tmdbId"),
        is_series,
        trakt_list_id: source.text("traktListId"),
        sort_by: source.text("sortBy"),
        sort_how: source.text("sortHow").map(|h| h.to_lowercase()),
        filters: conditions(source.at("filters"), is_series),
    }
}

fn conditions(filters: &Value, series: bool) -> BTreeMap<String, String> {
    let released = if series { "first_air_date" } else { "primary_release_date" };
    let (from, to) = (format!("{released}.gte"), format!("{released}.lte"));
    let names = [
        ("withGenres", "with_genres"), ("withoutGenres", "without_genres"), ("releaseDateGte", &from), ("releaseDateLte", &to),
        ("voteAverageGte", "vote_average.gte"), ("voteAverageLte", "vote_average.lte"), ("voteCountGte", "vote_count.gte"),
        ("withOriginalLanguage", "with_original_language"), ("withOriginCountry", "with_origin_country"), ("withKeywords", "with_keywords"),
        ("withoutKeywords", "without_keywords"), ("withCompanies", "with_companies"), ("withoutCompanies", "without_companies"), ("withNetworks", "with_networks"),
        ("year", if series { "first_air_date_year" } else { "year" }), ("withWatchProviders", "with_watch_providers"),
        ("withoutWatchProviders", "without_watch_providers"),
    ];
    let mut found: BTreeMap<_, _> = names.into_iter().filter_map(|(name, query)| Some((query.to_owned(), filters.text(name)?))).collect();
    if found.contains_key("with_watch_providers") || found.contains_key("without_watch_providers") {
        found.insert("watch_region".into(), filters.text("watchRegion").unwrap_or_else(|| "US".into()));
    }
    found
}

#[cfg(test)]
mod tests {
    include!("tests/collections.rs");
}
