//! What was watched, and how far.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use chrono::TimeDelta;
use serde::{Deserialize, Serialize};

use crate::models::*;
use crate::storage::JsonFile;
use crate::util::*;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct ProgressEntry {
    pub item: MediaItem,
    pub video_id: String,
    pub season: Option<i32>,
    pub number: Option<i32>,
    pub episode_title: Option<String>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub completed: bool,
    pub updated_at: Time,
    /// The account server's own name for this row, which has to be reused when changing it.
    pub server_key: Option<String>,
}

impl ProgressEntry {
    pub fn key(&self) -> String {
        Self::make_key(&self.item, &self.video_id, self.season, self.number)
    }

    /// Add-ons spell episode ids differently, so season and number identify an episode when both are known.
    pub fn make_key(item: &MediaItem, video_id: &str, season: Option<i32>, number: Option<i32>) -> String {
        match (season, number) {
            (Some(s), Some(n)) => format!("{}_s{s}e{n}", item.id),
            _ if item.is_movie() || video_id == item.id => item.id.clone(),
            _ => format!("{}|{video_id}", item.id),
        }
    }

    pub fn is_for(&self, episode: &Episode) -> bool {
        if self.season.is_some() && self.number.is_some() {
            self.season == episode.season && self.number == episode.number
        } else {
            self.video_id == episode.id
        }
    }

    pub fn fraction(&self) -> f64 {
        if self.completed {
            1.0
        } else if self.duration_ms <= 0 {
            0.0
        } else {
            (self.position_ms as f64 / self.duration_ms as f64).clamp(0.0, 1.0)
        }
    }

    pub fn target(&self) -> PlaybackTarget {
        let episode = (self.season.is_some() || self.number.is_some() || (!self.item.is_movie() && self.video_id != self.item.id)).then(|| Episode {
            id: self.video_id.clone(), title: self.episode_title.clone().unwrap_or_default(), season: self.season, number: self.number, ..Episode::default()
        });
        PlaybackTarget { item: self.item.clone(), video_id: self.video_id.clone(), episode }
    }
}

/// What is being played, so that progress can be filed under the right title and episode.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlaybackTarget {
    pub item: MediaItem,
    pub video_id: String,
    pub episode: Option<Episode>,
}

impl PlaybackTarget {
    pub fn movie(item: MediaItem, video_id: &str) -> Self {
        Self { item, video_id: video_id.into(), episode: None }
    }

    pub fn episode(item: MediaItem, episode: Episode) -> Self {
        Self { item, video_id: episode.id.clone(), episode: Some(episode) }
    }

    pub fn season(&self) -> Option<i32> {
        self.episode.as_ref()?.season
    }

    pub fn number(&self) -> Option<i32> {
        self.episode.as_ref()?.number
    }

    pub fn key(&self) -> String {
        ProgressEntry::make_key(&self.item, &self.video_id, self.season(), self.number())
    }

    pub fn subtitle(&self) -> String {
        self.episode.as_ref().map(|e| format!("{}  {}", e.label(), e.title).trim().to_owned()).unwrap_or_default()
    }

    fn entry(&self, now: Time) -> ProgressEntry {
        ProgressEntry {
            item: self.item.clone(), video_id: self.video_id.clone(), season: self.season(), number: self.number(),
            episode_title: self.episode.as_ref().map(|e| e.title.clone()), updated_at: now, ..ProgressEntry::default()
        }
    }
}

/// Thresholds match the existing app (see WatchingPolicies.kt there) so both agree on what is finished:
/// 90% watched counts as done, and clips of about two minutes or less are not treated as real content.
pub mod rules {
    use super::*;

    pub const CONTINUE_LIMIT: usize = 20;

    fn is_placeholder(duration_ms: i64) -> bool {
        duration_ms > 0 && duration_ms < 121_000
    }

    pub fn should_store(position_ms: i64, duration_ms: i64, ended: bool) -> bool {
        !is_placeholder(duration_ms) && (ended || position_ms >= 1_000)
    }

    pub fn is_complete(position_ms: i64, duration_ms: i64, ended: bool) -> bool {
        !is_placeholder(duration_ms) && (ended || (duration_ms > 0 && position_ms as f64 >= duration_ms as f64 * 0.9))
    }

