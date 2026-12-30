use super::playback::{PIECE, YouTubeStream};
use super::suggestions::read_suggestions;
use super::*;
use crate::testing::*;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

#[test]
fn recognises_addresses() {
    for (text, address) in [
        ("https://www.youtube.com/watch?v=abcdefghijk&t=5", Some("https://www.youtube.com/watch?v=abcdefghijk&t=5")), ("youtu.be/abcdefghijk", Some("https://youtu.be/abcdefghijk")),
        ("http://m.youtube.com/@name", Some("https://www.youtube.com/@name")), ("https://youtube.com.example.com/watch?v=abcdefghijk", None), ("https://www.youtube.com/", None),
        ("cats and dogs", None), ("cats", None),
    ] {
        assert_eq!(read_address(text).as_deref(), address, "{text}");
    }
    let to = |path: &str| point(&read_address(path).unwrap());
    assert_eq!(to("youtube.com/watch?v=abcdefghijk&list=PLabc"), Some(Pointer::Video("abcdefghijk".into())));
    assert_eq!(to("youtu.be/abcdefghijk"), Some(Pointer::Video("abcdefghijk".into())));
    assert_eq!(to("youtube.com/shorts/abcdefghijk"), Some(Pointer::Video("abcdefghijk".into())));
    assert_eq!(to("youtube.com/playlist?list=PLabc"), Some(Pointer::Playlist("PLabc".into())));
    assert_eq!(to("youtube.com/@name"), Some(Pointer::Channel("@name".into())));
    assert_eq!(to("youtube.com/channel/UCabc"), Some(Pointer::Channel("channel/UCabc".into())));
    assert_eq!(to("youtube.com/feed"), None);
}

fn channel(id: &str) -> YouTubeChannel {
    YouTubeChannel { id: id.into(), title: "One".into(), picture: None }
}

fn clip(id: &str, channel: &str, channel_id: Option<&str>) -> YouTubeVideo {
    YouTubeVideo { id: id.into(), title: id.into(), channel: channel.into(), channel_id: channel_id.map(Into::into), ..YouTubeVideo::default() }
}

