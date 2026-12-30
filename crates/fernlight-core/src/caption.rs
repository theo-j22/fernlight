//! Draws a text subtitle on a background with round corners, as ASS events on a screen that is 720 high. mpv's own
//! background is always square.

use std::sync::OnceLock;

use regex::Regex;

use crate::storage::SubtitleStyle;

pub const HEIGHT: i32 = 720;
const PADDING: f64 = 0.35;

#[derive(Debug, Clone, PartialEq)]
pub struct Caption {
    look: String,
    lines: usize,
    /// 0 is left or bottom, 1 the middle, 2 right or top.
    column: usize,
    row: usize,
    x: f64,
    y: f64,
    size: f64,
    middle: f64,
    style: SubtitleStyle,
}

impl Caption {
    /// Text is a subtitle in ASS form. Raised makes room for the player's controls, like mpv's sub-pos at 80.
    pub fn new(style: &SubtitleStyle, text: &str, width: i32, raised: bool) -> Self {
        static PLACEMENT: OnceLock<Regex> = OnceLock::new();
        static POSITION: OnceLock<Regex> = OnceLock::new();
        let placement = PLACEMENT.get_or_init(|| Regex::new(r"\\an([1-9])").unwrap());
        let position = POSITION.get_or_init(|| Regex::new(r"\\an[1-9]|\\(pos|move|org)\([^)]*\)").unwrap());
        let size = 38.0 * f64::from(style.size_percent) / 100.0;
        let place = placement.captures(text).and_then(|c| c[1].parse::<usize>().ok()).map_or(1, |p| p - 1);
        let (column, row) = (place % 3, place / 3);
        let text = position.replace_all(text, "").replace('\r', "");
        let text = text.trim_matches('\n').replace('\n', "\\N");
        let (width, height, margin) = (f64::from(width), f64::from(HEIGHT), f64::from(34 + style.raise));
        let raised = if raised { height / 5.0 } else { 0.0 };
        let font = if style.font.is_empty() { "sans-serif" } else { &style.font };
        let opacity = opacity(style.opacity_percent);
        Self {
            look: format!(
                "\\q0\\fn{font}\\fs{}\\b{}\\bord{}\\shad0\\1c{}\\3c{}\\1a&H{opacity}&\\3a&H{opacity}&}}{text}", number(size), i32::from(style.bold),
                number(f64::from(style.outline_percent) * 0.38), colour(style.color), colour(style.outline_color)),
            lines: text.split("\\N").count(),
            x: match column { 0 => 40.0, 1 => width / 2.0, _ => width - 40.0 },
            y: match row { 0 => height - margin - raised, 1 => height / 2.0, _ => margin },
            middle: width / 2.0,
            column, row, size, style: style.clone(),
        }
    }

    /// Whether subtitles of this kind can be drawn here. Styled and picture subtitles keep their own look.
    pub fn suits(style: &SubtitleStyle, codec: Option<&str>) -> bool {
        style.background_percent > 0 && style.corner_percent > 0 && matches!(codec, Some("subrip" | "srt" | "webvtt" | "mov_text" | "text"))
    }

    /// The text alone in the middle of the screen, to be measured. Text is drawn in tiles, so what mpv measures starts at the
    /// text but ends up to a tile after it. Text in the middle is as wide on the right as on the left, wherever it is shown later.
    pub fn to_measure(&self) -> String {
        self.placed(1, self.middle)
    }

    fn placed(&self, column: usize, x: f64) -> String {
        format!("{{\\an{}\\pos({},{}){}", self.row * 3 + column + 1, number(x), number(self.y), self.look)
    }

    /// The text on its background. Left, top and bottom are where the measured text is.
    pub fn with_background(&self, left: f64, top: f64, bottom: f64) -> String {
        let size = self.size;
        let width = 2.0 * (self.middle - left);
        let left = match self.column { 0 => self.x, 1 => left, _ => self.x - width };
        // A line is as high as the text size, whatever letters it has, so the background does not change with them.
        let height = (self.lines as f64).max(((bottom - top) / size + 0.1).round_ties_even()) * size;
        let (x, w, h) = (left - PADDING * size, width + 2.0 * PADDING * size, height + 0.2 * size);
        let y = match self.row { 0 => self.y - height, 1 => self.y - height / 2.0, _ => self.y } - 0.1 * size;
        let r = (f64::from(self.style.corner_percent) / 100.0 * size).min(w.min(h) / 2.0);
        let k = r * 0.4477; // Where the control points of a quarter circle are.
        let [r_, k_, w_, h_, wr, wk, hr, hk] = [r, k, w, h, w - r, w - k, h - r, h - k].map(number);
        format!(
            "{{\\an7\\pos({},{})\\bord0\\shad0\\1c{}\\1a&H{}&\\p1}}m {r_} 0 l {wr} 0 b {wk} 0 {w_} {k_} {w_} {r_} l {w_} {hr} b {w_} {hk} {wk} {h_} {wr} {h_} \
             l {r_} {h_} b {k_} {h_} 0 {hk} 0 {hr} l 0 {r_} b 0 {k_} {k_} 0 {r_} 0{{\\p0}}\n{}",
            number(x), number(y), colour(self.style.background_color), opacity(self.style.background_percent), self.placed(self.column, self.x))
    }
}

/// ASS counts how see-through something is.
fn opacity(percent: i32) -> String {
    format!("{:02X}", 255 - percent * 255 / 100)
}

/// It writes colours as blue, green, red.
fn colour(rgb: i32) -> String {
    format!("&H{:06X}&", (rgb & 0xFF) << 16 | rgb & 0xFF00 | rgb >> 16 & 0xFF)
}

fn number(value: f64) -> String {
    let text = format!("{value:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.into() }
}

#[cfg(test)]
mod tests {
    include!("tests/caption.rs");
}
