use super::*;
use crate::storage::LibraryStore;
use crate::testing::Folder;
use crate::util::{Locked, date};
use chrono::TimeDelta;
use std::sync::{Arc, Mutex};

fn at(days: i64) -> Time {
    date("2026-12-26T12:00:00Z").unwrap() + TimeDelta::days(days)
}

fn show() -> MediaItem {
    MediaItem::new("tt1", "series", "tt1")
}

fn seen(number: i32, days: i64) -> ProgressEntry {
    ProgressEntry { item: show(), video_id: "x".into(), season: Some(1), number: Some(number), completed: true, updated_at: at(days), ..ProgressEntry::default() }
}

#[test]
fn lists_are_kept_and_follow_what_is_watched() {
    let (folder, edits) = (Folder::new(), Arc::new(Mutex::new(0)));
    let library = LibraryStore::new(&folder);
    let count = edits.clone();
    library.edited.listen(move |_| *count.hold() += 1);
    library.set_status(&show(), WatchStatus::OnHold, at(0));
    library.set_status(&show(), WatchStatus::OnHold, at(1));
    assert_eq!(*edits.hold(), 1);
    assert_eq!(LibraryStore::new(&folder).find(&show()).unwrap().list(), WatchStatus::OnHold);

    // The account knows the title but not the list.
    library.replace(vec![LibraryEntry { item: show(), saved_at: at(0), ..LibraryEntry::default() }]);
    let entry = library.find(&show()).unwrap();
    assert_eq!(entry.list(), WatchStatus::OnHold);
    assert_eq!(list_after(&entry, &[seen(1, -1)], false), None);
    assert_eq!(list_after(&entry, &[seen(1, 1)], false), Some((WatchStatus::Watching, at(1))));
    assert_eq!(list_after(&entry, &[seen(1, 1)], true).unwrap().0, WatchStatus::Completed);
    assert_eq!(WatchStatus::from_wire("HOLD"), Some(WatchStatus::OnHold));
    assert_eq!(WatchStatus::from_wire("rewatching"), None);

    let episode = |season, number, days| Episode { season: Some(season), number: Some(number), released: Some(at(days)), ..Episode::default() };
    let episodes = [episode(1, 1, -10), episode(1, 2, -10), episode(1, 3, 5), episode(0, 1, -10)];
    assert!(all_watched(&episodes, &[seen(1, 0), seen(2, 0)], at(0)));
    assert!(!all_watched(&episodes, &[seen(1, 0)], at(0)));
}

#[test]
fn the_library_can_be_searched_and_sorted() {
    let entry = |name: &str, year: &str, rating: &str, day| LibraryEntry {
        item: MediaItem { release_info: Some(year.into()), rating: Some(rating.into()), ..MediaItem::new(name, "movie", name) }, saved_at: at(day), ..LibraryEntry::default()
    };
    let all = vec![entry("Big Fish", "2003", "8.0", 0), entry("Alien", "1979", "8.5", 1), entry("Big Night", "1996-1997", "7.3", 2)];
    let names = |text: &str, order| LibraryView { text: text.into(), order, ..LibraryView::default() }.of(all.clone()).into_iter().map(|e| e.item.name).collect::<Vec<_>>();
    assert_eq!(names("", LibraryOrder::Added), ["Big Night", "Alien", "Big Fish"]);
    assert_eq!(names("BIG", LibraryOrder::Name), ["Big Fish", "Big Night"]);
    assert_eq!(names("", LibraryOrder::Oldest), ["Alien", "Big Night", "Big Fish"]);
    assert_eq!(names("", LibraryOrder::Rating), ["Alien", "Big Fish", "Big Night"]);
}
