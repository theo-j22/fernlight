//! The rows and slides on Home.

use std::path::Path;

use rand::seq::SliceRandom;
use serde::{Deserialize, Serialize};

use crate::addons::CatalogRef;
use crate::models::*;
use crate::storage::JsonFile;
use crate::util::distinct_by;

/// What the user has changed about a row on Home. An empty name keeps the add-on's own.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct HomeRow {
    pub key: String,
    pub name: String,
    pub hidden: bool,
}

/// All rows in the user's order. New ones come last, in the order of the add-ons.
pub fn arrange(catalogs: Vec<CatalogRef>, rows: &[HomeRow]) -> Vec<(CatalogRef, HomeRow)> {
    let mut all: Vec<_> = catalogs.into_iter().map(|catalog| {
        let key = catalog.key();
        match rows.iter().position(|r| r.key == key) {
            Some(index) => (index, catalog, rows[index].clone()),
            None => (usize::MAX, catalog, HomeRow { key, ..HomeRow::default() }),
        }
    }).collect();
    all.sort_by_key(|(index, ..)| *index);
    all.into_iter().map(|(_, catalog, row)| (catalog, row)).collect()
}

/// The slides for the next start, which can then appear before any add-on has answered.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct RememberedSlides {
    /// Whose they are, and which rows of Home they came from.
    pub owner: String,
    pub rows: String,
    pub slides: Vec<MediaDetails>,
}

impl RememberedSlides {
    pub fn file(folder: &Path) -> JsonFile<Self> {
        JsonFile::new(folder.join("slides.json"))
    }

    /// Leaves out what the slideshow does not need.
    pub fn of(owner: &str, rows: &str, slides: &[MediaDetails]) -> Self {
        let slides = slides.iter().map(|s| MediaDetails {
            item: s.item.clone(), runtime: s.runtime.clone(), logo: s.logo.clone(), genres: s.genres.clone(), ..MediaDetails::default()
        }).collect();
        Self { owner: owner.into(), rows: rows.into(), slides }
    }
}

/// Chooses what the slideshow on Home shows.
pub mod slides {
    use super::*;

    pub const COUNT: usize = 8;
    /// Some titles turn out to have no large picture.
    const SPARE: usize = 4;

    /// Takes turns between the rows, so that a long one does not crowd out the others.
    pub fn pick(mut rows: Vec<Vec<MediaItem>>, random: &mut impl rand::Rng) -> Vec<MediaItem> {
        rows.iter_mut().for_each(|r| r.shuffle(random));
        rows.shuffle(random);
        let longest = rows.iter().map(Vec::len).max().unwrap_or(0);
        let mixed = (0..longest).flat_map(|turn| rows.iter().filter_map(move |r| r.get(turn))).cloned();
        let mut chosen = distinct_by(mixed, MediaItem::key);
        chosen.truncate(COUNT + SPARE);
        chosen
    }

    /// Adds what the catalogue already said. None if there is no large picture.
    pub fn complete(item: &MediaItem, details: Option<MediaDetails>) -> Option<MediaDetails> {
        let details = details.unwrap_or_else(|| MediaDetails { item: item.clone(), ..MediaDetails::default() });
        let found = details.item.clone();
        let item = MediaItem {
            // The card's own id leads back to it, and its shape fits the poster.
            id: item.id.clone(), kind: item.kind.clone(), shape: item.shape, poster: item.poster.clone().or(found.poster), name: found.name,
            background: found.background.or_else(|| item.background.clone()), description: found.description.or_else(|| item.description.clone()),
            release_info: found.release_info.or_else(|| item.release_info.clone()), rating: found.rating.or_else(|| item.rating.clone()),
        };
        item.background.is_some().then_some(MediaDetails { item, ..details })
    }
}

#[cfg(test)]
mod tests {
    include!("tests/home.rs");
}