#[test]
fn reads_the_feed_of_a_channel() {
    let videos = read_feed(r#"
        <feed xmlns:yt="http://www.youtube.com/xml/schemas/2015" xmlns="http://www.w3.org/2005/Atom">
          <title>Channel</title>
          <entry><yt:videoId>abcdefghijk</yt:videoId><title>A &amp; B</title><published>2026-12-20T10:00:00+00:00</published></entry>
          <entry><yt:videoId>../bad</yt:videoId><title>Bad</title></entry>
        </feed>"#.trim(), &channel("UC1")).unwrap();
    assert_eq!(videos.len(), 1);
    let video = &videos[0];
    assert_eq!((video.id.as_str(), video.title.as_str(), video.channel.as_str(), video.channel_id.as_deref()), ("abcdefghijk", "A & B", "One", Some("UC1")));
    assert_eq!(video.published, date("2026-12-20T10:00:00Z"));
}

fn picture(height: i32, codec: &str) -> YouTubeFormat {
    YouTubeFormat { url: format!("https://v.test/{height}-{codec}"), size: 10, bitrate: 1000, height, rate: 30, video_codec: codec.into(), ..YouTubeFormat::default() }
}

fn with_sound(height: i32, codec: &str) -> YouTubeFormat {
    YouTubeFormat { has_sound: true, ..picture(height, codec) }
}

fn sound(bitrate: i64, is_dubbed: bool) -> YouTubeFormat {
    YouTubeFormat { url: format!("https://v.test/{bitrate}"), size: 10, bitrate, has_sound: true, is_dubbed, ..YouTubeFormat::default() }
}

#[test]
fn chooses_the_largest_picture_that_is_allowed_with_the_original_sound() {
    let hdr = YouTubeFormat { is_hdr: true, ..picture(2160, "vp9.2") };
    let formats = [with_sound(360, "avc1"), picture(1080, "av01"), picture(1080, "avc1"), hdr, picture(2160, "vp9"), sound(128, false), sound(160, true), sound(130, false)];
    assert_eq!(YouTubeFormat::heights(&formats), [2160, 1080, 360]);
    let choose = |height| YouTubeFormat::choose(&formats, height).map(|(p, s)| (p.height, p.video_codec.as_str(), s.map(|s| s.bitrate))).unwrap();
    assert_eq!(choose(1440), (1080, "avc1", Some(130)));
    assert_eq!(choose(4320).1, "vp9");
    assert_eq!(choose(144), (360, "avc1", None));
    // No silent picture when there is one with sound.
    let formats = [picture(1080, "avc1"), with_sound(360, "avc1")];
    assert_eq!(YouTubeFormat::heights(&formats), [360]);
    assert!(YouTubeFormat::choose(&[sound(128, false)], 1080).is_none());
}

#[test]
fn previews_with_a_small_picture() {
    let formats = [picture(1080, "avc1"), picture(360, "vp9"), with_sound(360, "avc1"), picture(360, "avc1"), picture(144, "avc1"), sound(1, false)];
    assert_eq!(YouTubePreview::choose(&formats), Some(&formats[3]));
    assert_eq!(YouTubePreview::choose(&[picture(720, "avc1"), sound(1, false)]), None);
}

#[test]
fn notices_pictures_that_youtube_made_larger() {
    assert!(is_upscaled(&BASE64_URL_SAFE_NO_PAD.encode(b"\x0a\x07\x0a\x02sr\x12\x011")));
    assert!(!is_upscaled(&BASE64_URL_SAFE_NO_PAD.encode(b"\x0a\x07\x0a\x02sr\x12\x010")));
    assert!(!is_upscaled("%%"));
}

/// Sends parts of a file, and cuts the first one short if told to.
fn file(data: Vec<u8>, cut_first: bool) -> (Http, Arc<Mutex<Vec<String>>>) {
    let ranges = Arc::new(Mutex::new(vec![]));
    let there = ranges.clone();
    let http = Http::fake(move |request| {
        let range = request.url().query().unwrap().split("range=").nth(1).unwrap().to_owned();
        let (from, to) = range.split_once('-').unwrap();
        let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
        there.hold().push(range.clone());
        let part = if cut_first && there.hold().len() == 1 { data[..500].to_vec() } else { data[from..=to].to_vec() };
        async { reply_with(200, part, &[]) }
    });
    (http, ranges)
}

#[tokio::test]
async fn reads_in_pieces_and_goes_on_after_a_lost_connection() {
    let mut data = vec![0; PIECE as usize + 1000];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut data);
    let (http, ranges) = file(data.clone(), true);
    let mut stream = YouTubeStream::new(http, "https://v.test/file?a=1".into(), data.len() as u64);
    let mut copy = vec![];
    stream.read_to_end(&mut copy).await.unwrap();
    assert!(copy == data);
    assert_eq!(*ranges.hold(), ["0-9898988".to_owned(), "500-9899488".into(), format!("9899489-{}", data.len() - 1)]);
    stream.seek(std::io::SeekFrom::End(-3)).await.unwrap();
    let mut end = vec![];
    stream.read_to_end(&mut end).await.unwrap();
    assert_eq!(end, data[data.len() - 3..]);
}

#[tokio::test]
async fn hands_picture_and_sound_to_the_player_from_this_pc() {
    let folder = Folder::new();
    let (http, _) = file(b"0123456789".to_vec(), false);
    let mut playback = YouTubePlayback::new(http, vec![picture(720, "avc1"), picture(1080, "avc1"), sound(128, false)], 1080, vec![], &folder).unwrap();
    assert!(playback.picture_url.starts_with("http://127.0.0.1:"));
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let answer = client.get(playback.sound_url.as_ref().unwrap()).header("Range", "bytes=4-6").send().await.unwrap();
    assert_eq!(answer.text().await.unwrap(), "456");
    let before = playback.picture_url.clone();
    playback.choose(720).unwrap();
    assert_eq!(playback.height, 720);
    assert_ne!(playback.picture_url, before);
}