    /// The latest entry of every title, newest first.
    fn latest<'a>(entries: impl IntoIterator<Item = &'a ProgressEntry>) -> Vec<&'a ProgressEntry> {
        let mut all: Vec<_> = entries.into_iter().filter(|e| !e.item.name.is_empty()).collect();
        all.sort_by_key(|e| std::cmp::Reverse(e.updated_at));
        distinct_by(all, |e| e.item.id.as_str())
    }

    /// Unfinished titles, newest first. A series appears once, and only if its latest episode is unfinished.
    pub fn continue_watching<'a>(entries: impl IntoIterator<Item = &'a ProgressEntry>) -> Vec<ProgressEntry> {
        latest(entries).into_iter().filter(|e| !e.completed).take(CONTINUE_LIMIT).cloned().collect()
    }

    /// The last watched episode of every series where that one is finished, newest first.
    pub fn finished_series<'a>(entries: impl IntoIterator<Item = &'a ProgressEntry>) -> Vec<ProgressEntry> {
        latest(entries).into_iter().filter(|e| e.completed && e.number.is_some() && e.season != Some(0)).cloned().collect()
    }

    /// The episode the Play button should start: the one in progress, else the first released episode after the
    /// last one finished, else the first episode. Specials are only chosen when there is nothing else.
    pub fn next_episode(episodes: &[Episode], progress: &[ProgressEntry], now: Time) -> Option<Episode> {
        let latest = progress.iter().rev().max_by_key(|p| p.updated_at);
        // Something in progress is always the answer, even when the add-on does not list it (yet, or any more).
        if let Some(latest) = latest.filter(|l| !l.completed) {
            return Some(episodes.iter().find(|e| latest.is_for(e)).cloned().unwrap_or_else(|| Episode {
                id: latest.video_id.clone(), title: latest.episode_title.clone().unwrap_or_default(), season: latest.season, number: latest.number, ..Episode::default()
            }));
        }
        let released: Vec<_> = episodes.iter().filter(|e| e.is_released(now)).collect();
        let mut regular: Vec<_> = released.iter().copied().filter(|e| !e.is_special()).collect();
        if regular.is_empty() {
            regular = released;
        }
        let first = *regular.first()?;
        let Some(latest) = latest else { return Some(first.clone()) };
        if let Some(index) = regular.iter().position(|e| latest.is_for(e)) {
            return Some(regular[(index + 1).min(regular.len() - 1)].clone());
        }
        // The finished episode is not listed, so its number says what comes after it.
        let Some(season) = latest.season.filter(|&s| s != 0) else { return Some(first.clone()) };
        let seen = (season, latest.number.unwrap_or(0));
        regular.iter().find(|e| (e.season.unwrap_or(0), e.number.unwrap_or(0)) > seen).or(regular.last()).map(|e| (*e).clone())
    }

    /// The episode after a finished one, unless it is not out yet or was watched before.
    pub fn up_next(finished: &ProgressEntry, episodes: &[Episode], progress: &[ProgressEntry], now: Time) -> Option<ProgressEntry> {
        let last = episodes.iter().find(|e| finished.is_for(e))?;
        let next = episode_after(episodes, &last.id, now)?;
        if progress.iter().any(|p| p.completed && p.is_for(next)) {
            return None;
        }
        Some(ProgressEntry {
            item: finished.item.clone(), video_id: next.id.clone(), season: next.season, number: next.number, episode_title: Some(next.title.clone()),
            updated_at: finished.updated_at, ..ProgressEntry::default()
        })
    }

    /// The episodes up to and including this one that are out. Specials only count among specials.
    pub fn up_to(episodes: &[Episode], last: &Episode, now: Time) -> Vec<Episode> {
        episodes.iter().take_while(|e| e.id != last.id).chain([last]).filter(|e| e.is_special() == last.is_special() && e.is_released(now)).cloned().collect()
    }

    pub fn episode_after<'a>(episodes: &'a [Episode], video_id: &str, now: Time) -> Option<&'a Episode> {
        let index = episodes.iter().position(|e| e.id == video_id)?;
        episodes.get(index + 1).filter(|next| next.is_released(now) && next.is_special() == episodes[index].is_special())
    }
}

struct Entries {
    file: JsonFile<Vec<ProgressEntry>>,
    /// In the order in which they came.
    all: Vec<ProgressEntry>,
    index: HashMap<String, usize>,
}

impl Entries {
    fn open(folder: &Path) -> Self {
        let file = JsonFile::new(folder.join("progress.json"));
        let mut entries = Self { all: vec![], index: HashMap::new(), file };
        entries.fill(entries.file.load());
        entries
    }

    fn fill(&mut self, entries: Vec<ProgressEntry>) {
        self.all.clear();
        self.index.clear();
        for entry in entries {
            match self.index.get(&entry.key()) {
                Some(&at) if self.all[at].updated_at >= entry.updated_at => {}
                _ => self.put(entry),
            }
        }
    }

    fn put(&mut self, entry: ProgressEntry) {
        let key = entry.key();
        match self.index.get(&key) {
            Some(&at) => self.all[at] = entry,
            None => {
                self.index.insert(key, self.all.len());
                self.all.push(entry);
            }
        }
    }

    fn find(&self, key: &str) -> Option<&ProgressEntry> {
        self.index.get(key).map(|&at| &self.all[at])
    }

    fn save(&self) {
        self.file.save_or_log(&self.all);
    }
}

pub struct ProgressStore {
    entries: Mutex<Entries>,
    pub changed: Event,
    /// An entry the user created or updated. Not raised for changes that came from an account.
    pub recorded: Event<ProgressEntry>,
    /// An entry the user removed.
    pub removed: Event<ProgressEntry>,
}

