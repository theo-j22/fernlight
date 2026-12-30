//! What other services add to a title: skip times, ratings, and details from TMDB.

use std::sync::Arc;

use futures::future::join_all;
use serde_json::Value;

use crate::addons::CatalogResult;
use crate::collections::FolderSource;
use crate::connections::GetConnections;
use crate::fail;
use crate::models::*;
use crate::progress::PlaybackTarget;
use crate::upcoming::{EpisodeFields, read_episode};
use crate::util::*;

/// A part of a video that can be skipped. Without an end it lasts until the video does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkipPart {
    pub label: &'static str,
    pub from: i64,
    pub to: Option<i64>,
}

impl SkipPart {
    /// What can be skipped now, and until when.
    pub fn at(parts: &[Self], position_ms: i64, duration_ms: i64) -> Option<(&'static str, i64)> {
        parts.iter().map(|p| (p, p.to.unwrap_or(duration_ms))).find(|(p, to)| position_ms >= p.from && position_ms < *to).map(|(p, to)| (p.label, to))
    }
}

/// Times of intros, recaps and credits that people have contributed to introdb.app. It learns which episode is asked for.
/// Empty if nobody has contributed any, or the service is away.
pub async fn skip_times(http: &Http, target: &PlaybackTarget) -> Vec<SkipPart> {
    let id = [&target.item.id, &target.video_id].into_iter().filter_map(|i| i.split(':').next()).find(|i| i.starts_with("tt"));
    let which = match &target.episode {
        None => "is_movie=true".into(),
        Some(Episode { season: Some(s), number: Some(n), .. }) => format!("season={s}&episode={n}"),
        Some(_) => return vec![],
    };
    let Some(id) = id else { return vec![] };
    match ask(http, "IntroDB", http.get(&format!("https://api.introdb.app/segments?imdb_id={}&{which}", escape(id)))).await {
        Ok((200, body)) => read_skip_times(&body),
        _ => vec![],
    }
}

