//! What the app was started with: a video to open, or a title to go on with.

use crate::util::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenRequest {
    File(String),
    Resume(String),
}

pub const RESUME: &str = "--resume";
pub const VIDEO_TYPES: [&str; 12] = [".mkv", ".mp4", ".m4v", ".webm", ".avi", ".mov", ".ts", ".m2ts", ".mpg", ".mpeg", ".wmv", ".flv"];
pub const SUBTITLE_TYPES: [&str; 5] = [".srt", ".ass", ".ssa", ".vtt", ".sub"];

impl OpenRequest {
    /// Windows, in the installer's file types and the taskbar's menu, starts the app with these.
    pub fn read(arguments: &[String]) -> Option<Self> {
        match arguments {
            [first, key, ..] if first == RESUME => Some(Self::Resume(key.clone())),
            _ => arguments.iter().find(|a| !a.starts_with('-')).filter(|a| !a.is_empty()).cloned().map(Self::File),
        }
    }
}

pub fn is_video(path: &str) -> bool {
    VIDEO_TYPES.contains(&extension(path).as_str())
}

pub fn is_subtitle(path: &str) -> bool {
    SUBTITLE_TYPES.contains(&extension(path).as_str())
}

/// One argument for a command line, as Windows splits it again.
pub fn quote(argument: &str) -> String {
    let mut result = String::from("\"");
    let mut slashes = 0;
    for c in argument.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        // Backslashes only need another in front of a quote.
        result += &"\\".repeat(if c == '"' { slashes * 2 + 1 } else { slashes });
        result.push(c);
        slashes = 0;
    }
    result + &"\\".repeat(slashes * 2) + "\""
}

#[cfg(test)]
mod tests {
    include!("tests/requests.rs");
}
