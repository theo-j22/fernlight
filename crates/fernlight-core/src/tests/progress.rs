use super::*;
use crate::testing::Folder;
use crate::util::date;
use crate::youtube::{YouTubeVideo, wide_picture};
use chrono::TimeDelta;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const HOUR: i64 = 3_600_000;

fn at(minutes: i64) -> Time {
    date("2026-01-01T00:00:00Z").unwrap() + TimeDelta::minutes(minutes)
}

fn film() -> PlaybackTarget {
    PlaybackTarget::movie(MediaItem::new("f", "movie", "Film"), "f")
}

fn show() -> MediaItem {
    MediaItem::new("s", "series", "Show")
}

fn episode(season: i32, number: i32) -> Episode {
    Episode { id: format!("s:{season}:{number}"), title: format!("T{number}"), season: Some(season), number: Some(number), ..Episode::default() }
}

fn part(season: i32, number: i32) -> PlaybackTarget {
    PlaybackTarget::episode(show(), episode(season, number))
}

fn done(number: i32, minutes: i64) -> ProgressEntry {
    ProgressEntry { item: show(), video_id: "x".into(), season: Some(1), number: Some(number), completed: true, updated_at: at(minutes), ..ProgressEntry::default() }
}

#[test]
fn progress_thresholds() {
    for (position, duration, ended, stored, complete) in [
        (500, HOUR, false, false, false), (5_000, HOUR, false, true, false), (HOUR * 9 / 10, HOUR, false, true, true),
        (10_000, 60_000, false, false, false), (60_000, 60_000, true, false, false), (0, 0, true, true, true),
    ] {
        assert_eq!(rules::should_store(position, duration, ended), stored, "{position} of {duration}");
        assert_eq!(rules::is_complete(position, duration, ended), complete, "{position} of {duration}");
    }
}

#[test]
fn progress_survives_a_restart_and_resumes() {
    let folder = Folder::new();
    ProgressStore::new(&folder).record(&film(), 600_000, HOUR, false, at(0));
    let reopened = ProgressStore::new(&folder);
    assert_eq!(reopened.resume_position(&film()), 600_000);
    assert_eq!(reopened.continue_watching(false).len(), 1);
    reopened.record(&film(), HOUR, HOUR, true, at(60));
    assert_eq!(reopened.resume_position(&film()), 0);
    assert!(reopened.continue_watching(false).is_empty());
}

#[test]
fn a_series_appears_once_in_continue_watching() {
    let folder = Folder::new();
    let store = ProgressStore::new(&folder);
    store.record(&part(1, 1), 600_000, HOUR, false, at(0));
    store.record(&part(1, 2), 700_000, HOUR, false, at(5));
    store.record(&film(), 700_000, HOUR, false, at(1));
    assert_eq!(store.continue_watching(false).iter().map(|e| e.video_id.as_str()).collect::<Vec<_>>(), ["s:1:2", "f"]);
}

#[test]
fn play_picks_the_right_episode() {
    let folder = Folder::new();
    let later = Episode { released: Some(at(7 * 24 * 60)), ..episode(2, 2) };
    let episodes = [episode(0, 1), episode(1, 1), episode(1, 2), episode(2, 1), later];
    let store = ProgressStore::new(&folder);
    let next = || rules::next_episode(&episodes, &store.of(&show()), at(0)).unwrap().id;
    assert_eq!(next(), "s:1:1");
    store.record(&part(1, 2), 600_000, HOUR, false, at(0));
    assert_eq!(next(), "s:1:2");
    store.set_watched(&part(1, 2), true, at(1));
    assert_eq!(next(), "s:2:1");
    store.set_watched(&part(2, 1), true, at(2));
    assert_eq!(next(), "s:2:1"); // The following episode is not out yet.
    assert_eq!(rules::episode_after(&episodes, "s:2:1", at(0)), None);
    assert_eq!(rules::episode_after(&episodes, "s:1:1", at(0)).unwrap().id, "s:1:2");
}

#[test]
fn play_finds_the_right_episode_when_the_addon_does_not_list_the_last_one() {
    let episodes = [episode(1, 1), episode(1, 2), episode(1, 5)];
    let entry = |number, completed| ProgressEntry { video_id: "s:1:3".into(), completed, ..done(number, 0) };
    let next = |entry| rules::next_episode(&episodes, &[entry], at(0)).unwrap().id;
    assert_eq!(next(entry(3, false)), "s:1:3");
    assert_eq!(next(entry(3, true)), "s:1:5");
    assert_eq!(next(entry(9, true)), "s:1:5");
}

#[test]
fn a_finished_episode_is_followed_by_the_next_one() {
    let episodes = [episode(1, 1), episode(1, 2)];
    let seen = ProgressEntry { item: MediaItem::new("film", "movie", ""), video_id: "film".into(), completed: true, ..ProgressEntry::default() };
    let finished = rules::finished_series(&[done(1, 0), seen]);
    assert_eq!(finished, [done(1, 0)]);
    let next = rules::up_next(&finished[0], &episodes, &finished, at(0)).unwrap();
    assert_eq!((next.video_id.as_str(), next.number, next.updated_at, next.completed), ("s:1:2", Some(2), at(0), false));
    assert_eq!(rules::up_next(&done(2, 0), &episodes, &[], at(0)), None);
    assert_eq!(rules::up_next(&finished[0], &episodes, &[done(1, 0), done(2, -1440)], at(0)), None);
}

#[test]
fn several_episodes_are_marked_at_once() {
    let folder = Folder::new();
    let progress = ProgressStore::new(&folder);
    let later = Episode { released: Some(at(5000)), ..episode(1, 4) };
    let episodes = [episode(1, 1), episode(1, 2), episode(1, 3), later, episode(0, 1)];
    let changes = Arc::new(AtomicUsize::new(0));
    let count = changes.clone();
    progress.changed.listen(move |()| _ = count.fetch_add(1, Ordering::SeqCst));
    let some: Vec<_> = rules::up_to(&episodes, &episodes[2], at(0)).into_iter().map(|e| PlaybackTarget::episode(show(), e)).collect();
    assert_eq!(some.len(), 3);
    progress.set_all_watched(&some, true, at(0));
    assert_eq!(changes.load(Ordering::SeqCst), 1);
    assert_eq!(progress.all().iter().filter(|p| p.completed).count(), 3);
    assert_eq!(progress.all().iter().max_by_key(|p| p.updated_at).unwrap().number, Some(3));
    progress.set_all_watched(&[part(1, 1)], false, at(0));
    assert_eq!(ProgressStore::new(&folder).all().len(), 2);
}

#[test]
fn youtube_stays_apart_from_films() {
    let folder = Folder::new();
    let store = ProgressStore::new(&folder);
    let video = YouTubeVideo { id: "ttcdefghijk".into(), title: "Clip".into(), picture: Some("https://p.test/x.jpg".into()), channel: "Channel".into(), ..YouTubeVideo::default() };
    store.record(&video.target(), 60_000, 600_000, false, at(0));
    assert!(store.continue_watching(false).is_empty());
    assert_eq!(store.continue_watching(true).len(), 1);
    let history = ProgressStore::new(&folder).youtube_history();
    // Earlier versions stored a small picture.
    let back = YouTubeVideo { picture: Some(wide_picture(&video.id)), duration: Some(Duration::from_secs(600)), ..video.clone() };
    assert_eq!(history.iter().map(YouTubeVideo::from_progress).collect::<Vec<_>>(), [back]);
    assert_eq!(store.resume_position(&video.target()), 60_000);
}
