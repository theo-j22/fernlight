use std::io;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures::stream::BoxStream;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncSeek, ReadBuf};
use tokio_util::io::StreamReader;

use super::*;
use crate::fail;
use crate::relay::{Relay, RelaySource};

/// One of the files that YouTube has of a video. Most hold only the picture or only the sound.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct YouTubeFormat {
    pub url: String,
    pub size: i64,
    pub bitrate: i64,
    /// Zero if it has no picture.
    pub height: i32,
    pub width: i32,
    pub rate: i32,
    pub video_codec: String,
    pub has_sound: bool,
    pub is_hdr: bool,
    /// YouTube made it larger than what was uploaded.
    pub is_upscaled: bool,
    /// Dubbed into another language.
    pub is_dubbed: bool,
}

pub(super) fn read_format(f: &Value) -> Option<YouTubeFormat> {
    let (url, kind) = (f.text("url")?, f.text("mimeType")?);
    let size = f.text("contentLength").or_else(|| url::Url::parse(&url).ok()?.query_pairs().find(|(n, _)| n == "clen").map(|(_, v)| v.into_owned()))?;
    let codecs = kind.split_once("codecs=\"").map(|(_, c)| c.trim_end_matches('"')).unwrap_or_default();
    let only_sound = kind.starts_with("audio/");
    let quality = f.text("qualityLabel").unwrap_or_default();
    let number = |name: &str| f.number(name).unwrap_or(0.0) as i32;
    let height = quality.split(|c: char| !c.is_ascii_digit()).next().and_then(|h| h.parse().ok()).unwrap_or_else(|| number("height"));
    let codec = codecs.split(", ").next().unwrap_or_default();
    Some(YouTubeFormat {
        size: size.parse().ok().filter(|&s| s > 0)?, bitrate: f.number("bitrate").unwrap_or(0.0) as i64,
        height: if only_sound { 0 } else { height }, width: number("width"), rate: number("fps"),
        video_codec: if only_sound { "" } else if codec.eq_ignore_ascii_case("unknown") { "av01" } else { codec }.into(),
        has_sound: only_sound || codecs.contains(", "), is_hdr: contains_ignoring_case(&quality, "HDR"),
        is_upscaled: f.text("xtags").is_some_and(|t| is_upscaled(&t)), is_dubbed: f.at("audioTrack").at("audioIsDefault") == &Value::Bool(false), url,
    })
}

impl YouTubeFormat {
    /// The heights to choose from, largest first.
    pub fn heights(formats: &[Self]) -> Vec<i32> {
        let mut heights: Vec<_> = pictures(formats).map(|f| f.height).collect();
        heights.sort_unstable_by(|a, b| b.cmp(a));
        heights.dedup();
        heights
    }

    /// The largest picture up to this height, or else the smallest, and the sound for it if that is apart.
    pub fn choose(formats: &[Self], height: i32) -> Option<(&Self, Option<&Self>)> {
        let heights = Self::heights(formats);
        let best = *heights.iter().find(|&&h| h <= height).or(heights.last())?;
        // Nearly every graphics chip decodes H.264, and fewer AV1.
        let codec = |f: &Self| if f.video_codec.starts_with("avc") { 0 } else if f.video_codec.starts_with("vp") { 1 } else { 2 };
        let picture = pictures(formats).filter(|f| f.height == best).min_by_key(|f| (f.is_hdr, f.is_upscaled, -f.rate, codec(f), -f.bitrate))?;
        Some((picture, if picture.has_sound { None } else { sound(formats) }))
    }
}

fn sound(formats: &[YouTubeFormat]) -> Option<&YouTubeFormat> {
    formats.iter().filter(|f| f.height == 0 && f.has_sound).min_by_key(|f| (f.is_dubbed, -f.bitrate))
}

/// Without sound of its own, a picture is only of use if there is sound to go with it, or none at all.
fn pictures(formats: &[YouTubeFormat]) -> impl Iterator<Item = &YouTubeFormat> {
    let alone = sound(formats).is_some() || !formats.iter().any(|f| f.has_sound);
    formats.iter().filter(move |f| f.height > 0 && (f.has_sound || alone))
}

