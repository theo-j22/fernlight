use super::*;
use chrono::Utc;
use crate::account::AccountSession;
use crate::testing::Folder;

fn film() -> MediaItem {
    MediaItem::new("f", "movie", "Film")
}

#[test]
fn subtitle_style_becomes_player_options() {
    let vlc = SubtitleStyle { color: 0xFFD700, background_percent: 50, outline_percent: 0, bold: true, font: "Georgia".into(), ..SubtitleStyle::default() }.vlc_options();
    for option in ["--freetype-color=16766720", "--freetype-background-opacity=127", "--freetype-outline-opacity=0", "--freetype-bold", "--freetype-font=Georgia"] {
        assert!(vlc.iter().any(|o| o == option), "{option} in {vlc:?}");
    }
    let mpv = |style: SubtitleStyle, name: &str| style.mpv_options().into_iter().find(|o| o.0 == name).unwrap().1;
    let plain = || SubtitleStyle { size_percent: 125, color: 0xFFFF00, raise: 20, ..SubtitleStyle::default() };
    for (name, value) in [("sub-scale", "1.25"), ("sub-color", "#FFFFFF00"), ("sub-margin-y", "54"), ("sub-border-style", "outline-and-shadow")] {
        assert_eq!(mpv(plain(), name), value, "{name}");
    }
    let boxed = || SubtitleStyle { background_percent: 100, ..SubtitleStyle::default() };
    assert_eq!((mpv(boxed(), "sub-back-color").as_str(), mpv(boxed(), "sub-border-style").as_str()), ("#FF000000", "background-box"));
}

#[test]
fn what_an_older_file_does_not_mention_keeps_its_default() {
    let read: Settings = serde_json::from_str(r#"{ "Theme": "Dark", "Subtitles": { "Bold": true } }"#).unwrap();
    assert_eq!(read, Settings { theme: "Dark".into(), subtitles: SubtitleStyle { bold: true, ..SubtitleStyle::default() }, ..Settings::default() });
    let session: AccountSession = serde_json::from_str(r#"
        { "Server": { "Url": "https://a.example", "Key": "k", "LinkUrl": "", "OffersCode": true }, "AccessToken": "", "RefreshToken": "", "ExpiresAt": "2026-01-01T00:00:00Z", "UserId": "u" }"#).unwrap();
    assert_eq!((session.profile, session.profile_name.as_str(), session.addon_profile, session.server.offers_code), (1, "", 1, true));
}

#[test]
fn recent_searches_are_listed_once_and_can_be_turned_off() {
    let folder = Folder::new();
    let settings = SettingsStore::new(&folder);
    (0..12).map(|i| format!("q{i}")).chain(["Q5".into()]).for_each(|q| settings.add_search(&q));
    assert_eq!(SettingsStore::new(&folder).get().searches, ["Q5", "q11", "q10", "q9", "q8", "q7", "q6", "q4", "q3", "q2"]);
    settings.update(|s| s.remember_searches = false);
    settings.add_search("new");
    assert_eq!(settings.get().searches[0], "Q5");
}

#[test]
fn library_toggles_and_persists() {
    let (folder, now) = (Folder::new(), Utc::now());
    assert!(LibraryStore::new(&folder).toggle(&film(), now));
    let reopened = LibraryStore::new(&folder);
    assert!(reopened.contains(&film()));
    assert!(!reopened.toggle(&film(), now));
    assert!(LibraryStore::new(&folder).entries().is_empty());
}

#[test]
fn a_damaged_file_is_kept_aside() {
    let folder = Folder::new();
    let path = folder.join("library.json");
    std::fs::write(&path, "[{ broken").unwrap();
    assert!(LibraryStore::new(&folder).entries().is_empty());
    assert_eq!(std::fs::read_to_string(folder.join("library.json.unreadable")).unwrap(), "[{ broken");
}