#[tokio::test]
async fn fetches_captions_when_they_are_chosen() {
    let (folder, web) = (Folder::new(), Web::default());
    web.set("GET /de", r#"<timedtext format="3"><body><p t="1500" d="1500">Hallo <s>Welt</s></p><p t="9">?</p><p t="3661000" d="1250">zwei</p></body></timedtext>"#);
    let track = |code: &str, name: &str, automatic| CaptionTrack { url: format!("https://v.test/{code}"), code: code.into(), name: name.into(), automatic };
    let tracks = vec![track("en", "English", true), track("de", "German", false)];
    let mut playback = YouTubePlayback::new(web.http(), vec![with_sound(720, "avc1")], 1080, tracks, &folder).unwrap();
    assert_eq!(playback.captions.iter().map(|c| c.name.as_deref().unwrap()).collect::<Vec<_>>(), ["German", "English, automatic"]);
    assert_eq!(playback.find_caption("eng"), None);
    let german = playback.find_caption("en, ger, de").unwrap().clone();
    let loaded = playback.load(&german).await.unwrap();
    let text = std::fs::read_to_string(path_of(&loaded.url).unwrap()).unwrap();
    assert_eq!(text, "1\r\n00:00:01,500 --> 00:00:03,000\r\nHallo Welt\r\n\r\n2\r\n01:01:01,000 --> 01:01:02,250\r\nzwei\r\n\r\n");
    assert_eq!(playback.captions[0], loaded);
    assert_eq!(playback.load(&loaded).await.unwrap(), loaded);
    assert_eq!(web.asked().len(), 1);
    drop(playback);
    assert_eq!(std::fs::read_dir(&*folder).unwrap().count(), 0);
}

fn ids(items: Option<Vec<YouTubeItem>>) -> Vec<String> {
    items.unwrap().iter().map(|i| i.id().to_owned()).collect()
}

#[tokio::test]
async fn pages_leave_out_what_was_there_and_begin_again_after_a_failure() {
    let fails = Arc::new(Mutex::new(true));
    let failing = fails.clone();
    let part = |ids: &[&str]| Ok(ids.iter().map(|id| YouTubeItem::Channel(channel(id))).collect());
    let mut pages = YouTubePages::new(move || {
        let end = if *failing.hold() { vec![Err(Error::new("x"))] } else { vec![part(&["b"]), part(&["b", "c"])] };
        futures::stream::iter([part(&["a", "b"])].into_iter().chain(end)).boxed()
    });
    assert_eq!(ids(pages.next().await.unwrap()), ["a", "b"]);
    assert!(pages.next().await.is_err());
    *fails.hold() = false;
    assert_eq!(ids(pages.next().await.unwrap()), ["c"]);
    assert_eq!(pages.next().await.unwrap(), None);
}

#[test]
fn explains_why_a_video_does_not_play() {
    assert_eq!(Error::from(unplayable(Some("Private video.".into()))).message, "YouTube does not play this video here: Private video.");
}

#[test]
fn follows_channels_for_each_profile() {
    let (folder, owner) = (Folder::new(), Arc::new(Mutex::new("one")));
    let follows = || {
        let owner = owner.clone();
        YouTubeFollows::new(&folder, move || (*owner.hold()).into())
    };
    let here = follows();
    here.toggle(&channel("UC1"));
    // One from the history only knows its channel by name.
    assert!(here.contains_channel_of(&clip("a", "One", None)));
    assert!(here.contains_channel_of(&clip("a", "Renamed", Some("UC1"))));
    assert!(!here.contains_channel_of(&clip("a", "One", Some("UC2"))));
    *owner.hold() = "two";
    assert!(here.channels().is_empty());
    *owner.hold() = "one";
    assert_eq!(follows().channels(), [channel("UC1")]);
    here.toggle(&channel("UC1"));
    assert!(!here.contains("UC1"));
}

#[derive(Default)]
struct Visits {
    visitors: usize,
    refusals: usize,
}

/// A YouTube that refuses all files to its first visitors.
fn door(refused: usize) -> (Http, Arc<Mutex<Visits>>) {
    let visits = Arc::new(Mutex::new(Visits::default()));
    let there = visits.clone();
    let number_after = |text: &str, mark: &str| text.split(mark).nth(1).and_then(|t| t.split(|c: char| !c.is_ascii_digit()).next()?.parse::<usize>().ok());
    let http = Http::fake(move |request| {
        let mut visits = there.hold();
        let answer = match request.url().path() {
            "/sw.js_data" => {
                // A cookie tells who has been here before.
                let cookies = request.headers().get("cookie").map(|c| c.to_str().unwrap()).unwrap_or_default();
                let number = number_after(cookies, "VISITOR_INFO1_LIVE=").unwrap_or_else(|| { visits.visitors += 1; visits.visitors });
                let text = format!(r#")]}}'[[0,0,[[[0,0,0,0,0,0,0,0,0,0,0,0,0,"visitor-{number}"]]]]]"#);
                reply_with(200, text, &[("set-cookie", &format!("VISITOR_INFO1_LIVE={number}; Domain=.youtube.com; Path=/"))])
            }
            "/youtubei/v1/player" => {
                let visitor = number_after(&body(&request), "visitor-").unwrap();
                reply(200, json!({"playabilityStatus":{"status":"OK"},"videoDetails":{"videoId":"aqz-KE-bpKQ","title":"Clip"},"streamingData":{"formats":[
                    {"itag":18,"url":format!("https://r1.googlevideo.com/videoplayback?visitor={visitor}"),"mimeType":"video/mp4; codecs=\"avc1.42001E, mp4a.40.2\"",
                     "bitrate":500000,"width":640,"height":360,"contentLength":"1000","qualityLabel":"360p","fps":30}]}}).to_string())
            }
            _ if number_after(request.url().query().unwrap(), "visitor=").unwrap() > refused => reply(200, "ok"),
            _ => { visits.refusals += 1; reply(403, "") }
        };
        async { answer }
    });
    (http, visits)
}

#[tokio::test]
async fn comes_as_a_new_visitor_when_youtube_refuses_the_files() {
    let folder = Folder::new();
    for (refused, visitors) in [(1, 2), (3, 4)] {
        let (http, visits) = door(refused);
        let youtube = YouTube::new(http);
        for _ in 0..2 {
            assert_eq!(youtube.open("aqz-KE-bpKQ", 1080, false, &folder).await.unwrap().height, 360);
        }
        assert_eq!(visits.hold().visitors, visitors); // The visitor that was let in stays.
        assert_eq!(visits.hold().refusals, refused); // One request each, not one for every try.
    }
    let (http, visits) = door(usize::MAX);
    let problem = YouTube::new(http).open("aqz-KE-bpKQ", 1080, false, &folder).await.err().unwrap();
    assert!(problem.message.starts_with("YouTube refuses to send this video."));
    assert_eq!(visits.hold().visitors, 4);
}

#[test]
fn reads_suggestions_of_both_kinds() {
    let lockup = |id: &str, kind: &str, rest: Value| {
        let mut item = json!({"contentId": id, "contentType": format!("LOCKUP_CONTENT_TYPE_{kind}")});
        item.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
        json!({"lockupViewModel": item})
    };
    let badge = |text: &str, style: &str| json!({"thumbnailBadgeViewModel":{"text":text,"badgeStyle":format!("THUMBNAIL_OVERLAY_BADGE_STYLE_{style}")}});
    let old = |id: &str, title: &str| json!({"compactVideoRenderer":{"videoId":id,"title":{"simpleText":title},"lengthText":{"simpleText":"4:05"},
        "longBylineText":{"runs":[{"text":"Another","navigationEndpoint":{"browseEndpoint":{"browseId":"UC456"}}}]}}});
    let videos = read_suggestions(&json!({"contents":{"results":[
        lockup("aaaaaaaaaaa", "VIDEO", json!({"contentImage":{"thumbnailViewModel":{"overlays":[{"thumbnailBottomOverlayViewModel":{"badges":[badge("1:02:03", "DEFAULT")]}}]}},
            "metadata":{"lockupMetadataViewModel":{"title":{"content":"First"},"image":{"x":{"browseEndpoint":{"browseId":"UC123"}}},
              "metadata":{"contentMetadataViewModel":{"metadataRows":[{"metadataParts":[{"text":{"content":"Someone"}}]},{"metadataParts":[{"text":{"content":"1M views"}}]}]}}}}})),
        lockup("PLx", "PLAYLIST", json!({})),
        lockup("bbbbbbbbbbb", "VIDEO", json!({"contentImage":{"badges":[badge("LIVE", "LIVE")]},"metadata":{"lockupMetadataViewModel":{"title":{"content":"Now"}}}})),
        lockup("ccccccccccc", "VIDEO", json!({"metadata":{"lockupMetadataViewModel":{"title":{"content":"Tomorrow"}}}})),
        old("ddddddddddd", "Old"), old("aaaaaaaaaaa", "Again")]}}));
    assert_eq!(videos.iter().map(|v| v.title.as_str()).collect::<Vec<_>>(), ["First", "Now", "Old"]);
    let about = |v: &YouTubeVideo| (v.duration.map(|d| d.as_secs()), v.channel.clone(), v.channel_id.clone().unwrap_or_default());
    assert_eq!(about(&videos[0]), (Some(3723), "Someone".into(), "UC123".into()));
    assert!(videos[1].is_live());
    assert_eq!(about(&videos[2]), (Some(245), "Another".into(), "UC456".into()));
    assert_eq!(next_unwatched(&videos, &["aaaaaaaaaaa".to_owned()].into()).unwrap().title, "Old");
}

#[tokio::test]
async fn suggests_what_is_like_the_videos_watched_and_then_what_is_popular() {
    let http = Http::fake(|request| {
        let asked: Value = serde_json::from_str(&body(&request)).unwrap();
        assert_eq!(asked.pointer("/context/client/gl"), Some(&json!("IN")));
        let ids = match (asked.text("videoId"), asked.text("browseId")) {
            (Some(id), _) => vec!["watched-two".to_owned(), id.replace("watched", "like") + "-01", id.replace("watched", "like") + "-02"],
            (_, Some(page)) if page.starts_with("UC") => vec![format!("popular-{}", &page[..3])],
            _ => vec![],
        };
        let videos: Vec<_> = ids.iter().map(|id| json!({"videoRenderer":{"videoId":id,"title":{"simpleText":id},"lengthText":{"simpleText":"1:00"}}})).collect();
        async move { reply(if videos.is_empty() { 400 } else { 200 }, json!(videos).to_string()) }
    });
    let mut pages = YouTubeSuggestions::new(http, "IN".into()).after(vec![clip("watched-one", "", None), clip("watched-two", "", None)]);
    assert_eq!(ids(pages.next().await.unwrap()), ["like-one-01", "like-two-01", "like-one-02", "like-two-02"]);
    assert_eq!(ids(pages.next().await.unwrap()), ["popular-UCO", "popular-UCE"]); // One of the three pages is broken.
    assert_eq!(pages.next().await.unwrap(), None);
}
