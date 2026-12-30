use super::*;

fn chapter(at: i64, name: &str) -> Chapter {
    Chapter { start_ms: at, name: name.into() }
}

#[test]
fn hdr_video_uses_the_brightness_of_the_screen() {
    let screen = |peak, white| Some(HdrScreen { peak, white });
    let options = |screen, transfer| HdrScreen::mpv_options(screen, transfer).map(|(name, value)| format!("{name}={value}"));
    let usual = ["target-colorspace-hint=auto", "target-peak=auto", "hdr-reference-white=auto"];
    for transfer in ["pq", "hlg"] {
        assert_eq!(options(screen(1015.4, 240.0), Some(transfer)), ["target-peak=1015", "hdr-reference-white=240", "target-colorspace-hint=yes"]);
    }
    // Other video keeps the usual picture on an HDR screen, and HDR video on others.
    for transfer in [Some("bt.1886"), Some("srgb"), None] {
        assert_eq!(options(screen(1000.0, 200.0), transfer), usual);
    }
    assert_eq!(options(None, Some("pq")), usual);
    // Unknown brightness is left to mpv, and a peak below white is not believed.
    assert_eq!(options(screen(0.0, 0.0), Some("pq")), ["target-peak=auto", "hdr-reference-white=auto", "target-colorspace-hint=yes"]);
    assert_eq!(options(screen(80.0, 200.0), Some("pq"))[0], "target-peak=auto");
}

#[test]
fn chapters_with_telling_names_can_be_skipped() {
    let chapters = Chapter::read(r#"[{"title":"Previously on Show","time":0},{"title":"Opening","time":30.5},{"time":120},{"title":"Credits","time":900},{"title":"Preview","time":960}]"#);
    let skip = |at| Chapter::skip(&chapters, at, 0);
    assert_eq!(skip(0), Some(("Skip recap", 30_500)));
    assert_eq!(skip(31_000), Some(("Skip intro", 120_000)));
    assert_eq!(skip(130_000), None);
    assert_eq!(chapters[2].name, "Chapter 3");
    assert_eq!(skip(900_000), Some(("Skip credits", 960_000)));
    assert_eq!(skip(970_000), None);
    assert_eq!(Chapter::skip(&[chapter(0, "Opening"), chapter(3_000_000, "End")], 10, 0), None);
}

#[test]
fn chapters_named_after_songs_can_be_skipped() {
    for (name, label) in [
        ("Opening 1 - Song title", Some("Skip intro")), ("OP2: Gurenge", Some("Skip intro")), ("OP", Some("Skip intro")), ("Ending – Another song", Some("Skip credits")),
        ("ED 2", Some("Skip credits")), ("Operation Mincemeat", None), ("Opening the door", None), ("Editor's note", None), ("Ending it all", None),
    ] {
        assert_eq!(Chapter::skip(&[chapter(0, name), chapter(90_000, "Part A")], 10, 0).map(|s| s.0), label, "{name}");
    }
}

#[test]
fn the_last_chapter_ends_with_the_video() {
    let chapters = [chapter(0, "Film"), chapter(6_000_000, "End credits")];
    assert_eq!(Chapter::skip(&chapters, 6_100_000, 0), None);
    assert_eq!(Chapter::skip(&chapters, 6_100_000, 6_700_000), Some(("Skip credits", 6_700_000)));
    assert_eq!(Chapter::skip(&chapters, 6_100_000, 7_500_000), None);
}

#[test]
fn track_lists_are_read() {
    let tracks = MpvTrack::read(r#"
        [{"id":1,"type":"video","selected":true},{"id":1,"type":"audio","lang":"en","codec":"aac","selected":true,"external":false},
         {"id":2,"type":"sub","title":"Signs","external":true}]"#);
    let shown: Vec<_> = tracks.iter().map(|t| (t.id, t.is_audio, t.is_external, t.selected, t.name.as_str())).collect();
    assert_eq!(shown, [(1, true, false, true, "en · aac"), (2, false, true, false, "Signs")]);
}

#[test]
fn refresh_rates_suit_the_video() {
    for (video, now, rates, expected) in [
        (23.976, 60, &[23, 24, 59, 60][..], Some(23)), (24.0, 60, &[23, 24, 59, 60], Some(24)), (23.976, 60, &[60, 120], Some(120)), (23.976, 120, &[60, 120], None),
        (25.0, 60, &[50, 60, 100], Some(100)), (25.0, 60, &[60, 120], None), (29.97, 60, &[50, 60], None), (0.0, 60, &[50, 60], None),
    ] {
        assert_eq!(choose_refresh_rate(video, now, rates), expected, "{video} {now} {rates:?}");
    }
}

#[test]
fn other_players_say_how_far_they_are() {
    assert_eq!(other_player(r"C:\Program Files\VideoLAN\VLC\vlc.exe"), OtherPlayer::Vlc);
    assert_eq!(other_player(r"C:\apps\mpvnet.exe"), OtherPlayer::Mpv);
    assert_eq!(other_player(r"C:\apps\mpc-hc64.exe"), OtherPlayer::Unknown);
    assert_eq!(read_vlc(r#"{"state":"playing","time":30,"length":121,"position":0.25}"#), Some((30_250, 121_000)));
    assert_eq!(read_vlc(r#"{"state":"stopped","time":0,"length":-1}"#), None);
    assert_eq!(read_vlc("<html>"), None);
    assert_eq!(read_mpv(r#"{"data":12.5,"request_id":2,"error":"success"}"#), Some((2, 12.5)));
    assert_eq!(read_mpv(r#"{"event":"file-loaded"}"#), None);
    assert!(mpv_arguments("https://a/b", "T", 61_500, "p").contains(&"--start=61.5".into()));
    assert_eq!(vlc_arguments("https://a/b", "T", 61_500, 1, "x").last().unwrap(), ":start-time=61.5");
}
