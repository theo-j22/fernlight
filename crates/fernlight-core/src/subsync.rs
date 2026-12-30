//! Finds out by how much subtitles are early or late, by comparing them with where people speak.

use std::io::Read;
use std::sync::OnceLock;

use regex::Regex;

/// When one subtitle is on the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cue {
    pub from_ms: i64,
    pub to_ms: i64,
}

const MOST_BYTES: u64 = 8 * 1024 * 1024;

impl Cue {
    /// Reads the times of an SRT, WebVTT or ASS file. The words do not matter here, nor does their encoding.
    pub fn read(file: &[u8]) -> Vec<Self> {
        static TIMES: OnceLock<Regex> = OnceLock::new();
        let times = TIMES.get_or_init(|| Regex::new(r"((?:\d{1,3}:)?\d{1,2}:\d{2}[.,]\d{1,3})\s*(?:-->|,)\s*((?:\d{1,3}:)?\d{1,2}:\d{2}[.,]\d{1,3})").unwrap());
        let mut plain = vec![];
        let file = if file.starts_with(&[0x1F, 0x8B]) {
            // What was readable before an error counts too.
            flate2::read::GzDecoder::new(file).take(MOST_BYTES).read_to_end(&mut plain).ok();
            &plain[..]
        } else {
            file
        };
        // The times are plain letters in every encoding, so nothing else has to be right.
        let text: String = file.iter().filter(|&&b| b != 0).map(|&b| b as char).collect();
        let mut cues: Vec<_> = times.captures_iter(&text).filter_map(|c| {
            let cue = Self { from_ms: milliseconds(&c[1])?, to_ms: milliseconds(&c[2])? };
            (cue.to_ms > cue.from_ms && cue.to_ms - cue.from_ms < 30_000).then_some(cue)
        }).collect();
        cues.sort_by_key(|c| c.from_ms);
        cues
    }
}

fn milliseconds(time: &str) -> Option<i64> {
    let seconds = time.replace(',', ".").split(':').try_fold(0.0, |all, part| Some(all * 60.0 + part.parse::<f64>().ok()?))?;
    Some((seconds * 1000.0).round() as i64)
}

pub const SAMPLE_RATE: usize = 8000;
const FRAME_MS: usize = 50;
const FRAME_SAMPLES: usize = SAMPLE_RATE * FRAME_MS / 1000;
const MOST_SHIFT: usize = 60_000 / FRAME_MS;
const LEAST_MATCH: f64 = 0.12;
const LEAST_LEAD: f64 = 1.25;

/// The delay that suits best, in milliseconds. None if there is no clear answer. The sound has one channel at SAMPLE_RATE and
/// begins at start_ms in the video.
pub fn find_delay(samples: &[i16], start_ms: i64, cues: &[Cue]) -> Option<i32> {
    let loud = loudness(samples);
    // Less than a minute says too little.
    if loud.len() < 60_000 / FRAME_MS {
        return None;
    }
    let mut shown = vec![false; loud.len() + 2 * MOST_SHIFT];
    let place = |ms: i64| ((ms - start_ms) / FRAME_MS as i64 + MOST_SHIFT as i64).clamp(0, shown.len() as i64) as usize;
    let spans: Vec<_> = cues.iter().map(|c| (place(c.from_ms), place(c.to_ms))).collect();
    for (from, to) in spans {
        shown[from..to.max(from)].fill(true);
    }
    let scores: Vec<_> = (0..=2 * MOST_SHIFT).map(|shift| compare(&loud, &shown[2 * MOST_SHIFT - shift..][..loud.len()])).collect();
    let best = (0..scores.len()).rev().max_by(|&a, &b| scores[a].total_cmp(&scores[b]))?;
    // A second place just as good, somewhere else, means that both are chance.
    let second = scores.iter().enumerate().filter(|(i, _)| i.abs_diff(best) > 2_000 / FRAME_MS).map(|(_, &s)| s).fold(f64::MIN, f64::max);
    if scores[best] < LEAST_MATCH || scores[best] < second * LEAST_LEAD { None } else { Some((best as i32 - MOST_SHIFT as i32) * FRAME_MS as i32) }
}

/// How loud voices are over time, compared with the seconds around, so that a quiet scene counts as much as a loud one.
fn loudness(samples: &[i16]) -> Vec<f64> {
    let (mut low, mut voice) = (0.0, 0.0);
    let frames: Vec<f64> = samples.as_chunks::<FRAME_SAMPLES>().0.iter().map(|frame| {
        let mut sum = 0.0;
        for &sample in frame {
            let sample = f64::from(sample);
            // Takes away what is below 250 Hz and softens what is above 2.5 kHz.
            low += 0.18 * (sample - low);
            voice += 0.85 * (sample - low - voice);
            sum += voice * voice;
        }
        (sum / FRAME_SAMPLES as f64 + 10.0).log10()
    }).collect();
    let mut totals = vec![0.0];
    for frame in &frames {
        totals.push(totals[totals.len() - 1] + frame);
    }
    const AROUND: usize = 10_000 / FRAME_MS;
    frames.iter().enumerate().map(|(i, frame)| {
        let (from, to) = (i.saturating_sub(AROUND), (i + AROUND + 1).min(frames.len()));
        (frame - (totals[to] - totals[from]) / (to - from) as f64).clamp(-1.0, 1.0)
    }).collect()
}

/// The correlation of the two.
fn compare(loud: &[f64], shown: &[bool]) -> f64 {
    let (mut sum, mut squares, mut both, mut count) = (0.0, 0.0, 0.0, 0.0);
    for (&value, &shown) in loud.iter().zip(shown) {
        sum += value;
        squares += value * value;
        if shown {
            both += value;
            count += 1.0;
        }
    }
    let all = loud.len() as f64;
    let part = count / all;
    // Almost always or almost never a subtitle: nothing to compare.
    if !(0.05..=0.95).contains(&part) {
        return 0.0;
    }
    let mean = sum / all;
    let spread = (squares / all - mean * mean).max(0.0).sqrt();
    if spread < 1e-6 { 0.0 } else { (both / all - mean * part) / (spread * (part * (1.0 - part)).sqrt()) }
}

#[cfg(test)]
mod tests {
    include!("tests/subsync.rs");
}
