//! Telling sources apart, sorting them, and choosing one without asking.

use std::path::Path;
use std::sync::{Mutex, OnceLock};

use chrono::TimeDelta;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_repr::{Deserialize_repr, Serialize_repr};

use crate::models::*;
use crate::progress::PlaybackTarget;
use crate::storage::JsonFile;
use crate::util::*;

// Tags

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum SourceOrder {
    #[default]
    AddonOrder,
    Quality,
    Largest,
    Smallest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TagGroup {
    Quality,
    Picture,
    Kind,
    Addon,
}

/// A property of a source to filter by.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SourceTag {
    pub group: TagGroup,
    pub name: String,
}

impl SourceTag {
    /// The order they are listed in. Add-ons follow in the order their sources arrive.
    const ORDER: [&str; 10] = ["4K", "1440p", "1080p", "720p", "SD", "Dolby Vision", "HDR", "Direct", "Torrent", "Browser"];

    pub fn new(group: TagGroup, name: &str) -> Self {
        Self { group, name: name.into() }
    }

    /// Add-ons describe their sources in free text, so quality is read from the name, the file name and the description.
    pub fn of(source: &StreamSource) -> Vec<Self> {
        static PICTURE: OnceLock<[Regex; 2]> = OnceLock::new();
        let [dolby, hdr] = PICTURE.get_or_init(|| {
            [r"(?i)(?:^|[^a-z0-9])(?:dv|dovi|dolby[ ._-]?vision)(?:$|[^a-z0-9])", r"(?i)(?:^|[^a-z0-9])hdr(?:10)?\+?(?:$|[^a-z0-9])"].map(|r| Regex::new(r).unwrap())
        });
        let texts: Vec<_> = [&source.name, &source.file_name, &source.description].into_iter().flatten().collect();
        let mut tags = vec![];
        tags.extend(texts.iter().find_map(|t| quality_of(t)).map(|q| Self::new(TagGroup::Quality, q)));
        tags.extend(texts.iter().any(|t| dolby.is_match(t)).then(|| Self::new(TagGroup::Picture, "Dolby Vision")));
        tags.extend(texts.iter().any(|t| hdr.is_match(t)).then(|| Self::new(TagGroup::Picture, "HDR")));
        let kind = match source.kind {
            SourceKind::Direct => Some("Direct"),
            SourceKind::Torrent => Some("Torrent"),
            SourceKind::External => Some("Browser"),
            _ => None,
        };
        tags.extend(kind.map(|k| Self::new(TagGroup::Kind, k)));
        tags.extend(source.ready_at.as_deref().map(|s| Self::new(TagGroup::Kind, s)));
        tags.push(Self::new(TagGroup::Addon, &source.addon_name));
        tags
    }

    /// How it is stored in the settings.
    pub fn key(&self) -> String {
        format!("{:?}:{}", self.group, self.name)
    }

    /// What to put on a source at a glance: its quality and picture.
    pub fn is_badge(&self) -> bool {
        matches!(self.group, TagGroup::Quality | TagGroup::Picture)
    }

    /// The higher the better. Zero if the add-on does not say.
    pub fn rank(tags: &[Self]) -> i32 {
        match tags.iter().find(|t| t.group == TagGroup::Quality).map(|t| t.name.as_str()) {
            Some("4K") => 5,
            Some("1440p") => 4,
            Some("1080p") => 3,
            Some("720p") => 2,
            Some("SD") => 1,
            _ => 0,
        }
    }

    /// The tags worth offering, with how many have them: those that some of the sources have and others do not.
    pub fn useful(sources: &[Vec<Self>]) -> Vec<(Self, usize)> {
        let mut counts: Vec<(Self, usize)> = vec![];
        for tag in sources.iter().flatten() {
            match counts.iter_mut().find(|(t, _)| t == tag) {
                Some((_, count)) => *count += 1,
                None => counts.push((tag.clone(), 1)),
            }
        }
        counts.retain(|(_, count)| *count < sources.len());
        counts.sort_by_key(|(t, _)| (t.group, Self::ORDER.iter().position(|o| *o == t.name).map_or(-1, |i| i as i32)));
        counts
    }

    /// Any of the chosen tags within a group will do, but every group with a choice has to fit.
    pub fn fits(tags: &[Self], chosen: &[Self]) -> bool {
        chosen.iter().all(|c| chosen.iter().any(|other| other.group == c.group && tags.contains(other)))
    }
}

impl SourceOrder {
    pub const ALL: [(Self, &'static str); 4] =
        [(Self::AddonOrder, "As the add-ons send them"), (Self::Quality, "Best quality"), (Self::Largest, "Largest"), (Self::Smallest, "Smallest")];

    /// Whether the first source goes before the second, by rank and size. Equals keep the order in which they came.
    pub fn goes_before(self, one: (i32, i64), other: (i32, i64)) -> bool {
        let known = |size: i64| if size > 0 { size } else { i64::MAX };
        match self {
            Self::AddonOrder => false,
            Self::Quality => one > other,
            Self::Largest => one.1 > other.1,
            Self::Smallest => known(one.1) < known(other.1),
        }
    }
}

fn quality_of(text: &str) -> Option<&'static str> {
    static QUALITY: OnceLock<Regex> = OnceLock::new();
    let found = QUALITY.get_or_init(|| {
        Regex::new(r"(?i)(?:^|[^a-z0-9])(?:(2160[pi]?|4k|uhd)|(1440p|2k)|(1080[pi]|fhd)|(720p)|(?:576|480|360|240)[pi]|sd)(?:$|[^a-z0-9])").unwrap()
    }).captures(text)?;
    Some(["4K", "1440p", "1080p", "720p"].into_iter().enumerate().find(|(i, _)| found.get(i + 1).is_some()).map_or("SD", |(_, name)| name))
}

// Choosing

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum SourceMode {
    #[default]
    Ask,
    First,
    Match,
}

/// What a source has to be like to be played without asking.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SourceWish {
    pub mode: SourceMode,
    /// For Match: wishes in order of preference, separated by commas. All words of a wish have to appear, those with a
    /// minus must not. For example "2160p hevc, 1080p -cam".
    pub words: String,
    pub allow_torrents: bool,
    /// The source of the episode before, which the next one should resemble.
    pub like: Option<StreamSource>,
}

