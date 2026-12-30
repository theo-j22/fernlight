//! What is kept on this PC: files, the library and the settings.

use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_repr::{Deserialize_repr, Serialize_repr};

use crate::home::HomeRow;
use crate::lists::WatchStatus;
use crate::models::*;
use crate::sources::{SourceMode, SourceOrder, SourceWish};
use crate::util::*;
use crate::window::WindowPlace;

/// Where problems go that the user need not hear about.
pub static LOG: OnceLock<Box<dyn Fn(&str) + Send + Sync>> = OnceLock::new();

pub fn log(problem: impl std::fmt::Display) {
    if let Some(log) = LOG.get() {
        log(&problem.to_string());
    }
}

/// One JSON file, written so that a crash part-way cannot lose the previous contents.
pub struct JsonFile<T> {
    path: PathBuf,
    kind: PhantomData<fn() -> T>,
}

impl<T: Serialize + DeserializeOwned + Default> JsonFile<T> {
    pub fn new(path: PathBuf) -> Self {
        Self { path, kind: PhantomData }
    }

    pub fn load(&self) -> T {
        let Ok(bytes) = std::fs::read(&self.path) else { return T::default() };
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        serde_json::from_slice(bytes).unwrap_or_else(|_| {
            // Keeps the unreadable file for recovery instead of overwriting it on the next save.
            std::fs::rename(&self.path, self.path.with_added_extension("unreadable")).ok();
            T::default()
        })
    }

    pub fn save(&self, value: &T) -> Result<()> {
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let temporary = self.path.with_added_extension("tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(value).map_err(|e| Error::new(e.to_string()))?)?;
        Ok(std::fs::rename(temporary, &self.path)?)
    }

    pub fn save_or_log(&self, value: &T) {
        if let Err(error) = self.save(value) {
            log(format!("{}: {error}", file_name(&self.path.to_string_lossy())));
        }
    }
}

/// Keeps something secret on this PC. The app encrypts it for the current Windows user.
pub trait Vault<T>: Send + Sync {
    fn load(&self) -> Option<T>;
    fn save(&self, value: Option<&T>) -> Result<()>;
}

pub type SharedVault<T> = Arc<dyn Vault<T>>;

/// Forgets everything when the app ends.
pub struct Memory<T>(pub Mutex<Option<T>>);

impl<T> Default for Memory<T> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T: Clone + Send> Vault<T> for Memory<T> {
    fn load(&self) -> Option<T> {
        self.0.hold().clone()
    }

    fn save(&self, value: Option<&T>) -> Result<()> {
        *self.0.hold() = value.cloned();
        Ok(())
    }
}

// The library

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct LibraryEntry {
    pub item: MediaItem,
    pub saved_at: Time,
    /// Which list it is in. None means that nobody has said, which counts as planned.
    pub status: Option<WatchStatus>,
    pub status_at: Option<Time>,
}

impl LibraryEntry {
    pub fn list(&self) -> WatchStatus {
        self.status.unwrap_or(WatchStatus::Planned)
    }
}

struct Library {
    file: JsonFile<Vec<LibraryEntry>>,
    entries: Vec<LibraryEntry>,
}

impl Library {
    fn open(folder: &Path) -> Self {
        let file = JsonFile::new(folder.join("library.json"));
        Self { entries: file.load(), file }
    }
}

pub struct LibraryStore {
    library: Mutex<Library>,
    pub changed: Event,
    /// The user saved (true) or removed (false) a title. Not raised for changes that came from an account.
    pub edited: Event<(LibraryEntry, bool)>,
}

impl LibraryStore {
    pub fn new(folder: &Path) -> Self {
        Self { library: Mutex::new(Library::open(folder)), changed: Event::default(), edited: Event::default() }
    }

    /// The latest first.
    pub fn entries(&self) -> Vec<LibraryEntry> {
        let mut entries = self.library.hold().entries.clone();
        entries.sort_by_key(|e| std::cmp::Reverse(e.saved_at));
        entries
    }

    /// Switches to the library in another folder.
    pub fn open(&self, folder: &Path) {
        *self.library.hold() = Library::open(folder);
        self.changed.raise(&());
    }

    pub fn find(&self, item: &MediaItem) -> Option<LibraryEntry> {
        let key = item.key();
        self.library.hold().entries.iter().find(|e| e.item.key() == key).cloned()
    }

    pub fn contains(&self, item: &MediaItem) -> bool {
        self.find(item).is_some()
    }

