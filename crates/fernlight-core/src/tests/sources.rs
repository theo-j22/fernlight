use super::*;
use crate::testing::Folder;
use crate::torrents::TorrentLink;
use chrono::Utc;

fn source(name: &str) -> StreamSource {
    StreamSource { name: Some(name.into()), ..StreamSource::direct("A", &format!("https://a.example/{name}")) }
}

fn of(addon: &str, name: &str) -> StreamSource {
    StreamSource { addon_name: addon.into(), ..source(name) }
}

fn torrent(name: &str) -> StreamSource {
    let link = TorrentLink { info_hash: "a".repeat(40), trackers: vec!["udp://t.example:1".into()], file_index: Some(2) };
    StreamSource { kind: SourceKind::Torrent, url: None, torrent: Some(link), ..source(name) }
}

fn wish(mode: SourceMode, words: &str) -> SourceWish {
    SourceWish { mode, words: words.into(), ..SourceWish::default() }
}

fn pick(wish: &SourceWish, sources: &[StreamSource]) -> Option<String> {
    SourcePicker::new(wish.clone(), 1).add(0, sources.to_vec())?.name
}

#[test]
fn wishes_are_tried_in_order_and_may_exclude_words() {
    let wishes = wish(SourceMode::Match, "4k hevc, 1080p -cam");
    assert_eq!(pick(&wishes, &[source("1080p"), source("4K x264"), source("2160p HEVC")]).as_deref(), Some("2160p HEVC"));
    assert_eq!(pick(&wishes, &[source("1080p CAM"), source("1080p"), source("4K x264")]).as_deref(), Some("1080p"));
    assert_eq!(pick(&wishes, &[source("720p")]), None);
    assert_eq!(pick(&wish(SourceMode::Match, ""), &[source("1080p")]), None);
}

#[test]
fn torrents_need_permission_and_the_next_episode_resembles_the_last() {
    let first = wish(SourceMode::First, "");
    assert_eq!(pick(&first, &[torrent("a"), source("b")]).as_deref(), Some("b"));
    assert_eq!(pick(&SourceWish { allow_torrents: true, ..first }, &[torrent("a"), source("b")]).as_deref(), Some("a"));

    let grouped = |name| StreamSource { group: Some("g".into()), ..source(name) };
    let next = SourceWish { like: Some(StreamSource { group: Some("g".into()), ..of("B", "x 1080p") }), ..SourceWish::default() };
    assert_eq!(pick(&next, &[of("B", "y 1080p"), grouped("grouped")]).as_deref(), Some("grouped"));
    assert_eq!(pick(&next, &[source("a 1080p"), of("B", "z 720p"), of("B", "y 1080p")]).as_deref(), Some("y 1080p"));
    assert_eq!(pick(&next, &[source("a"), source("b")]).as_deref(), Some("a"));
    assert_eq!(pick(&SourceWish::default(), &[source("a")]), None);
}

#[test]
fn waits_for_add_ons_that_come_earlier_in_the_list() {
    let mut picker = SourcePicker::new(wish(SourceMode::First, ""), 3);
    assert_eq!(picker.add(1, vec![source("second")]), None);
    assert_eq!(picker.choose().unwrap().name.as_deref(), Some("second"));
    assert_eq!(picker.add(0, vec![source("first")]).unwrap().name.as_deref(), Some("first"));
}

#[test]
fn remembers_a_whole_source_for_a_while() {
    let (folder, now, hour) = (Folder::new(), Utc::now(), TimeDelta::hours(1));
    let film = PlaybackTarget::movie(MediaItem::new("tt1", "movie", "Film"), "tt1");
    let whole = StreamSource { request_headers: [("Referer".to_owned(), "r".to_owned())].into(), ..torrent("t") };
    SourceMemory::new(&folder).remember(&film, &whole, now);
    let memory = SourceMemory::new(&folder);
    assert_eq!(memory.find(&film, hour, now), Some(whole));
    assert_eq!(memory.find(&film, hour, now + hour * 2), None);
    memory.forget(&film);
    assert_eq!(SourceMemory::new(&folder).find(&film, hour, now), None);
}

fn tags(name: &str, file: Option<&str>) -> Vec<SourceTag> {
    SourceTag::of(&StreamSource { name: Some(name.into()), file_name: file.map(Into::into), ..source("") })
}

#[test]
fn reads_quality_from_free_text() {
    for (name, file, expected) in [
        ("Addon\n4k DV | HDR10+", None, "4K,Dolby Vision,HDR,Direct,A"), ("Addon", Some("Film.2160p.UHD.DoVi.mkv"), "4K,Dolby Vision,Direct,A"),
        ("Addon 1080p", Some("Film.2160p.mkv"), "1080p,Direct,A"), ("Film_720p_x264", None, "720p,Direct,A"), ("Old 480p DVDRip HDRip", None, "SD,Direct,A"),
        ("Nothing to see", None, "Direct,A"),
    ] {
        assert_eq!(tags(name, file).iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(","), expected, "{name}");
    }
}

#[test]
fn offers_only_tags_that_make_a_difference_and_combines_groups() {
    let all: Vec<_> = [of("B", "720p"), source("4K"), torrent("1080p")].iter().map(SourceTag::of).collect();
    let useful: Vec<_> = SourceTag::useful(&all).iter().map(|(t, n)| format!("{}:{n}", t.name)).collect();
    assert_eq!(useful, ["4K:1", "1080p:1", "720p:1", "Direct:2", "Torrent:1", "B:1", "A:2"]);
    assert!(SourceTag::useful(&all[..1]).is_empty());

    let (uhd, hd, torrent) = (SourceTag::new(TagGroup::Quality, "4K"), SourceTag::new(TagGroup::Quality, "1080p"), SourceTag::new(TagGroup::Kind, "Torrent"));
    let fits = |chosen: &[SourceTag]| all.iter().map(|t| SourceTag::fits(t, chosen)).collect::<Vec<_>>();
    assert_eq!(fits(&[uhd.clone(), hd.clone()]), [false, true, true]);
    assert_eq!(fits(&[uhd, hd, torrent]), [false, false, true]);
    assert_eq!(fits(&[]), [true, true, true]);
}

#[test]
fn sources_are_sorted() {
    assert_eq!(["4K HDR", "1080p", "Film"].map(|n| SourceTag::rank(&tags(n, None))), [5, 3, 0]);
    assert!(SourceOrder::Quality.goes_before((5, 1), (3, 9)));
    assert!(SourceOrder::Smallest.goes_before((0, 5), (0, 0)));
    assert!(!SourceOrder::Largest.goes_before((0, 0), (0, 5)));
    assert!(!SourceOrder::AddonOrder.goes_before((5, 5), (0, 0)));
    let badges: Vec<_> = tags("4K HDR", None).iter().filter(|t| t.is_badge()).map(SourceTag::key).collect();
    assert_eq!(badges, ["Quality:4K", "Picture:HDR"]);
}