fn serve(http: &Http, format: &YouTubeFormat) -> Result<Relay> {
    let (http, url, size) = (http.clone(), format.url.clone(), format.size as u64);
    let open = RelaySource::Stream(Arc::new(move || {
        let stream = YouTubeStream::new(http.clone(), url.clone(), size);
        Box::pin(async move { Ok((Box::new(stream) as _, size)) })
    }));
    Relay::new(Ipv4Addr::LOCALHOST.into(), Ipv4Addr::LOCALHOST.into(), open, "application/octet-stream")
}

/// A video of YouTube that is ready to play, through addresses on this PC.
pub struct YouTubePlayback {
    http: Option<Http>,
    formats: Vec<YouTubeFormat>,
    tracks: Vec<CaptionTrack>,
    folder: PathBuf,
    relays: Vec<Relay>,
    pub is_live: bool,
    pub picture_url: String,
    /// The sound, if it is not in the same file.
    pub sound_url: Option<String>,
    pub heights: Vec<i32>,
    pub height: i32,
    /// Their addresses only work after `load`.
    pub captions: Vec<SubtitleTrack>,
}

const NOT_LOADED: &str = "caption:";

impl YouTubePlayback {
    /// Something that is going on right now.
    pub(super) fn live(url: String) -> Self {
        Self {
            http: None, formats: vec![], tracks: vec![], folder: PathBuf::new(), relays: vec![], is_live: true, picture_url: url, sound_url: None, heights: vec![], height: 0, captions: vec![],
        }
    }

    pub(super) fn new(http: Http, formats: Vec<YouTubeFormat>, height: i32, mut tracks: Vec<CaptionTrack>, folder: &Path) -> Result<Self> {
        tracks.sort_by_key(|t| t.automatic);
        let captions = tracks.iter().enumerate().map(|(i, t)| SubtitleTrack {
            url: format!("{NOT_LOADED}{i}"), language: t.name.clone(), name: Some(if t.automatic { format!("{}, automatic", t.name) } else { t.name.clone() }),
        }).collect();
        let mut playback = Self::live(String::new());
        playback.heights = YouTubeFormat::heights(&formats);
        (playback.http, playback.formats, playback.tracks, playback.captions) = (Some(http), formats, tracks, captions);
        (playback.folder, playback.is_live) = (folder.join(random_name()), false);
        playback.choose(height)?;
        Ok(playback)
    }

    /// Changes the addresses. A player has to open them again.
    pub fn choose(&mut self, height: i32) -> Result<()> {
        let (Some(http), Some((picture, sound))) = (&self.http, YouTubeFormat::choose(&self.formats, height)) else {
            fail!("YouTube offers this video in no form that Fernlight can play.");
        };
        let (height, picture, sound) = (picture.height, serve(http, picture)?, sound.map(|s| serve(http, s)).transpose()?);
        (self.height, self.picture_url, self.sound_url) = (height, picture.url.clone(), sound.as_ref().map(|s| s.url.clone()));
        self.relays = [Some(picture), sound].into_iter().flatten().collect();
        Ok(())
    }

    /// The captions that a person wrote in the first of these languages, which are codes such as "en,de".
    pub fn find_caption(&self, languages: &str) -> Option<&SubtitleTrack> {
        let wanted = languages.split(',').map(str::trim).filter(|w| !w.is_empty());
        wanted.flat_map(|w| self.tracks.iter().zip(&self.captions).filter(move |(t, _)| !t.automatic && same_language(&t.code, w))).map(|(_, c)| c).next()
    }