impl SourceWish {
    const AS_WISHED: usize = 2;
    const ANYTHING: usize = 100;

    /// The rank that nothing can beat.
    pub fn best(&self) -> usize {
        if self.like.is_none() { Self::AS_WISHED } else { 0 }
    }

    /// Lower is better. None means it must not be played without asking.
    pub fn rank(&self, source: &StreamSource) -> Option<usize> {
        if source.kind != SourceKind::Direct && !((self.allow_torrents || source.ready_at.is_some()) && source.torrent.is_some()) {
            return None;
        }
        if let Some(like) = &self.like {
            if like.group.is_some() && like.group == source.group {
                return Some(0);
            }
            if like.addon_name == source.addon_name && like.kind == source.kind && quality(like) == quality(source) {
                return Some(1);
            }
        }
        if self.mode == SourceMode::First {
            return Some(Self::AS_WISHED);
        }
        if self.mode == SourceMode::Match {
            let mut text = SourceTag::of(source).into_iter().map(|t| t.name).collect::<Vec<_>>().join(" ");
            for part in [&source.name, &source.description, &source.file_name].into_iter().flatten() {
                text.push(' ');
                text.push_str(part);
            }
            let text = text.to_lowercase();
            let fits = |wish: &str| wish.split_whitespace().all(|word| match word.strip_prefix('-').filter(|w| !w.is_empty()) {
                Some(unwanted) => !text.contains(&unwanted.to_lowercase()),
                None => text.contains(&word.to_lowercase()),
            });
            if let Some(index) = self.words.split(',').map(str::trim).filter(|w| !w.is_empty()).position(fits) {
                return Some(Self::AS_WISHED + index);
            }
        }
        // The next episode should go on in any case, but a title the user has just picked should not start with the wrong thing.
        self.like.as_ref().map(|_| Self::ANYTHING)
    }
}

fn quality(source: &StreamSource) -> Option<String> {
    SourceTag::of(source).into_iter().find(|t| t.group == TagGroup::Quality).map(|t| t.name)
}

/// Decides as answers come in. Add-ons keep their order, however fast they are.
pub struct SourcePicker {
    wish: SourceWish,
    lists: Vec<Option<Vec<StreamSource>>>,
}

impl SourcePicker {
    pub fn new(wish: SourceWish, lists: usize) -> Self {
        Self { wish, lists: vec![None; lists] }
    }

    /// Returns a source once no later answer could change the choice. An add-on that failed gives an empty list.
    pub fn add(&mut self, list: usize, sources: Vec<StreamSource>) -> Option<StreamSource> {
        self.lists[list] = Some(sources);
        if self.lists.iter().all(Option::is_some) {
            return self.choose();
        }
        let best = Some(self.wish.best());
        self.lists.iter().map_while(|l| l.as_ref()).flatten().find(|s| self.wish.rank(s) == best).cloned()
    }

    /// The best of what is there.
    pub fn choose(&self) -> Option<StreamSource> {
        self.lists.iter().flatten().flatten().filter_map(|s| self.wish.rank(s).map(|r| (r, s))).min_by_key(|(r, _)| *r).map(|(_, s)| s.clone())
    }
}

// Remembering

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct RememberedSource {
    key: String,
    source: StreamSource,
    saved_at: Time,
}

/// The source each title was last played with. Links expire, so the caller says how old one may be.
pub struct SourceMemory {
    file: JsonFile<Vec<RememberedSource>>,
    all: Mutex<Vec<RememberedSource>>,
}

impl SourceMemory {
    const LIMIT: usize = 100;

    pub fn new(folder: &Path) -> Self {
        let file = JsonFile::new(folder.join("sources.json"));
        Self { all: Mutex::new(file.load()), file }
    }

    pub fn find(&self, target: &PlaybackTarget, max_age: TimeDelta, now: Time) -> Option<StreamSource> {
        let key = target.key();
        self.all.hold().iter().find(|s| s.key == key && now - s.saved_at <= max_age).map(|s| s.source.clone())
    }

    pub fn remember(&self, target: &PlaybackTarget, source: &StreamSource, now: Time) {
        let (mut all, key) = (self.all.hold(), target.key());
        all.retain(|s| s.key != key);
        all.insert(0, RememberedSource { key, source: source.clone(), saved_at: now });
        all.truncate(Self::LIMIT);
        self.file.save_or_log(&all);
    }

    pub fn forget(&self, target: &PlaybackTarget) {
        let (mut all, key, ) = (self.all.hold(), target.key());
        let before = all.len();
        all.retain(|s| s.key != key);
        if all.len() < before {
            self.file.save_or_log(&all);
        }
    }
}

#[cfg(test)]
mod tests {
    include!("tests/sources.rs");
}