impl ProgressStore {
    pub fn new(folder: &Path) -> Self {
        Self { entries: Mutex::new(Entries::open(folder)), changed: Event::default(), recorded: Event::default(), removed: Event::default() }
    }

    /// Switches to the history in another folder.
    pub fn open(&self, folder: &Path) {
        *self.entries.hold() = Entries::open(folder);
        self.changed.raise(&());
    }

    pub fn all(&self) -> Vec<ProgressEntry> {
        self.entries.hold().all.clone()
    }

    pub fn find(&self, target: &PlaybackTarget) -> Option<ProgressEntry> {
        self.entries.hold().find(&target.key()).cloned()
    }

    pub fn of(&self, item: &MediaItem) -> Vec<ProgressEntry> {
        self.entries.hold().all.iter().filter(|e| e.item.id == item.id).cloned().collect()
    }

    /// Unfinished titles, together with the videos of YouTube if wanted.
    pub fn continue_watching(&self, youtube: bool) -> Vec<ProgressEntry> {
        rules::continue_watching(self.entries.hold().all.iter().filter(|e| !e.item.is_loose() || (youtube && e.item.is_youtube())))
    }

    /// Videos of YouTube that were begun or watched, newest first.
    pub fn youtube_history(&self) -> Vec<ProgressEntry> {
        let mut history: Vec<_> = self.entries.hold().all.iter().filter(|e| e.item.is_youtube()).cloned().collect();
        history.sort_by_key(|e| std::cmp::Reverse(e.updated_at));
        history
    }

    /// Where to resume, or zero to start from the beginning.
    pub fn resume_position(&self, target: &PlaybackTarget) -> i64 {
        self.find(target).filter(|e| !e.completed).map_or(0, |e| e.position_ms)
    }

    pub fn record(&self, target: &PlaybackTarget, position_ms: i64, duration_ms: i64, ended: bool, now: Time) {
        if rules::should_store(position_ms, duration_ms, ended) {
            self.put(vec![ProgressEntry { position_ms, duration_ms, completed: rules::is_complete(position_ms, duration_ms, ended), ..target.entry(now) }]);
        }
    }

    pub fn set_watched(&self, target: &PlaybackTarget, watched: bool, now: Time) {
        if watched {
            self.put(vec![ProgressEntry { completed: true, ..target.entry(now) }]);
        } else {
            let key = target.key();
            self.remove(|e| e.key() == key);
        }
    }

    /// Marks several episodes at once. The last one counts as watched last.
    pub fn set_all_watched(&self, targets: &[PlaybackTarget], watched: bool, now: Time) {
        if !watched {
            let keys: std::collections::HashSet<_> = targets.iter().map(PlaybackTarget::key).collect();
            return self.remove(|e| keys.contains(&e.key()));
        }
        let count = targets.len() as i64;
        let fresh = targets.iter().filter(|t| !self.find(t).is_some_and(|e| e.completed)).enumerate()
            .map(|(i, t)| ProgressEntry { completed: true, ..t.entry(now + TimeDelta::milliseconds(i as i64 - count + 1)) }).collect();
        self.put(fresh);
    }

    /// Takes a title out of Continue watching. What was watched to the end stays watched.
    pub fn forget(&self, item: &MediaItem) {
        self.remove(|e| e.item.id == item.id && !e.completed);
    }

    pub fn clear(&self) {
        self.remove(|_| true);
    }

    pub fn replace(&self, entries: Vec<ProgressEntry>) {
        {
            let mut known = self.entries.hold();
            known.fill(entries);
            known.save();
        }
        self.changed.raise(&());
    }

    /// Fills in the name and artwork of a title that arrived from an account as a bare id.
    pub fn describe(&self, item: &MediaItem) {
        let bare = MediaItem { description: None, ..item.clone() };
        self.replace(self.all().into_iter().map(|e| if e.item.id == item.id { ProgressEntry { item: bare.clone(), ..e } } else { e }).collect());
    }

    fn put(&self, mut entries: Vec<ProgressEntry>) {
        if entries.is_empty() {
            return;
        }
        {
            let mut known = self.entries.hold();
            for entry in &mut entries {
                entry.server_key = known.find(&entry.key()).and_then(|e| e.server_key.clone());
                known.put(entry.clone());
            }
            known.save();
        }
        entries.iter().for_each(|e| self.recorded.raise(e));
        self.changed.raise(&());
    }

    fn remove(&self, matches: impl Fn(&ProgressEntry) -> bool) {
        let removed: Vec<_> = {
            let mut known = self.entries.hold();
            let (removed, kept): (Vec<_>, Vec<_>) = known.all.drain(..).partition(|e| matches(e));
            known.fill(kept);
            if removed.is_empty() {
                return;
            }
            known.save();
            removed
        };
        removed.iter().for_each(|e| self.removed.raise(e));
        self.changed.raise(&());
    }
}

#[cfg(test)]
mod tests {
    include!("tests/progress.rs");
}