    /// Fetches captions, and takes the place of the track that was given.
    pub async fn load(&mut self, track: &SubtitleTrack) -> Result<SubtitleTrack> {
        let Some((index, http)) = self.captions.iter().position(|c| c == track).filter(|_| track.url.starts_with(NOT_LOADED)).zip(self.http.as_ref()) else {
            return Ok(track.clone());
        };
        let url = url::Url::parse(&self.tracks[index].url).map_err(|_| unreadable())?;
        let kept: Vec<_> = url.query_pairs().filter(|(n, _)| n != "fmt" && n != "format").map(|(n, v)| (n.into_owned(), v.into_owned())).collect();
        let mut url = url;
        url.query_pairs_mut().clear().extend_pairs(kept).extend_pairs([("format", "3"), ("fmt", "3")]);
        let response = http.send(http.get(url.as_str()).header("User-Agent", BROWSER)).await.map_err(Problem::from)?;
        check_status(response.status().as_u16())?;
        let text = write_captions(&text_of(read_all(response, MOST_BYTES).await.map_err(Problem::from)?)).ok_or_else(unreadable)?;
        std::fs::create_dir_all(&self.folder)?;
        let path = self.folder.join(format!("{index}.srt"));
        std::fs::write(&path, text)?;
        self.captions[index].url = file_url(&path);
        Ok(self.captions[index].clone())
    }
}

impl Drop for YouTubePlayback {
    fn drop(&mut self) {
        if !self.folder.as_os_str().is_empty() {
            std::fs::remove_dir_all(&self.folder).ok(); // Or a few small files stay behind.
        }
    }
}

