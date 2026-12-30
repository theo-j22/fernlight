//! What a video player needs to know: chapters, tracks, HDR, refresh rates, and other players on this PC.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::util::*;

// Chapters

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chapter {
    pub start_ms: i64,
    pub name: String,
}

const LONGEST_SKIP: i64 = 6 * 60_000;
const LONGEST_CREDITS: i64 = 15 * 60_000;

impl Chapter {
    /// Reads mpv's "chapter-list" property.
    pub fn read(json: &str) -> Vec<Self> {
        let list: Value = serde_json::from_str(json).unwrap_or_default();
        list.as_array().into_iter().flatten().enumerate().map(|(index, c)| Self {
            start_ms: (c.number("time").unwrap_or(0.0) * 1000.0) as i64, name: c.text("title").unwrap_or_else(|| format!("Chapter {}", index + 1)),
        }).collect()
    }

    /// What can be skipped at this moment, and until when, going by the names that the video gives its chapters. The last one
    /// ends with the video, and cannot be skipped if its duration is not known.
    pub fn skip(chapters: &[Self], position_ms: i64, duration_ms: i64) -> Option<(&'static str, i64)> {
        static NAMES: OnceLock<[Regex; 3]> = OnceLock::new();
        let [intro, recap, credits] = NAMES.get_or_init(|| [
            r"(?i)^(intro(duction)?|op(ening)?( credits| theme)? ?\d*(\s*[-:|(\x{2013}\x{2014}].*)?|title sequence|main titles?)$",
            r"(?i)^(recap|previously( on.*)?)$",
            r"(?i)^(outro|(ed|ending)( credits| theme)? ?\d*(\s*[-:|(\x{2013}\x{2014}].*)?|(end |closing )?credits)$",
        ].map(|p| Regex::new(p).unwrap()));
        let ends = chapters.iter().skip(1).map(|c| c.start_ms).chain([duration_ms]);
        let (chapter, end) = chapters.iter().zip(ends).find(|(c, end)| position_ms >= c.start_ms && position_ms < *end)?;
        let name = chapter.name.trim();
        // Credits can be long. An intro that long is a chapter with a misleading name.
        if end - chapter.start_ms > if credits.is_match(name) { LONGEST_CREDITS } else { LONGEST_SKIP } {
            return None;
        }
        let label = if intro.is_match(name) { "Skip intro" } else if recap.is_match(name) { "Skip recap" } else if credits.is_match(name) { "Skip credits" } else { return None };
        Some((label, end))
    }
}

// Tracks

/// One entry of mpv's track list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MpvTrack {
    pub id: i64,
    pub is_audio: bool,
    pub is_external: bool,
    pub selected: bool,
    pub name: String,
}

impl MpvTrack {
    /// Reads mpv's "track-list" property, keeping audio and subtitles.
    pub fn read(json: &str) -> Vec<Self> {
        let list: Value = serde_json::from_str(json).unwrap_or_default();
        list.as_array().into_iter().flatten().filter_map(|t| {
            let is_audio = match t.text("type")?.as_str() { "audio" => true, "sub" => false, _ => return None };
            let id = t.number("id")? as i64;
            let parts: Vec<_> = ["title", "lang", "codec"].into_iter().filter_map(|n| t.text(n)).collect();
            let name = if parts.is_empty() { format!("Track {id}") } else { parts.join(" · ") };
            Some(Self { id, is_audio, is_external: t.is("external"), selected: t.is("selected"), name })
        }).collect()
    }
}

// HDR

/// A screen that has HDR turned on in Windows. Both are in nits, and zero if unknown.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HdrScreen {
    /// The brightest it gets.
    pub peak: f64,
    /// How bright it shows ordinary white.
    pub white: f64,
}

