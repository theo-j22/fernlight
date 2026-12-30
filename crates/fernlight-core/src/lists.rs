//! The lists of the library, and ways to look at them.

use chrono::TimeDelta;
use serde_repr::{Deserialize_repr, Serialize_repr};

use crate::models::*;
use crate::progress::ProgressEntry;
use crate::storage::LibraryEntry;
use crate::util::Time;

/// The lists a title in the library can be in. They match those of Nuvio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum WatchStatus {
    Watching,
    Planned,
    OnHold,
    Completed,
    Dropped,
}

impl WatchStatus {
    pub const ALL: [Self; 5] = [Self::Watching, Self::Planned, Self::OnHold, Self::Completed, Self::Dropped];
    /// What the account's server calls them.
    const WIRE: [&str; 5] = ["watching", "plantowatch", "hold", "completed", "dropped"];

    pub fn name(self) -> &'static str {
        ["Watching", "Plan to watch", "On hold", "Completed", "Dropped"][self as usize]
    }

    pub fn wire_name(self) -> &'static str {
        Self::WIRE[self as usize]
    }

    pub fn from_wire(name: &str) -> Option<Self> {
        Self::WIRE.iter().position(|w| w.eq_ignore_ascii_case(name)).map(|i| Self::ALL[i])
    }
}

/// The list a title belongs in after something was watched, or none if it stays where it is. What the user has chosen
/// holds until they watch more of it. All watched means every episode that is out.
pub fn list_after(entry: &LibraryEntry, progress: &[ProgressEntry], all_watched: bool) -> Option<(WatchStatus, Time)> {
    if !entry.item.is_movie() && !entry.item.is_series() {
        return None;
    }
    let done = progress.iter().filter(|p| p.completed).map(|p| p.updated_at).max();
    let begun = progress.iter().filter(|p| !p.completed && p.position_ms > 0).map(|p| p.updated_at).max();
    let last = done.max(begun)?;
    // A film that is not finished stays planned, as in Nuvio.
    if entry.item.is_movie() && begun > done {
        return None;
    }
    let status = if entry.item.is_movie() || all_watched { WatchStatus::Completed } else { WatchStatus::Watching };
    if status == entry.list() {
        return None;
    }
    match entry.status_at {
        Some(since) if last < since => None,
        Some(since) if last == since => {
            (entry.list() == WatchStatus::Watching && status == WatchStatus::Completed).then(|| (status, last + TimeDelta::milliseconds(1)))
        }
        _ => Some((status, last)),
    }
}

/// Whether every episode that is out has been watched. Specials do not count.
pub fn all_watched(episodes: &[Episode], progress: &[ProgressEntry], now: Time) -> bool {
    let mut regular = episodes.iter().filter(|e| !e.is_special() && e.is_released(now)).peekable();
    regular.peek().is_some() && regular.all(|e| progress.iter().any(|p| p.completed && p.is_for(e)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LibraryOrder {
    #[default]
    Added,
    Name,
    Newest,
    Oldest,
    Rating,
}

impl LibraryOrder {
    pub const ALL: [(Self, &'static str); 5] =
        [(Self::Added, "Recently added"), (Self::Name, "Name"), (Self::Newest, "Newest"), (Self::Oldest, "Oldest"), (Self::Rating, "Rating")];
}

/// What part of the library to show. None shows all kinds or all lists.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LibraryView {
    pub kind: Option<String>,
    pub status: Option<WatchStatus>,
    pub text: String,
    pub order: LibraryOrder,
}

impl LibraryView {
    pub fn of(&self, entries: Vec<LibraryEntry>) -> Vec<LibraryEntry> {
        let words: Vec<_> = self.text.split_whitespace().map(str::to_lowercase).collect();
        let mut shown: Vec<_> = entries.into_iter().filter(|e| {
            self.kind.as_ref().is_none_or(|k| *k == e.item.kind) && self.status.is_none_or(|s| s == e.list()) && {
                let name = e.item.name.to_lowercase();
                words.iter().all(|w| name.contains(w))
            }
        }).collect();
        match self.order {
            LibraryOrder::Added => shown.sort_by_key(|e| std::cmp::Reverse(e.saved_at)),
            LibraryOrder::Name => shown.sort_by_key(|e| e.item.name.to_lowercase()),
            LibraryOrder::Newest => shown.sort_by_key(|e| std::cmp::Reverse(year(&e.item).unwrap_or(0))),
            LibraryOrder::Oldest => shown.sort_by_key(|e| year(&e.item).unwrap_or(i32::MAX)),
            LibraryOrder::Rating => shown.sort_by(|a, b| rating(&b.item).total_cmp(&rating(&a.item))),
        }
        shown
    }
}

/// The first year of "2019-2023" and the like.
pub fn year(item: &MediaItem) -> Option<i32> {
    item.release_info.as_deref()?.get(..4)?.parse().ok()
}

fn rating(item: &MediaItem) -> f64 {
    item.rating.as_deref().and_then(|r| r.parse().ok()).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    include!("tests/lists.rs");
}