    /// Moves a title to a list, and saves it first if it is not in the library.
    pub fn set_status(&self, item: &MediaItem, status: WatchStatus, now: Time) {
        let entry = {
            let mut library = self.library.hold();
            let key = item.key();
            let index = library.entries.iter().position(|e| e.item.key() == key).unwrap_or_else(|| {
                library.entries.push(LibraryEntry { item: item.clone(), saved_at: now, ..LibraryEntry::default() });
                library.entries.len() - 1
            });
            let entry = &mut library.entries[index];
            if entry.status == Some(status) {
                return;
            }
            (entry.status, entry.status_at) = (Some(status), Some(now));
            let entry = entry.clone();
            library.file.save_or_log(&library.entries);
            entry
        };
        self.edited.raise(&(entry, true));
        self.changed.raise(&());
    }

    /// Adds or removes the title and returns whether it is now saved.
    pub fn toggle(&self, item: &MediaItem, now: Time) -> bool {
        let entry = LibraryEntry { item: item.clone(), saved_at: now, ..LibraryEntry::default() };
        let added = {
            let mut library = self.library.hold();
            let (key, before) = (item.key(), library.entries.len());
            library.entries.retain(|e| e.item.key() != key);
            let added = library.entries.len() == before;
            if added {
                library.entries.push(entry.clone());
            }
            library.file.save_or_log(&library.entries);
            added
        };
        self.edited.raise(&(entry, added));
        self.changed.raise(&());
        added
    }

    pub fn replace(&self, entries: Vec<LibraryEntry>) {
        {
            let mut library = self.library.hold();
            let entries = distinct_by(entries, |e| e.item.key()).into_iter().map(|e| {
                // An older app on another device sends no list, which must not undo the choice made here.
                match library.entries.iter().find(|o| o.status.is_some() && o.item.key() == e.item.key()) {
                    Some(here) if e.status.is_none() => LibraryEntry { status: here.status, status_at: here.status_at, ..e },
                    _ => e,
                }
            }).collect();
            library.entries = entries;
            library.file.save_or_log(&library.entries);
        }
        self.changed.raise(&());
    }
}

// Settings

/// How text subtitles are drawn. Styled (ASS) and picture subtitles keep their own look.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct SubtitleStyle {
    pub size_percent: i32,
    pub font: String,
    pub bold: bool,
    pub color: i32,
    /// How solid the text is. Zero would hide it, so the app offers 20 and up.
    pub opacity_percent: i32,
    pub outline_color: i32,
    pub outline_percent: i32,
    pub background_percent: i32,
    pub background_color: i32,
    /// How round the background is, in percent of the text size. Only mpv can draw this.
    pub corner_percent: i32,
    pub shadow: bool,
    pub shadow_percent: i32,
    pub raise: i32,
    /// Leaves out sound descriptions and speaker names. Only mpv can do this.
    pub hide_descriptions: bool,
}

impl Default for SubtitleStyle {
    fn default() -> Self {
        Self {
            size_percent: 100, font: String::new(), bold: false, color: 0xFFFFFF, opacity_percent: 100, outline_color: 0, outline_percent: 4,
            background_percent: 0, background_color: 0, corner_percent: 30, shadow: true, shadow_percent: 50, raise: 0, hide_descriptions: false,
        }
    }
}

/// With at most this many digits after the point, and none that say nothing.
pub(crate) fn short(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
    if text == "-0" { "0".into() } else { text.into() }
}

impl SubtitleStyle {
    fn alpha(percent: i32) -> i32 {
        (percent * 255 / 100).clamp(0, 255)
    }

    /// LibVLC reads these only when it starts.
    pub fn vlc_options(&self) -> Vec<String> {
        let outline = if self.outline_percent > 0 { Self::alpha(self.opacity_percent) } else { 0 };
        let mut options = vec![
            format!("--sub-text-scale={}", self.size_percent),
            format!("--freetype-color={}", self.color),
            format!("--freetype-opacity={}", Self::alpha(self.opacity_percent)),
            format!("--freetype-outline-color={}", self.outline_color),
            format!("--freetype-outline-thickness={}", self.outline_percent),
            format!("--freetype-outline-opacity={outline}"),
            format!("--freetype-background-opacity={}", Self::alpha(self.background_percent)),
            format!("--freetype-background-color={}", self.background_color),
            format!("--freetype-shadow-opacity={}", if self.shadow { Self::alpha(self.shadow_percent) } else { 0 }),
            format!("--sub-margin={}", self.raise),
            if self.bold { "--freetype-bold" } else { "--no-freetype-bold" }.into(),
        ];
        if !self.font.is_empty() {
            options.push(format!("--freetype-font={}", self.font));
        }
        options
    }