fn read_skip_times(body: &Value) -> Vec<SkipPart> {
    [("recap", "Skip recap"), ("intro", "Skip intro"), ("outro", "Skip credits")].into_iter().filter_map(|(name, label)| {
        let part = body.at(name);
        let time = |name: &str| part.number(&format!("{name}_ms")).or_else(|| part.number(&format!("{name}_sec")).map(|s| s * 1000.0)).map(|t| t as i64);
        let (from, to) = (time("start"), time("end"));
        // Only credits run until the end.
        let useful = (from.is_some() || to.is_some()) && to.is_none_or(|to| to > from.unwrap_or(0)) && (to.is_some() || name == "outro");
        useful.then_some(SkipPart { label, from: from.unwrap_or(0), to })
    }).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Score {
    pub site: &'static str,
    pub value: String,
}

/// The sites that can be shown: MDBList's name, their own name, and how they write a rating.
const SITES: [(&str, &str, fn(f64) -> String); 8] = [
    ("imdb", "IMDb", |v| format!("{v:.1}")), ("tomatoes", "Rotten Tomatoes", |v| format!("{v:.0}%")), ("popcorn", "Audience", |v| format!("{v:.0}%")),
    ("metacritic", "Metacritic", |v| format!("{v:.0}")), ("letterboxd", "Letterboxd", |v| format!("{v:.1}/5")), ("trakt", "Trakt", |v| format!("{v:.0}%")),
    ("tmdb", "TMDB", |v| format!("{v:.0}%")), ("myanimelist", "MyAnimeList", |v| format!("{v:.1}")),
];

/// By MDBList's name for them.
pub fn rating_sites() -> impl Iterator<Item = (&'static str, &'static str)> {
    SITES.iter().map(|(source, site, _)| (*source, *site))
}

/// Ratings from several sites, with the user's MDBList key.
pub async fn ratings(http: &Http, connections: &GetConnections, order: &[String], item: &MediaItem) -> Vec<Score> {
    let connections = connections();
    let Some(key) = connections.key("mdblist").filter(|_| item.id.starts_with("tt") && (item.is_movie() || item.is_series())) else { return vec![] };
    let id = item.id.split(':').next().unwrap_or_default();
    let url = format!("https://api.mdblist.com/imdb/{}/{}/?apikey={}", if item.is_movie() { "movie" } else { "show" }, escape(id), escape(key));
    read(http, "MDBList", http.get(&url)).await.map(|body| read_ratings(&body, order)).unwrap_or_default()
}

fn read_ratings(body: &Value, order: &[String]) -> Vec<Score> {
    let sites: Vec<_> = if order.is_empty() { SITES.iter().collect() } else { order.iter().filter_map(|o| SITES.iter().find(|s| s.0 == o)).collect() };
    let value = |source: &str| body.list("ratings").iter().filter(|r| r.text("source").as_deref() == Some(source)).find_map(|r| r.number("value").filter(|&v| v > 0.0));
    sites.into_iter().filter_map(|(source, site, show)| Some(Score { site, value: show(value(source)?) })).collect()
}

// TMDB

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub role: Option<String>,
    pub picture: Option<String>,
    /// Their number at TMDB.
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Biography {
    pub name: String,
    pub picture: Option<String>,
    pub text: Option<String>,
    pub born: Option<chrono::NaiveDate>,
    pub died: Option<chrono::NaiveDate>,
    pub birthplace: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MoreDetails {
    pub age_rating: Option<String>,
    pub tagline: Option<String>,
    pub cast: Vec<Person>,
    pub similar: Vec<MediaItem>,
    pub trailers: Vec<Trailer>,
}

/// Cast pictures, age rating and similar titles from TMDB, with the user's key.
pub struct Tmdb {
    http: Http,
    connections: GetConnections,
}

const API: &str = "https://api.themoviedb.org/3";
const PICTURES: &str = "https://image.tmdb.org/t/p";
const SIMILAR: usize = 16;
const FOLDER_PAGE: usize = 20;

fn kind_of(item: &MediaItem) -> &'static str {
    if item.is_movie() { "movie" } else { "tv" }
}

impl Tmdb {
    pub fn new(http: Http, connections: GetConnections) -> Arc<Self> {
        Arc::new(Self { http, connections })
    }

    fn key(&self) -> Option<String> {
        (self.connections)().key("tmdb").map(str::to_owned)
    }

    pub async fn details(&self, item: &MediaItem) -> Option<MoreDetails> {
        if self.key().is_none() || !(item.is_movie() || item.is_series()) {
            return None;
        }
        let kind = kind_of(item);
        let id = self.find_id(item).await?;
        let extra = if kind == "movie" { "credits,recommendations,release_dates,videos" } else { "aggregate_credits,recommendations,content_ratings,videos" };
        let body = self.read(&format!("/{kind}/{id}?append_to_response={extra}")).await.ok()?;
        let similar = join_all(body.at("recommendations").list("results").iter().take(SIMILAR).map(|r| self.item(r, kind))).await;
        Some(MoreDetails {
            age_rating: age(&body, &region()), tagline: body.text("tagline"), cast: cast(&body), similar: similar.into_iter().flatten().collect(), trailers: trailers(&body),
        })
    }

    /// One page of a list, a film series, someone's work or a search. The first page is 0.
    pub async fn folder(&self, source: &FolderSource, page: usize) -> Result<CatalogResult> {
        let mut kind = if source.is_series { "tv" } else { "movie" };
        let wanted = source.tmdb_kind.as_deref().unwrap_or("DISCOVER");
        let id = escape(source.tmdb_id.as_deref().unwrap_or_default());
        if id.is_empty() && wanted != "DISCOVER" {
            fail!("This list is not complete. Check it in Nuvio.");
        }
        let mut pages = 1.0;
        let mut results: Vec<Value> = match wanted {
            "LIST" => {
                let list = self.read(&format!("/list/{id}?page={}", page + 1)).await?;
                pages = list.number("total_pages").unwrap_or(1.0);
                list.list("items").to_vec()
            }
            "COLLECTION" => {
                kind = "movie";
                self.read(&format!("/collection/{id}")).await?.list("parts").to_vec()
            }
            "PERSON" | "DIRECTOR" => {
                let work = self.read(&format!("/person/{id}/combined_credits")).await?;
                let mut all = if wanted == "PERSON" { work.list("cast").to_vec() } else { work.list("crew").to_vec() };
                all.retain(|c| c.text("media_type").as_deref() == Some(kind) && (wanted == "PERSON" || c.text("job").as_deref() == Some("Director")));
                all
            }
            _ => {
                let mut query = source.filters.clone();
                query.insert("page".into(), (page + 1).to_string());
                query.insert("sort_by".into(), search_order(source).into());
                match wanted {
                    "COMPANY" => drop(query.insert("with_companies".into(), source.tmdb_id.clone().unwrap_or_default())),
                    "NETWORK" => drop(query.insert("with_networks".into(), source.tmdb_id.clone().unwrap_or_default())),
                    _ => {}
                }
                let query: Vec<_> = query.iter().map(|(name, value)| format!("{name}={}", escape(value))).collect();
                let search = self.read(&format!("/discover/{kind}?{}", query.join("&"))).await?;
                pages = search.number("total_pages").unwrap_or(1.0);
                search.list("results").to_vec()
            }
        };
        let by_number = |r: &Value, name: &str| -r.number(name).unwrap_or(0.0);
        match source.sort_by.as_deref() {
            Some(by @ ("vote_average.desc" | "vote_count.desc")) => {
                let name = by.trim_end_matches(".desc");
                results.sort_by(|a, b| by_number(a, name).total_cmp(&by_number(b, name)));
            }
            Some("primary_release_date.desc" | "first_air_date.desc") => {
                results.sort_by_key(|r| std::cmp::Reverse(r.text("release_date").or_else(|| r.text("first_air_date"))));
            }
            _ => {}
        }
        // Long filmographies come in one piece, and every title needs a request of its own.
        let mut sorted = distinct_by(results, |r| r.text("id"));
        let mut more = ((page + 1) as f64) < pages;
        if matches!(wanted, "COLLECTION" | "PERSON" | "DIRECTOR") {
            more = sorted.len() > (page + 1) * FOLDER_PAGE;
            sorted = sorted.into_iter().skip(page * FOLDER_PAGE).take(FOLDER_PAGE).collect();
        }
        let items = join_all(sorted.iter().map(|r| self.item(r, match r.text("media_type").as_deref() { Some("tv") => "tv", Some("movie") => "movie", _ => kind }))).await;
        Ok(CatalogResult { items: items.into_iter().flatten().collect(), next: more.then_some(page + 1) })
    }

    /// A title's number at TMDB, or none if it is not known or TMDB is not connected.
    pub async fn find_id(&self, item: &MediaItem) -> Option<String> {
        self.id(&item.id, kind_of(item)).await.ok().flatten()
    }

    async fn id(&self, id: &str, kind: &str) -> Result<Option<String>> {
        let mut parts = id.split(':');
        match parts.next() {
            Some("tmdb") => Ok(parts.next().filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).map(str::to_owned)),
            Some(imdb) if imdb.starts_with("tt") => {
                let found = self.read(&format!("/find/{}?external_source=imdb_id", escape(imdb))).await?;
                Ok(found.list(&format!("{kind}_results")).first().and_then(|r| r.text("id")))
            }
            _ => Ok(None),
        }
    }

    /// Add-ons know titles by their IMDb id, which TMDB gives separately.
    async fn item(&self, result: &Value, kind: &str) -> Option<MediaItem> {
        let (id, name, poster) = (result.text("id")?, result.text("title").or_else(|| result.text("name"))?, result.text("poster_path")?);
        let imdb = self.read(&format!("/{kind}/{id}/external_ids")).await.ok()?.text("imdb_id")?;
        let released = result.text("release_date").or_else(|| result.text("first_air_date"));
        Some(MediaItem {
            id: imdb, kind: if kind == "movie" { "movie" } else { "series" }.into(), name, poster: Some(format!("{PICTURES}/w342{poster}")),
            background: result.text("backdrop_path").map(|wide| format!("{PICTURES}/w1280{wide}")), description: result.text("overview"),
            release_info: released.and_then(|r| r.split('-').next().map(str::to_owned)), ..MediaItem::default()
        })
    }

    /// The episodes of a season and the one after it, as far as they have a date.
    pub async fn episodes(&self, item: &MediaItem, season: i32) -> Result<Vec<Episode>> {
        const FIELDS: EpisodeFields = EpisodeFields { season: "season_number", number: "episode_number", title: "name", date: "air_date", about: "overview" };
        if self.key().is_none() {
            return Ok(vec![]);
        }
        let Some(id) = self.id(&item.id, "tv").await? else { return Ok(vec![]) };
        let show = self.read(&format!("/tv/{id}")).await?;
        let seasons = show.list("seasons").iter().filter_map(|s| s.number("season_number")).map(|n| n as i32).filter(|&n| n > 0 && (n == season || n == season + 1));
        let mut all = vec![];
        for answer in join_all(seasons.map(async |n| self.read(&format!("/tv/{id}/season/{n}")).await)).await {
            all.extend(answer?.list("episodes").iter().filter_map(|e| read_episode(e, &FIELDS, e.text("still_path").map(|p| format!("{PICTURES}/w300{p}")))));
        }
        Ok(all)
    }

    /// Who someone in the cast is.
    pub async fn person(&self, id: &str) -> Result<Biography> {
        let body = self.read(&format!("/person/{}", escape(id))).await?;
        let day = |name: &str| body.text(name)?.parse().ok();
        Ok(Biography {
            name: body.text("name").unwrap_or_default(), picture: body.text("profile_path").map(|p| format!("{PICTURES}/h632{p}")), text: body.text("biography"),
            born: day("birthday"), died: day("deathday"), birthplace: body.text("place_of_birth"),
        })
    }

    async fn read(&self, path: &str) -> Result<Value> {
        let Some(key) = self.key() else { fail!("TMDB is not connected.") };
        let url = format!("{API}{path}{}api_key={}", if path.contains('?') { '&' } else { '?' }, escape(&key));
        read(&self.http, "TMDB", self.http.get(&url)).await
    }
}