impl HdrScreen {
    /// What mpv needs to know to show a video on this screen, or on one without HDR for none. Transfer is mpv's name for how
    /// the video stores brightness. Videos without HDR keep mpv's defaults, because a peak would make them too dark. Windows
    /// already shows them at the right brightness.
    pub fn mpv_options(screen: Option<Self>, transfer: Option<&str>) -> [(&'static str, String); 3] {
        let nits = |value: f64| if value > 0.0 { format!("{:.0}", value.clamp(10.0, 10_000.0)) } else { "auto".into() };
        match screen.filter(|_| matches!(transfer, Some("pq" | "hlg"))) {
            // A peak that is not above white cannot be right.
            Some(s) => [("target-peak", nits(if s.peak > s.white { s.peak } else { 0.0 })), ("hdr-reference-white", nits(s.white)), ("target-colorspace-hint", "yes".into())],
            None => [("target-colorspace-hint", "auto".into()), ("target-peak", "auto".into()), ("hdr-reference-white", "auto".into())],
        }
    }
}

// Refresh rates

/// The refresh rate at which every picture of a video stays on the screen equally long. None if the present rate suits the
/// video, or no other does. Rates are in Hz, as Windows names them.
pub fn choose_refresh_rate(frames_per_second: f64, current: u32, rates: &[u32]) -> Option<u32> {
    const EXACT: f64 = 0.0004;
    const CLOSE: f64 = 0.002;
    // How far a rate is from a multiple of the video's.
    let error = |rate: u32| {
        // Windows rounds 59.94 down to 59, and likewise for its relatives.
        let hertz = if matches!(rate, 23 | 29 | 47 | 59 | 71 | 119 | 143 | 239) { f64::from(rate + 1) * 1000.0 / 1001.0 } else { f64::from(rate) };
        let times = (hertz / frames_per_second).round();
        if times < 1.0 { 1.0 } else { (hertz / (times * frames_per_second) - 1.0).abs() }
    };
    if !(10.0..=130.0).contains(&frames_per_second) || error(current) < CLOSE {
        return None;
    }
    rates.iter().copied().filter(|&r| error(r) < CLOSE).max_by_key(|&r| (error(r) < EXACT, r))
}

// Other players

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherPlayer {
    Unknown,
    Vlc,
    Mpv,
}

/// Goes by the name of the program.
pub fn other_player(program: &str) -> OtherPlayer {
    let name = file_name(program).to_lowercase();
    if name.starts_with("vlc") { OtherPlayer::Vlc } else if name.starts_with("mpv") { OtherPlayer::Mpv } else { OtherPlayer::Unknown }
}

/// VLC answers on this PC only, and only with the password. A copy that is already open would not listen, so this is one of its own.
pub fn vlc_arguments(url: &str, title: &str, start_ms: i64, port: u16, password: &str) -> Vec<String> {
    let mut all: Vec<String> = ["--no-one-instance", "--extraintf=http", "--http-host=127.0.0.1"].map(Into::into).into();
    all.extend([format!("--http-port={port}"), format!("--http-password={password}"), "--play-and-exit".into(), url.into(), format!(":meta-title={title}")]);
    all.extend((start_ms > 0).then(|| format!(":start-time={}", start_ms as f64 / 1000.0)));
    all
}

/// Mpv answers through the pipe.
pub fn mpv_arguments(url: &str, title: &str, start_ms: i64, pipe: &str) -> Vec<String> {
    let mut all = vec![format!(r"--input-ipc-server=\\.\pipe\{pipe}"), format!("--force-media-title={title}")];
    all.extend((start_ms > 0).then(|| format!("--start={}", start_ms as f64 / 1000.0)));
    all.extend(["--".into(), url.into()]);
    all
}

/// Reads position and duration in milliseconds from VLC's status page. None while nothing plays.
pub fn read_vlc(json: &str) -> Option<(i64, i64)> {
    let status: Value = serde_json::from_str(json).ok()?;
    let length = status.number("length").filter(|&s| s > 0.0 && status.text("state").as_deref() != Some("stopped"))? * 1000.0;
    // The time comes in whole seconds, the position does not.
    let position = status.number("position").filter(|&p| p > 0.0).map(|p| p * length).or(status.number("time").map(|t| t * 1000.0)).unwrap_or(0.0);
    Some((position as i64, length as i64))
}

pub fn mpv_question(id: i32, property: &str) -> String {
    format!("{{\"command\":[\"get_property\",\"{property}\"],\"request_id\":{id}}}\n")
}

/// Reads one line from mpv. None for everything but the answer to a question.
pub fn read_mpv(line: &str) -> Option<(i32, f64)> {
    let answer: Value = serde_json::from_str(line).ok()?;
    Some((answer.number("request_id")? as i32, answer.number("data")?))
}

#[cfg(test)]
mod tests {
    include!("tests/player.rs");
}