    /// The same look for mpv, which can change it while the video plays.
    pub fn mpv_options(&self) -> Vec<(&'static str, String)> {
        let boxed = self.background_percent > 0;
        let yes = |on: bool| if on { "yes" } else { "no" }.to_owned();
        let color = |percent: i32, color: i32| format!("#{:02X}{color:06X}", Self::alpha(percent));
        vec![
            ("sub-scale", short(self.size_percent as f64 / 100.0, 3)),
            ("sub-font", if self.font.is_empty() { "sans-serif".into() } else { self.font.clone() }),
            ("sub-bold", yes(self.bold)),
            ("sub-color", color(self.opacity_percent, self.color)),
            ("sub-outline-color", color(self.opacity_percent, self.outline_color)),
            // LibVLC counts in percent of the text size, mpv in units of which its text is 38 high.
            ("sub-outline-size", short(self.outline_percent as f64 * 0.38, 3)),
            ("sub-border-style", if boxed { "background-box" } else { "outline-and-shadow" }.into()),
            ("sub-back-color", if boxed { color(self.background_percent, self.background_color) } else { color(self.shadow_percent, 0) }),
            ("sub-shadow-offset", if boxed { "4" } else if self.shadow { "1.5" } else { "0" }.into()),
            ("sub-margin-y", (34 + self.raise).to_string()),
            ("sub-filter-sdh", yes(self.hide_descriptions)),
            ("sub-filter-sdh-harder", yes(self.hide_descriptions)),
        ]
    }
}

/// Whose driver makes small videos sharper. Only mpv can use it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize_repr, Deserialize_repr)]
#[repr(u8)]
pub enum Upscaling {
    #[default]
    Off,
    Nvidia,
    Intel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct Settings {
    /// "System", "Light", "Dark" or "Black".
    pub theme: String,
    pub hardware_decoding: bool,
    /// Play with mpv instead of LibVLC.
    pub use_mpv: bool,
    /// Mix surround sound down to two channels. Only mpv can do this.
    pub stereo: bool,
    /// Show the title and description when a video has been paused for a while.
    pub pause_info: bool,
    /// The speed while the mouse button is held on the picture. Zero turns this off.
    pub hold_speed: f64,
    pub audio_language: String,
    pub subtitle_language: String,
    pub volume: i32,
    /// Width of the mini player, which the user can drag.
    pub mini_width: i32,
    /// Width of the player window. Zero until the user has changed it.
    pub player_width: i32,
    pub subtitles: SubtitleStyle,
    pub poster_percent: i32,
    pub poster_corner: i32,
    pub hide_poster_text: bool,
    pub show_continue: bool,
    /// Large pictures of some titles on top of Home.
    pub show_slides: bool,
    /// A click in Continue watching asks for a source, instead of showing the details.
    pub continue_plays: bool,
    pub hide_unwatched: bool,
    /// Continue watching goes on with the next episode of a series.
    pub show_next: bool,
    /// Next episodes that the user has removed, by their keys.
    pub hidden_next: Vec<String>,
    pub home_rows: Vec<HomeRow>,
    /// The name of a colour. Empty means the one from Windows.
    pub accent: String,
    /// Closing the window leaves an icon next to the clock.
    pub close_to_tray: bool,
    /// The path of another player, and whether everything it can play should go there.
    pub other_player: String,
    pub use_other_player: bool,
    pub upscaling: Upscaling,
    /// Use HDR on a screen that has it turned on. Only mpv can do this.
    pub hdr: bool,
    /// MDBList's names of the rating sites to show, in order. Empty means all of them in the usual order.
    pub rating_sites: Vec<String>,
    /// Where the main window was, in pixels.
    pub window: Option<WindowPlace>,
    /// Skip intros and recaps without asking.
    pub auto_skip: bool,
    /// Offer the next episode while the credits run.
    pub offer_next: bool,
    /// Show a picture while pointing at the timeline.
    pub previews: bool,
    /// Hand surround sound to the receiver as it is. Only mpv can do this.
    pub passthrough: bool,
    /// Change the refresh rate of the screen to suit the video, in full screen.
    pub match_refresh_rate: bool,
    pub source_order: SourceOrder,
    /// How high the picture of a YouTube video may be, in pixels.
    #[serde(rename = "YouTubeHeight")]
    pub youtube_height: i32,
    /// Go on with what YouTube suggests when a video ends.
    #[serde(rename = "YouTubeAutoNext")]
    pub youtube_auto_next: bool,
    /// Play a video without sound while the mouse rests on its picture.
    #[serde(rename = "YouTubeHoverPlay")]
    pub youtube_hover_play: bool,
    /// Show YouTube on Home, in Continue watching and in the search, together with everything else.
    #[serde(rename = "UnifyYouTube")]
    pub unify_youtube: bool,
    /// Look up episodes that the add-on does not list yet.
    pub show_upcoming: bool,
    /// The tags chosen in the source list, by their keys.
    pub source_filters: Vec<String>,
    /// Look at GitHub once a day for a newer version.
    pub check_updates: bool,
    pub update_checked_at: Time,
    /// The version the user does not want to hear about again.
    pub update_ignored: String,
    /// Tell Windows about new episodes of followed series.
    pub notify_episodes: bool,
    /// Episodes that came out after this have not been announced.
    pub episodes_told_at: Time,
    /// Offer titles to continue in the menu of the taskbar icon.
    pub jump_list: bool,
    pub gamepad: bool,
    pub remember_searches: bool,
    pub searches: Vec<String>,
    pub source_mode: SourceMode,
    /// See [`SourceWish`].
    pub source_words: String,
    /// How long the last source of a title is used again. Zero turns this off.
    pub reuse_hours: i32,
    pub auto_next: bool,
    /// Get torrents from the connected debrid service when it has them ready.
    pub use_debrid: bool,
    /// Ask introdb.app where intros, recaps and credits are.
    pub skip_times: bool,
    /// Show what is new on the connected media servers.
    pub server_rows: bool,
    /// Where videos are saved. Empty means Fernlight's folder in the user's Videos.
    pub download_folder: String,
    /// The user knows that torrents show their IP address to others and upload to them.
    pub allow_torrents: bool,
    /// Ask which profile to use each time the app starts.
    pub ask_profile: bool,
    pub nuvio_key: String,
    pub own_server: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "System".into(), hardware_decoding: true, use_mpv: false, stereo: false, pause_info: true, hold_speed: 2.0, audio_language: String::new(),
            subtitle_language: String::new(), volume: 100, mini_width: 400, player_width: 0, subtitles: SubtitleStyle::default(), poster_percent: 100,
            poster_corner: 8, hide_poster_text: false, show_continue: true, show_slides: true, continue_plays: false, hide_unwatched: false, show_next: true,
            hidden_next: vec![], home_rows: vec![], accent: String::new(), close_to_tray: false, other_player: String::new(), use_other_player: false,
            upscaling: Upscaling::Off, hdr: true, rating_sites: vec![], window: None, auto_skip: false, offer_next: true, previews: true, passthrough: false,
            match_refresh_rate: false, source_order: SourceOrder::AddonOrder, youtube_height: 1080, youtube_auto_next: true, youtube_hover_play: true,
            unify_youtube: false, show_upcoming: true, source_filters: vec![], check_updates: true, update_checked_at: Time::default(),
            update_ignored: String::new(), notify_episodes: true, episodes_told_at: Time::default(), jump_list: true, gamepad: true, remember_searches: true,
            searches: vec![], source_mode: SourceMode::Ask, source_words: "1080p".into(), reuse_hours: 0, auto_next: false, use_debrid: true,
            skip_times: true, server_rows: true, download_folder: String::new(), allow_torrents: false, ask_profile: true, nuvio_key: String::new(),
            own_server: String::new(),
        }
    }
}

