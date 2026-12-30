//! When the series that the user follows have episodes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{Datelike, Days, Months, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc, Weekday};
use futures::StreamExt;
use futures::future::BoxFuture;

use crate::models::*;
use crate::progress::ProgressEntry;
use crate::storage::LibraryEntry;
use crate::util::*;

/// An episode with the day it comes out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Airing {
    pub series: MediaItem,
    pub episode: Episode,
    pub at: Time,
}

impl Airing {
    /// Add-ons that only know the day say midnight UTC, which must not turn into the day before or a time of day.
    pub fn has_time(&self) -> bool {
        self.at.time() != NaiveTime::MIN
    }

    /// The first episode of a series or a season.
    pub fn is_premiere(&self) -> bool {
        self.episode.number == Some(1) && self.episode.season != Some(0)
    }

    pub fn day(&self, zone: &impl TimeZone) -> NaiveDate {
        if self.has_time() { self.at.with_timezone(zone).date_naive() } else { self.at.date_naive() }
    }
}

pub const DAYS_BACK: u64 = 7;
pub const DAYS_AHEAD: u64 = 90;
pub const MONTHS_BACK: u32 = 2;
const MOST_SERIES: usize = 100;
const AT_ONCE: usize = 6;

/// Series in the library, and those watched lately.
pub fn followed(library: &[LibraryEntry], progress: &[ProgressEntry], now: Time) -> Vec<MediaItem> {
    let mut watched: Vec<_> = progress.iter().filter(|p| p.updated_at > now - TimeDelta::days(90)).collect();
    watched.sort_by_key(|p| std::cmp::Reverse(p.updated_at));
    let mut saved: Vec<_> = library.iter().collect();
    saved.sort_by_key(|l| std::cmp::Reverse(l.saved_at));
    let all = watched.into_iter().map(|p| &p.item).chain(saved.into_iter().map(|l| &l.item)).filter(|i| i.is_series()).cloned();
    let mut all = distinct_by(all, |i| i.id.clone());
    all.truncate(MOST_SERIES);
    all
}

/// The days a page for this month shows: whole weeks, beginning with the first day of the week that Windows is set to.
pub fn month_page(month: NaiveDate, first_day: Weekday) -> Vec<NaiveDate> {
    let first = month.with_day(1).unwrap_or(month);
    let start = first.week(first_day).first_day();
    let days = ((first + Months::new(1)) - start).num_days() as u64;
    (0..days.div_ceil(7) * 7).map(|n| start + Days::new(n)).collect()
}

/// Episodes to announce: out since the last time, but not older than two days, and not watched.
pub fn news(episodes: &[Airing], told_at: Time, progress: &[ProgressEntry], now: Time) -> Vec<Airing> {
    let since = told_at.max(now - TimeDelta::days(2));
    let watched = |a: &Airing| progress.iter().any(|p| p.completed && p.item.id == a.series.id && p.is_for(&a.episode));
    episodes.iter().filter(|a| a.at > since && a.at <= now && !watched(a)).cloned().collect()
}

type GetDetails = Box<dyn Fn(MediaItem) -> BoxFuture<'static, Result<Option<MediaDetails>>> + Send + Sync>;

pub struct EpisodeCalendar {
    details: GetDetails,
    known: Mutex<HashMap<String, (Time, Option<Arc<MediaDetails>>)>>,
}

impl EpisodeCalendar {
    pub fn new(details: impl Fn(MediaItem) -> BoxFuture<'static, Result<Option<MediaDetails>>> + Send + Sync + 'static) -> Self {
        Self { details: Box::new(details), known: Mutex::default() }
    }

    /// The episodes from some months ago on, in order, and how many series could not be looked up.
    pub async fn get(&self, series: Vec<MediaItem>) -> (Vec<Airing>, usize) {
        let now = Utc::now();
        let found: Vec<_> = futures::stream::iter(series.into_iter().map(|item| self.look_up(item, now))).buffer_unordered(AT_ONCE).collect().await;
        let failed = found.iter().filter(|f| f.is_none()).count();
        let mut episodes: Vec<_> = found.into_iter().flatten().flatten().flat_map(|d| airings(&d, now)).collect();
        episodes.sort_by_key(|a| (a.at, a.series.name.to_lowercase(), a.episode.number));
        (episodes, failed)
    }

    async fn look_up(&self, item: MediaItem, now: Time) -> Option<Option<Arc<MediaDetails>>> {
        if let Some((at, details)) = self.known.hold().get(&item.id) && now - *at < TimeDelta::hours(6) {
            return Some(details.clone());
        }
        let id = item.id.clone();
        let answer = tokio::time::timeout(Duration::from_secs(20), (self.details)(item)).await.ok()?.ok()?.map(Arc::new);
        self.known.hold().insert(id, (now, answer.clone()));
        Some(answer)
    }
}

fn airings(details: &MediaDetails, now: Time) -> Vec<Airing> {
    let (from, to) = (now - Months::new(MONTHS_BACK + 1), now + Days::new(DAYS_AHEAD));
    details.episodes.iter().filter_map(|e| Some(Airing { series: details.item.clone(), episode: e.clone(), at: e.released.filter(|&at| at > from && at < to)? })).collect()
}

#[cfg(test)]
mod tests {
    include!("tests/calendar.rs");
}