/// Turns YouTube's own form into an SRT file.
fn write_captions(xml: &str) -> Option<String> {
    let document = roxmltree::Document::parse(xml).ok()?;
    let time = |ms: f64| {
        let ms = ms as u64;
        format!("{:02}:{:02}:{:02},{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000)
    };
    let lines = document.descendants().filter(|n| n.tag_name().name() == "p").filter_map(|p| {
        let number = |name| p.attribute(name).and_then(|v| v.parse::<f64>().ok());
        // Automatic captions may lack a time.
        let (from, length) = (number("t")?, number("d")?);
        let text: String = p.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect();
        (!text.is_empty()).then(|| format!("{} --> {}\r\n{}\r\n\r\n", time(from), time(from + length), text.replace("-->", "––>")))
    });
    Some(lines.enumerate().map(|(i, line)| format!("{}\r\n{line}", i + 1)).collect())
}

/// "en", "eng" and "en-GB" are the same language here.
fn same_language(code: &str, wanted: &str) -> bool {
    const LONG: [(&str, &str); 45] = [
        ("en", "eng"), ("de", "ger deu"), ("fr", "fre fra"), ("es", "spa"), ("it", "ita"), ("pt", "por"), ("nl", "dut nld"), ("sv", "swe"), ("no", "nor nob"), ("nb", "nob nor"),
        ("da", "dan"), ("fi", "fin"), ("is", "ice isl"), ("pl", "pol"), ("cs", "cze ces"), ("sk", "slo slk"), ("hu", "hun"), ("ro", "rum ron"), ("bg", "bul"), ("hr", "hrv"),
        ("sr", "srp"), ("sl", "slv"), ("el", "gre ell"), ("tr", "tur"), ("ru", "rus"), ("uk", "ukr"), ("lt", "lit"), ("lv", "lav"), ("et", "est"), ("ar", "ara"), ("he", "heb"),
        ("fa", "per fas"), ("hi", "hin"), ("bn", "ben"), ("ta", "tam"), ("te", "tel"), ("ml", "mal"), ("mr", "mar"), ("ur", "urd"), ("zh", "chi zho"), ("ja", "jpn"),
        ("ko", "kor"), ("vi", "vie"), ("th", "tha"), ("id", "ind"),
    ];
    let main = |text: &str| {
        let text = text.split(['-', '_']).next().unwrap_or_default().to_lowercase();
        LONG.iter().find(|(_, long)| text.len() == 3 && long.split(' ').any(|l| l == text)).map_or(text, |(short, _)| (*short).into())
    };
    main(code) == main(wanted)
}

/// The picture of a video, through an address on this PC.
pub struct YouTubePreview {
    relay: Relay,
    /// Width by height.
    pub shape: f64,
}

impl YouTubePreview {
    pub(super) fn new(http: Http, format: &YouTubeFormat) -> Result<Self> {
        let shape = if format.width > 0 { f64::from(format.width) / f64::from(format.height) } else { 16.0 / 9.0 };
        Ok(Self { relay: serve(&http, format)?, shape })
    }

    pub fn url(&self) -> &str {
        &self.relay.url
    }

    /// The largest small one, which the processor decodes with little effort.
    pub(super) fn choose(formats: &[YouTubeFormat]) -> Option<&YouTubeFormat> {
        formats.iter().filter(|f| (1..=360).contains(&f.height) && !f.is_hdr).min_by_key(|f| (-f.height, !f.video_codec.starts_with("avc"), f.has_sound, f.bitrate))
    }
}

// Reading in pieces

pub(super) const PIECE: u64 = 9_898_989;

pub(super) fn part_of(url: &str, from: i64, to: i64) -> String {
    format!("{url}{}range={from}-{to}", if url.contains('?') { '&' } else { '?' })
}

type Pieces = BoxStream<'static, io::Result<Bytes>>;

/// Reads a file at YouTube in pieces, because YouTube slows down whoever asks for all of it.
pub(super) struct YouTubeStream {
    http: Http,
    url: String,
    length: u64,
    position: u64,
    reader: Option<Pin<Box<StreamReader<Pieces, Bytes>>>>,
}

impl YouTubeStream {
    pub fn new(http: Http, url: String, length: u64) -> Self {
        Self { http, url, length, position: 0, reader: None }
    }

    fn pieces(&self) -> Pieces {
        struct Reading {
            http: Http,
            url: String,
            at: u64,
            end: u64,
            length: u64,
            response: Option<reqwest::Response>,
        }
        let start = Reading { http: self.http.clone(), url: self.url.clone(), at: self.position, end: 0, length: self.length, response: None };
        futures::stream::try_unfold(start, |mut r| async move {
            let mut left = TRIES as u32;
            while r.at < r.length {
                if r.response.is_none() || r.at >= r.end {
                    r.end = r.length.min(r.at + PIECE);
                    match r.http.send(r.http.get(&part_of(&r.url, r.at as i64, r.end as i64 - 1))).await {
                        Ok(answer) if answer.status().is_success() => r.response = Some(answer),
                        Ok(answer) if !answer.status().is_server_error() => return Err(io::Error::other("YouTube refused a part of the video.")),
                        _ => r.response = None,
                    }
                }
                if let Some(response) = &mut r.response && let Ok(Some(mut bytes)) = response.chunk().await {
                    bytes.truncate((r.end - r.at) as usize);
                    r.at += bytes.len() as u64;
                    return Ok(Some((bytes, r)));
                }
                // A paused video leaves the connection waiting until YouTube closes it.
                r.response = None;
                left -= 1;
                if left == 0 {
                    return Err(io::Error::other("YouTube ended the connection early."));
                }
                tokio::time::sleep(Duration::from_millis(200) * (TRIES as u32 - left)).await;
            }
            Ok(None)
        }).boxed()
    }
}

impl AsyncRead for YouTubeStream {
    fn poll_read(mut self: Pin<&mut Self>, context: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if self.reader.is_none() {
            self.reader = Some(Box::pin(StreamReader::new(self.pieces())));
        }
        let before = buffer.filled().len();
        let Some(reader) = &mut self.reader else { return Poll::Ready(Ok(())) };
        let result = reader.as_mut().poll_read(context, buffer);
        self.position += (buffer.filled().len() - before) as u64;
        result
    }
}

impl AsyncSeek for YouTubeStream {
    fn start_seek(mut self: Pin<&mut Self>, to: io::SeekFrom) -> io::Result<()> {
        let (base, offset) = match to {
            io::SeekFrom::Start(at) => (at, 0),
            io::SeekFrom::Current(offset) => (self.position, offset),
            io::SeekFrom::End(offset) => (self.length, offset),
        };
        let position = base.checked_add_signed(offset).ok_or(io::ErrorKind::InvalidInput)?;
        if position != self.position {
            (self.position, self.reader) = (position, None);
        }
        Ok(())
    }

    fn poll_complete(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<u64>> {
        Poll::Ready(Ok(self.position))
    }
}
