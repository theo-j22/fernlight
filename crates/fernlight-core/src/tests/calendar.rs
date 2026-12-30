use super::*;
use chrono::FixedOffset;
use std::sync::atomic::{AtomicUsize, Ordering};

fn now() -> Time {
    date("2026-12-22T12:00:00Z").unwrap()
}

fn series(id: &str) -> MediaItem {
    MediaItem::new(id, "series", id)
}

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

#[test]
fn follows_recent_and_saved_series_once() {
    let watched = |id: &str, days| ProgressEntry { item: series(id), video_id: id.into(), updated_at: now() - TimeDelta::days(days), ..ProgressEntry::default() };
    let saved = |item| LibraryEntry { item, saved_at: now(), ..LibraryEntry::default() };
    let library = [saved(series("saved")), saved(series("both")), saved(MediaItem::new("film", "movie", ""))];
    let all = followed(&library, &[watched("both", 3), watched("both", 2), watched("old", 100)], now());
    assert_eq!(all.iter().map(|f| f.id.as_str()).collect::<Vec<_>>(), ["both", "saved"]);
}

#[tokio::test]
async fn calendar_is_in_order_and_counts_failures() {
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let calendar = EpisodeCalendar::new(|item| Box::pin(async move {
        ASKED.fetch_add(1, Ordering::SeqCst);
        if item.id == "bad" {
            return Err(Error::new("no"));
        }
        let out = |days| Episode { id: format!("{}{days}", item.id), released: Some(Utc::now() + TimeDelta::days(days)), ..Episode::default() };
        let episodes = vec![out(200), out(3), out(-2), out(-100), Episode { id: "undated".into(), ..Episode::default() }];
        Ok(Some(MediaDetails { item, episodes, ..MediaDetails::default() }))
    }));
    let (episodes, failed) = calendar.get(vec![series("a"), series("bad")]).await;
    assert_eq!(failed, 1);
    assert_eq!(episodes.iter().map(|e| e.episode.id.as_str()).collect::<Vec<_>>(), ["a-2", "a3"]);
    calendar.get(vec![series("a")]).await;
    assert_eq!(ASKED.load(Ordering::SeqCst), 2);
}

#[test]
fn a_day_without_a_time_stays_that_day() {
    let west = FixedOffset::west_opt(8 * 3600).unwrap();
    let on = |at| Airing { series: series("a"), episode: Episode::default(), at: date(at).unwrap() }.day(&west);
    assert_eq!(on("2026-12-24T00:00:00Z"), day("2026-12-24"));
    assert_eq!(on("2026-12-24T01:00:00Z"), day("2026-12-23"));
}

#[test]
fn a_month_shows_whole_weeks() {
    let days = month_page(day("2026-12-26"), Weekday::Mon);
    assert_eq!((days[0], days[34], days.len()), (day("2026-11-30"), day("2027-01-03"), 35));
    assert_eq!(month_page(day("2027-02-01"), Weekday::Mon).len(), 28);
    assert_eq!(month_page(day("2026-12-01"), Weekday::Sun)[0], day("2026-11-29"));
}

#[test]
fn only_new_episodes_are_announced() {
    let on = |number, hours| Airing {
        series: series("tt1"), episode: Episode { season: Some(1), number: Some(number), ..Episode::default() }, at: now() + TimeDelta::hours(hours),
    };
    let all = [on(1, -100), on(2, -5), on(3, -1), on(4, 2)];
    let told = |at, progress: &[ProgressEntry]| news(&all, at, progress, now()).iter().map(|a| a.episode.number.unwrap()).collect::<Vec<_>>();
    assert_eq!(told(Time::default(), &[]), [2, 3]);
    let recently = now() - TimeDelta::hours(2);
    assert_eq!(told(recently, &[]), [3]);
    let seen = ProgressEntry { item: series("tt1"), video_id: "x".into(), season: Some(1), number: Some(3), completed: true, ..ProgressEntry::default() };
    assert!(told(recently, &[seen]).is_empty());
    assert!(on(1, 0).is_premiere());
    assert!(!on(2, 0).is_premiere());
}