fn search_order(source: &FolderSource) -> &str {
    match source.sort_by.as_deref() {
        Some(by @ ("vote_average.desc" | "vote_count.desc")) => by,
        Some("primary_release_date.desc" | "first_air_date.desc") => if source.is_series { "first_air_date.desc" } else { "primary_release_date.desc" },
        _ => "popularity.desc",
    }
}

/// Official trailers first, then teasers.
fn trailers(body: &Value) -> Vec<Trailer> {
    let mut all: Vec<_> = body.at("videos").list("results").iter().filter_map(|v| {
        let (kind, id) = (v.text("type")?, v.text("key").filter(|k| is_youtube_id(k))?);
        let fits = v.text("site").as_deref() == Some("YouTube") && matches!(kind.as_str(), "Trailer" | "Teaser");
        fits.then(|| ((kind != "Trailer", !v.is("official")), Trailer { name: v.text("name").unwrap_or_else(|| "Trailer".into()), youtube_id: id }))
    }).collect();
    all.sort_by_key(|(order, _)| *order);
    all.into_iter().take(6).map(|(_, trailer)| trailer).collect()
}

fn cast(body: &Value) -> Vec<Person> {
    body.at("credits").list("cast").iter().chain(body.at("aggregate_credits").list("cast")).filter_map(|p| Some(Person {
        name: p.text("name")?, role: p.text("character").or_else(|| p.list("roles").first()?.text("character")),
        picture: p.text("profile_path").map(|path| format!("{PICTURES}/w185{path}")), id: p.text("id"),
    })).take(20).collect()
}

/// In the user's own country, or else in the United States, which has one for almost everything.
fn age(body: &Value, region: &str) -> Option<String> {
    let countries = || body.at("release_dates").list("results").iter().chain(body.at("content_ratings").list("results"));
    let find = |country: &str| {
        let entry = countries().find(|c| c.text("iso_3166_1").as_deref() == Some(country))?;
        entry.text("rating").or_else(|| entry.list("release_dates").iter().find_map(|d| d.text("certification")))
    };
    find(region).or_else(|| find("US"))
}

#[cfg(test)]
mod tests {
    include!("tests/extras.rs");
}
