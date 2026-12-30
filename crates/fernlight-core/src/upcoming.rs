//! Episodes that are still to come. They are looked up at TMDB or Trakt if they are connected, or else at TVmaze, which needs
//! no account.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::Utc;
use serde_json::Value;

use crate::extras::Tmdb;
use crate::models::*;
use crate::trakt::TraktClient;
use crate::util::*;

/// What is to come, and who says so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upcoming {
    pub episodes: Vec<Episode>,
    pub source: &'static str,
    pub page: Option<String>,
}

pub struct UpcomingEpisodes {
    http: Http,
    tmdb: Arc<Tmdb>,
    trakt: Arc<TraktClient>,
}

/// Services count some series in another way than add-ons do. A number far beyond the last one says so.
const MOST_GAP: i32 = 30;

impl UpcomingEpisodes {
    pub fn new(http: Http, tmdb: Arc<Tmdb>, trakt: Arc<TraktClient>) -> Self {
        Self { http, tmdb, trakt }
    }

    /// None if there is nothing to add.
    pub async fn get(&self, item: &MediaItem, known: &[Episode]) -> Option<Upcoming> {
        if !item.is_series() {
            return None;
        }
        let useful = |found: Result<Vec<Episode>>, source, page| {
            // If one of them fails, another one may know.
            let episodes = missing(item, known, found.ok()?, Utc::now());
            (!episodes.is_empty()).then_some(Upcoming { episodes, source, page })
        };
        if let Some(found) = useful(self.tmdb.episodes(item, last(known).0).await, "TMDB", None) {
            return Some(found);
        }
        if let Some(found) = useful(self.trakt.episodes(item).await, "Trakt", None) {
            return Some(found);
        }
        let (episodes, page) = self.ask_tvmaze(item).await.ok()??;
        useful(Ok(episodes), "TVmaze", Some(page))
    }

    async fn ask_tvmaze(&self, item: &MediaItem) -> Result<Option<(Vec<Episode>, String)>> {
        let ask = async |path: String| read(&self.http, "TVmaze", self.http.get(&format!("https://api.tvmaze.com/{path}"))).await;
        let Some(id) = item.id.split(':').next().filter(|i| i.starts_with("tt")) else { return Ok(None) };
        let show = ask(format!("lookup/shows?imdb={}", escape(id))).await?;
        // Without a date for the next one there is nothing to come.
        let Some(number) = show.text("id").filter(|_| show.at("_links").at("nextepisode").is_object()) else { return Ok(None) };
        let episodes = ask(format!("shows/{}/episodes", escape(&number))).await?;
        let page = show.text("url").and_then(|u| web(&u)).filter(|u| u.scheme() == "https").map_or_else(|| "https://www.tvmaze.com".into(), String::from);
        Ok(Some((read_tvmaze(&episodes), page)))
    }
}

/// The episodes of the add-on with those that are still to come, in order. A date takes the place of a missing one.
pub fn merge(known: &[Episode], coming: &[Episode]) -> Vec<Episode> {
    let mut all: Vec<_> = known.iter().map(|e| match coming.iter().find(|c| e.released.is_none() && place(c) == place(e)) {
        Some(dated) => Episode { released: dated.released, ..e.clone() },
        None => e.clone(),
    }).collect();
    all.extend(coming.iter().filter(|c| !known.iter().any(|e| place(e) == place(c))).cloned());
    all.sort_by_key(|e| (e.season.unwrap_or(1), e.number.unwrap_or(i32::MAX)));
    all
}

fn missing(item: &MediaItem, known: &[Episode], found: Vec<Episode>, now: Time) -> Vec<Episode> {
    let listed: HashSet<_> = known.iter().filter(|e| e.released.is_some() || e.number.is_none()).map(place).collect();
    let undated: HashSet<_> = known.iter().filter(|e| e.released.is_none()).map(place).collect();
    let mut last = last(known);
    let later = found.into_iter().filter(|e| e.season > Some(0) && e.number > Some(0) && e.released.is_some_and(|at| at > now));
    let mut later = distinct_by(later, place);
    later.sort_by_key(place);
    later.into_iter().filter_map(|episode| {
        let (season, number) = place(&episode);
        if listed.contains(&(season, number)) {
            return None;
        }
        if !undated.contains(&(season, number)) {
            let before = if season == last.0 { last.1 } else { 0 };
            if (season, number) <= last || season > last.0 + 1 || number > before + MOST_GAP {
                return None;
            }
            last = (season, number);
        }
        Some(Episode { id: format!("{}:{season}:{number}", item.id), ..episode })
    }).collect()
}

fn place(episode: &Episode) -> (i32, i32) {
    (episode.season.unwrap_or(1), episode.number.unwrap_or(0))
}

/// Nothing at all counts as the end of a season 0, so that a series can begin.
fn last(known: &[Episode]) -> (i32, i32) {
    known.iter().map(place).filter(|p| p.0 > 0).max().unwrap_or_default()
}

fn read_tvmaze(body: &Value) -> Vec<Episode> {
    const FIELDS: EpisodeFields = EpisodeFields { season: "season", number: "number", title: "name", date: "airstamp", about: "" };
    body.as_array().into_iter().flatten().filter_map(|e| read_episode(e, &FIELDS, e.at("image").text("medium"))).collect()
}

/// What a service calls the parts of an episode.
pub struct EpisodeFields {
    pub season: &'static str,
    pub number: &'static str,
    pub title: &'static str,
    pub date: &'static str,
    pub about: &'static str,
}

/// None without a number or a date.
pub fn read_episode(e: &Value, fields: &EpisodeFields, thumbnail: Option<String>) -> Option<Episode> {
    let (season, number) = (e.number(fields.season)? as i32, e.number(fields.number)? as i32);
    Some(Episode {
        title: e.text(fields.title).unwrap_or_else(|| format!("Episode {number}")), season: Some(season), number: Some(number),
        released: Some(date(&e.text(fields.date)?)?), thumbnail, overview: e.text(fields.about), ..Episode::default()
    })
}

#[cfg(test)]
mod tests {
    include!("tests/upcoming.rs");
}