impl Settings {
    pub fn wish(&self, like: Option<StreamSource>) -> SourceWish {
        SourceWish { mode: self.source_mode, words: self.source_words.clone(), allow_torrents: self.allow_torrents, like }
    }
}

pub struct SettingsStore {
    file: JsonFile<Settings>,
    current: Mutex<Arc<Settings>>,
    pub changed: Event,
}

impl SettingsStore {
    const MOST_SEARCHES: usize = 10;

    pub fn new(folder: &Path) -> Self {
        let file = JsonFile::new(folder.join("settings.json"));
        Self { current: Mutex::new(Arc::new(file.load())), file, changed: Event::default() }
    }

    pub fn get(&self) -> Arc<Settings> {
        self.current.hold().clone()
    }

    pub fn update(&self, change: impl FnOnce(&mut Settings)) {
        {
            let mut current = self.current.hold();
            let mut next = (**current).clone();
            change(&mut next);
            if next == **current {
                return;
            }
            self.file.save_or_log(&next);
            *current = Arc::new(next);
        }
        self.changed.raise(&());
    }

    /// Puts a search on top of the list, once.
    pub fn add_search(&self, query: &str) {
        self.update(|s| {
            if s.remember_searches {
                s.searches.retain(|q| q.to_lowercase() != query.to_lowercase());
                s.searches.insert(0, query.into());
                s.searches.truncate(Self::MOST_SEARCHES);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    include!("tests/storage.rs");
}
