//! Plays with LibVLC, on this PC or on a Chromecast.
//!
//! LibVLC deadlocks if it is called back from one of its events, so those only pass on what they say.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::{c_char, c_int, c_uint, c_void};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use fernlight_core::models::SubtitleTrack;
use fernlight_core::player::Chapter;
use fernlight_core::storage::{Settings, log};
use fernlight_core::subsync::SAMPLE_RATE;
use fernlight_core::util::Locked;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows_core::{GUID, Interface};

use super::engine::*;
use crate::native::program_folder;

/// Anything that LibVLC only hands out the address of.
type Object = *mut c_void;

type EventCallback = unsafe extern "C" fn(*const Event, *mut c_void);
type LockCallback = unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> *mut c_void;
type UnlockCallback = unsafe extern "C" fn(*mut c_void, *mut c_void, *const *mut c_void);
type DisplayCallback = unsafe extern "C" fn(*mut c_void, *mut c_void);

#[repr(C)]
#[derive(Clone, Copy)]
pub union EventData {
    buffered: f32,
    renderer: Object,
}

#[repr(C)]
pub struct Event {
    kind: c_int,
    object: Object,
    data: EventData,
}

#[repr(C)]
pub struct TrackDescription {
    id: c_int,
    name: *mut c_char,
    next: *mut TrackDescription,
}

#[repr(C)]
pub struct ChapterDescription {
    start: i64,
    duration: i64,
    name: *mut c_char,
}

#[repr(C)]
pub struct MediaTrack {
    codec: u32,
    original: u32,
    id: c_int,
    kind: c_int,
    profile: c_int,
    level: c_int,
    video: *const MediaVideo,
    bitrate: c_uint,
    language: *mut c_char,
    description: *mut c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MediaVideo {
    height: c_uint,
    width: c_uint,
    sar: [c_uint; 2],
    rate: [c_uint; 2],
    orientation: c_int,
    projection: c_int,
    pose: [f32; 4],
}

#[repr(C)]
pub struct DiscovererDescription {
    name: *mut c_char,
    long_name: *mut c_char,
}

const BUFFERING: c_int = 0x103;
const PLAYING: c_int = 0x104;
const PAUSED: c_int = 0x105;
const END_REACHED: c_int = 0x109;
const ENCOUNTERED_ERROR: c_int = 0x10A;
const RENDERER_ADDED: c_int = 0x502;

const STATE_PAUSED: c_int = 4;
const TRACK_VIDEO: c_int = 1;
const SLAVE_SUBTITLE: c_int = 0;
const SLAVE_AUDIO: c_int = 1;
const RENDERS_VIDEO: c_int = 2;

library!(Api {
    fn libvlc_new(c_int, *const *const c_char) -> Object;
    fn libvlc_release(Object);
    fn libvlc_event_attach(Object, c_int, EventCallback, *mut c_void) -> c_int;
    fn libvlc_event_detach(Object, c_int, EventCallback, *mut c_void);
    fn libvlc_media_new_location(Object, *const c_char) -> Object;
    fn libvlc_media_release(Object);
    fn libvlc_media_add_option(Object, *const c_char);
    fn libvlc_media_slaves_add(Object, c_int, c_uint, *const c_char) -> c_int;
    fn libvlc_media_tracks_get(Object, *mut *mut *mut MediaTrack) -> c_uint;
    fn libvlc_media_tracks_release(*mut *mut MediaTrack, c_uint);
    fn libvlc_media_player_new(Object) -> Object;
    fn libvlc_media_player_release(Object);
    fn libvlc_media_player_set_media(Object, Object);
    fn libvlc_media_player_get_media(Object) -> Object;
    fn libvlc_media_player_event_manager(Object) -> Object;
    fn libvlc_media_player_is_playing(Object) -> c_int;
    fn libvlc_media_player_play(Object) -> c_int;
    fn libvlc_media_player_pause(Object);
    fn libvlc_media_player_stop(Object);
    fn libvlc_media_player_set_renderer(Object, Object) -> c_int;
    fn libvlc_media_player_get_length(Object) -> i64;
    fn libvlc_media_player_get_time(Object) -> i64;
    fn libvlc_media_player_set_time(Object, i64);
    fn libvlc_media_player_set_rate(Object, f32) -> c_int;
    fn libvlc_media_player_get_state(Object) -> c_int;
    fn libvlc_media_player_next_frame(Object);
    fn libvlc_media_player_add_slave(Object, c_int, *const c_char, bool) -> c_int;
    fn libvlc_media_player_get_full_chapter_descriptions(Object, c_int, *mut *mut *mut ChapterDescription) -> c_int;
    fn libvlc_chapter_descriptions_release(*mut *mut ChapterDescription, c_uint);
    fn libvlc_track_description_list_release(*mut TrackDescription);
    fn libvlc_video_set_callbacks(Object, LockCallback, Option<UnlockCallback>, Option<DisplayCallback>, *mut c_void);
    fn libvlc_video_set_format(Object, *const c_char, c_uint, c_uint, c_uint);
    fn libvlc_video_set_aspect_ratio(Object, *const c_char);
    fn libvlc_video_set_crop_geometry(Object, *const c_char);
    fn libvlc_video_get_spu(Object) -> c_int;
    fn libvlc_video_set_spu(Object, c_int) -> c_int;
    fn libvlc_video_get_spu_description(Object) -> *mut TrackDescription;
    fn libvlc_video_set_spu_delay(Object, i64) -> c_int;
    fn libvlc_audio_get_track(Object) -> c_int;
    fn libvlc_audio_set_track(Object, c_int) -> c_int;
    fn libvlc_audio_get_track_description(Object) -> *mut TrackDescription;
    fn libvlc_audio_set_delay(Object, i64) -> c_int;
    fn libvlc_audio_set_volume(Object, c_int) -> c_int;
    fn libvlc_renderer_item_hold(Object) -> Object;
    fn libvlc_renderer_item_release(Object);
    fn libvlc_renderer_item_name(Object) -> *const c_char;
    fn libvlc_renderer_item_flags(Object) -> c_int;
    fn libvlc_renderer_discoverer_new(Object, *const c_char) -> Object;
    fn libvlc_renderer_discoverer_release(Object);
    fn libvlc_renderer_discoverer_start(Object) -> c_int;
    fn libvlc_renderer_discoverer_stop(Object);
    fn libvlc_renderer_discoverer_event_manager(Object) -> Object;
    fn libvlc_renderer_discoverer_list_get(Object, *mut *mut *mut DiscovererDescription) -> usize;
    fn libvlc_renderer_discoverer_list_release(*mut *mut DiscovererDescription, usize);
});

/// The copy of LibVLC that comes with the app.
fn api() -> Result<&'static Api, String> {
    static LOADED: OnceLock<Result<Api, String>> = OnceLock::new();
    let folder = program_folder().join("libvlc").join("win-x64");
    LOADED.get_or_init(|| Api::load(&folder.join("libvlc.dll"))).as_ref().map_err(Clone::clone)
}

/// LibVLC, started with some options.
struct Library {
    api: &'static Api,
    vlc: Object,
}

// SAFETY: LibVLC allows calls from any thread.
unsafe impl Send for Library {}
unsafe impl Sync for Library {}

impl Library {
    fn new(options: &[&str]) -> Result<Arc<Self>, String> {
        let api = api()?;
        let texts: Vec<_> = options.iter().map(|o| c(o)).collect();
        let list: Vec<_> = texts.iter().map(|t| t.as_ptr()).collect();
        // SAFETY: LibVLC copies the options.
        let vlc = unsafe { (api.libvlc_new)(list.len() as c_int, list.as_ptr()) };
        if vlc.is_null() { Err("LibVLC could not start.".into()) } else { Ok(Arc::new(Self { api, vlc })) }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: nothing made by it is left.
        unsafe { (self.api.libvlc_release)(self.vlc) };
    }
}

/// What a player of LibVLC says, on one of its own threads.
#[derive(Clone, Copy)]
enum Said {
    Playing,
    Paused,
    Buffered(f32),
    Failed,
    Ended,
}

type Listener = Box<dyn Fn(Said) + Send + Sync>;

/// Memory that LibVLC draws into.
struct Canvas {
    frame: *mut u8,
    size: usize,
    shown: Box<dyn Fn(&[u8]) + Send + Sync>,
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: the memory came from a vector of this size.
        drop(unsafe { Vec::from_raw_parts(self.frame, self.size, self.size) });
    }
}

struct Player {
    library: Arc<Library>,
    player: Object,
    listener: Box<Listener>,
    canvas: Option<Box<Canvas>>,
}

// SAFETY: as for the library. The memory is only touched by LibVLC and what it calls.
unsafe impl Send for Player {}
unsafe impl Sync for Player {}

const HEARD: [c_int; 5] = [BUFFERING, PLAYING, PAUSED, END_REACHED, ENCOUNTERED_ERROR];

impl Player {
    fn new(library: Arc<Library>, listener: Listener) -> Result<Self, String> {
        let api = library.api;
        // SAFETY: the listener stays where it is until the player is gone.
        unsafe {
            let player = (api.libvlc_media_player_new)(library.vlc);
            if player.is_null() {
                return Err("LibVLC could not make a player.".into());
            }
            let listener = Box::new(listener);
            let events = (api.libvlc_media_player_event_manager)(player);
            for kind in HEARD {
                (api.libvlc_event_attach)(events, kind, heard, (&raw const *listener).cast_mut().cast());
            }
            Ok(Self { library, player, listener, canvas: None })
        }
    }

    fn api(&self) -> &'static Api {
        self.library.api
    }

    /// Draws into memory instead of on the screen, four bytes for each pixel.
    fn draw_into(&mut self, width: u32, height: u32, shown: impl Fn(&[u8]) + Send + Sync + 'static) {
        let mut frame = std::mem::ManuallyDrop::new(vec![0_u8; (width * height * 4) as usize].into_boxed_slice().into_vec());
        let canvas = self.canvas.insert(Box::new(Canvas { frame: frame.as_mut_ptr(), size: frame.len(), shown: Box::new(shown) }));
        // SAFETY: the canvas stays where it is until the player is gone.
        unsafe {
            (self.library.api.libvlc_video_set_format)(self.player, c"RV32".as_ptr(), width, height, width * 4);
            (self.library.api.libvlc_video_set_callbacks)(self.player, lock, None, Some(display), (&raw mut **canvas).cast());
        }
    }

    /// Opens an address and starts to play it.
    fn play(&self, url: &str, headers: &BTreeMap<String, String>, options: &[String], slaves: &[(c_int, &str)]) {
        let api = self.api();
        let mut options = options.to_vec();
        // The two that LibVLC can send.
        for (name, option) in [("User-Agent", "http-user-agent"), ("Referer", "http-referrer")] {
            if let Some((_, value)) = headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
                options.push(format!(":{option}={value}"));
            }
        }
        // SAFETY: LibVLC copies every text, and the player keeps the media for itself.
        unsafe {
            let media = (api.libvlc_media_new_location)(self.library.vlc, c(url).as_ptr());
            if media.is_null() {
                (self.listener)(Said::Failed);
                return;
            }
            for option in &options {
                (api.libvlc_media_add_option)(media, c(option).as_ptr());
            }
            for (kind, address) in slaves {
                (api.libvlc_media_slaves_add)(media, *kind, 4, c(address).as_ptr());
            }
            (api.libvlc_media_player_set_media)(self.player, media);
            (api.libvlc_media_player_play)(self.player);
            (api.libvlc_media_release)(media);
        }
    }

    /// Waits for the threads of LibVLC.
    fn stop(&self) {
        // SAFETY: the player lives.
        unsafe { (self.api().libvlc_media_player_stop)(self.player) };
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
        let api = self.api();
        // SAFETY: nothing calls back once the player has stopped and nobody listens.
        unsafe {
            let events = (api.libvlc_media_player_event_manager)(self.player);
            for kind in HEARD {
                (api.libvlc_event_detach)(events, kind, heard, (&raw const *self.listener).cast_mut().cast());
            }
            (api.libvlc_media_player_release)(self.player);
        }
    }
}

unsafe extern "C" fn heard(event: *const Event, listener: *mut c_void) {
    // SAFETY: LibVLC gives an event of the kind that was asked for, and the listener that was given to it.
    unsafe {
        let said = match (*event).kind {
            PLAYING => Said::Playing,
            PAUSED => Said::Paused,
            BUFFERING => Said::Buffered((*event).data.buffered),
            END_REACHED => Said::Ended,
            _ => Said::Failed,
        };
        (*listener.cast::<Listener>())(said);
    }
}

unsafe extern "C" fn lock(canvas: *mut c_void, planes: *mut *mut c_void) -> *mut c_void {
    // SAFETY: this is the canvas of the player that calls.
    unsafe { *planes = (*canvas.cast::<Canvas>()).frame.cast() };
    null_mut()
}

unsafe extern "C" fn display(canvas: *mut c_void, _: *mut c_void) {
    // SAFETY: as above, and LibVLC does not draw while it shows.
    unsafe {
        let canvas = &*canvas.cast::<Canvas>();
        let pixels = std::slice::from_raw_parts_mut(canvas.frame, canvas.size);
        // The fourth byte is unused by LibVLC, but means transparent to WinUI.
        for pixel in pixels.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        (canvas.shown)(pixels);
    }
}

// The engine

pub struct VlcEngine {
    player: Player,
    screen: Screen,
    start: Cell<i64>,
    buffered: Arc<AtomicU32>,
    has_picture: Cell<bool>,
    hardware_decoding: bool,
}

impl VlcEngine {
    pub fn new(size: (i32, i32), settings: &Settings, chromecast: Option<&Chromecast>, reporter: Reporter) -> Result<Self, String> {
        let screen = Screen::new(size).map_err(|e| e.message())?;
        let mut options =
            vec![format!("--winrt-d3dcontext=0x{:x}", screen.context.as_raw() as usize), format!("--winrt-swapchain=0x{:x}", screen.chain.as_raw() as usize)];
        options.extend(settings.subtitles.vlc_options());
        let library = Library::new(&options.iter().map(String::as_str).collect::<Vec<_>>())?;
        let buffered = Arc::new(AtomicU32::default());
        let player = Player::new(library, {
            let (buffered, reporter) = (buffered.clone(), reporter.clone());
            Box::new(move |said| match said {
                Said::Playing => reporter.send(Report::Playing(true)),
                Said::Paused => reporter.send(Report::Playing(false)),
                Said::Buffered(percent) => buffered.store(percent as u32, SeqCst),
                Said::Failed => reporter.send(Report::Failed),
                Said::Ended => reporter.send(Report::Ended),
            })
        })?;
        if let Some(chromecast) = chromecast {
            // SAFETY: the player keeps its own reference.
            unsafe { (player.api().libvlc_media_player_set_renderer)(player.player, chromecast.item) };
        }
        screen.set_size(size);
        reporter.send(Report::Picture(SwapChain(screen.chain.clone().into())));
        Ok(Self { player, screen, start: Cell::new(0), buffered, has_picture: Cell::new(false), hardware_decoding: settings.hardware_decoding })
    }

    fn call<T>(&self, function: impl FnOnce(&'static Api) -> unsafe extern "C" fn(Object) -> T) -> T {
        // SAFETY: the player lives, and these functions take nothing else.
        unsafe { function(self.player.api())(self.player.player) }
    }

    fn video(&self) -> Option<MediaVideo> {
        let api = self.player.api();
        let media = self.call(|a| a.libvlc_media_player_get_media);
        if media.is_null() {
            return None;
        }
        // SAFETY: LibVLC gives as many tracks as it says, and all of it is given back.
        unsafe {
            let mut tracks = null_mut();
            let count = (api.libvlc_media_tracks_get)(media, &mut tracks);
            let found = (0..count as usize).map(|at| &**tracks.add(at)).find(|t| t.kind == TRACK_VIDEO && !t.video.is_null()).map(|t| *t.video);
            if !tracks.is_null() {
                (api.libvlc_media_tracks_release)(tracks, count);
            }
            (api.libvlc_media_release)(media);
            found
        }
    }

    fn describe(&self, list: *mut TrackDescription, current: c_int) -> Vec<VideoTrack> {
        let mut tracks = Vec::new();
        let mut next = list;
        // SAFETY: this is a list that ends with nothing, and it is given back.
        unsafe {
            while !next.is_null() {
                let track = &*next;
                if track.id >= 0 {
                    tracks.push(VideoTrack {
                        id: track.id.into(),
                        name: text(track.name).unwrap_or_else(|| format!("Track {}", track.id)),
                        selected: track.id == current,
                    });
                }
                next = track.next;
            }
            if !list.is_null() {
                (self.player.api().libvlc_track_description_list_release)(list);
            }
        }
        tracks
    }
}

impl Engine for VlcEngine {
    fn is_mpv(&self) -> bool {
        false
    }

    /// LibVLC has no event for the first picture, so this goes by the time and the buffer.
    fn has_picture(&self) -> bool {
        let (time, start) = (self.time(), self.start.get());
        let shown = self.has_picture.get()
            || self.call(|a| a.libvlc_media_player_is_playing) != 0 && time > 0 && (time > start && !self.is_waiting() || time > start + 1500);
        self.has_picture.set(shown);
        shown
    }

    fn is_waiting(&self) -> bool {
        self.buffered.load(SeqCst) < 100
    }

    fn time(&self) -> i64 {
        self.call(|a| a.libvlc_media_player_get_time)
    }

    fn duration(&self) -> i64 {
        self.call(|a| a.libvlc_media_player_get_length)
    }

    fn shape(&self) -> Option<f64> {
        let video = self.video().filter(|v| v.width > 0 && v.height > 0)?;
        let pixel = if video.sar.contains(&0) { 1.0 } else { f64::from(video.sar[0]) / f64::from(video.sar[1]) };
        let shape = f64::from(video.width) / f64::from(video.height) * pixel;
        // Turned by a quarter, as phones record.
        Some(if video.orientation >= 4 { 1.0 / shape } else { shape })
    }

    fn frames_per_second(&self) -> f64 {
        self.video().filter(|v| !v.rate.contains(&0)).map_or(0.0, |v| f64::from(v.rate[0]) / f64::from(v.rate[1]))
    }

    fn set_speed(&self, speed: f64) {
        // SAFETY: the player lives. The same goes for all below.
        unsafe { (self.player.api().libvlc_media_player_set_rate)(self.player.player, speed as f32) };
    }

    fn audio_tracks(&self) -> Vec<VideoTrack> {
        let current = self.call(|a| a.libvlc_audio_get_track);
        self.describe(self.call(|a| a.libvlc_audio_get_track_description), current)
    }

    fn subtitle_tracks(&self) -> Vec<VideoTrack> {
        let current = self.call(|a| a.libvlc_video_get_spu);
        self.describe(self.call(|a| a.libvlc_video_get_spu_description), current)
    }

    fn chapters(&self) -> Vec<Chapter> {
        let api = self.player.api();
        // SAFETY: LibVLC gives as many chapters as it says, and all of it is given back.
        unsafe {
            let mut chapters = null_mut();
            let count = (api.libvlc_media_player_get_full_chapter_descriptions)(self.player.player, -1, &mut chapters);
            if count <= 0 || chapters.is_null() {
                return Vec::new();
            }
            let found = (0..count as usize)
                .map(|at| {
                    let chapter = &**chapters.add(at);
                    Chapter { start_ms: chapter.start, name: text(chapter.name).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Chapter {}", at + 1)) }
                })
                .collect();
            (api.libvlc_chapter_descriptions_release)(chapters, count as c_uint);
            found
        }
    }

    fn play(&self, request: &VideoRequest) {
        self.start.set(request.start_ms);
        self.buffered.store(0, SeqCst);
        self.has_picture.set(false);
        let mut options = vec![":network-caching=3000".to_owned(), format!(":avcodec-hw={}", if self.hardware_decoding { "d3d11va" } else { "none" })];
        if request.start_ms > 0 {
            options.push(format!(":start-time={}", request.start_ms / 1000));
        }
        for (name, languages) in [("audio-language", &request.audio_languages), ("sub-language", &request.subtitle_languages)] {
            if !languages.is_empty() {
                options.push(format!(":{name}={languages}"));
            }
        }
        for (name, track) in [("audio-track-id", request.audio_track), ("sub-track-id", request.subtitle_track)] {
            if let Some(id) = track.filter(|id| *id >= 0) {
                options.push(format!(":{name}={id}"));
            }
        }
        let mut slaves = Vec::new();
        if let Some(sound) = &request.sound_url {
            slaves.push((SLAVE_AUDIO, sound.as_str()));
        }
        if let Some(subtitle) = &request.addon_subtitle {
            slaves.push((SLAVE_SUBTITLE, subtitle.url.as_str()));
        }
        self.player.play(&request.url, &request.headers, &options, &slaves);
    }

    fn toggle_pause(&self) {
        self.call(|a| a.libvlc_media_player_pause);
    }

    fn seek(&self, milliseconds: i64) {
        // SAFETY: as above.
        unsafe { (self.player.api().libvlc_media_player_set_time)(self.player.player, milliseconds) };
        // While paused, LibVLC would keep showing the old picture.
        if self.call(|a| a.libvlc_media_player_get_state) == STATE_PAUSED {
            self.call(|a| a.libvlc_media_player_next_frame);
        }
    }

    fn set_volume(&self, percent: i32) {
        // SAFETY: as above.
        unsafe { (self.player.api().libvlc_audio_set_volume)(self.player.player, percent) };
    }

    fn select_audio(&self, id: i64) {
        // SAFETY: as above.
        unsafe { (self.player.api().libvlc_audio_set_track)(self.player.player, id as c_int) };
    }

    fn select_subtitle(&self, id: i64) {
        // SAFETY: as above.
        unsafe { (self.player.api().libvlc_video_set_spu)(self.player.player, id as c_int) };
    }

    fn add_subtitle(&self, subtitle: &SubtitleTrack) {
        // SAFETY: LibVLC copies the address.
        unsafe { (self.player.api().libvlc_media_player_add_slave)(self.player.player, SLAVE_SUBTITLE, c(&subtitle.url).as_ptr(), true) };
    }

    fn set_audio_delay(&self, milliseconds: i32) {
        // SAFETY: as above.
        unsafe { (self.player.api().libvlc_audio_set_delay)(self.player.player, i64::from(milliseconds) * 1000) };
    }

    fn set_subtitle_delay(&self, milliseconds: i32) {
        // SAFETY: as above.
        unsafe { (self.player.api().libvlc_video_set_spu_delay)(self.player.player, i64::from(milliseconds) * 1000) };
    }

    fn set_fit(&self, fit: PictureFit, width: f64, height: f64) {
        let window = c(&format!("{}:{}", width as i32, height as i32));
        let only = |wanted| if fit == wanted { window.as_ptr() } else { null() };
        // SAFETY: LibVLC copies the text, and takes nothing for its own choice.
        unsafe {
            (self.player.api().libvlc_video_set_crop_geometry)(self.player.player, only(PictureFit::Fill));
            (self.player.api().libvlc_video_set_aspect_ratio)(self.player.player, only(PictureFit::Stretch));
        }
    }

    fn resize(&self, width: i32, height: i32) {
        self.screen.set_size((width, height));
    }

    fn close(self: Box<Self>) -> JoinHandle<()> {
        // Stopping waits for LibVLC's threads, which could freeze the window on a stalled connection.
        let Self { player, screen, .. } = *self;
        std::thread::spawn(move || {
            drop(player);
            drop(screen);
        })
    }
}

// What LibVLC draws on

struct Screen {
    context: ID3D11DeviceContext,
    chain: IDXGISwapChain1,
    _device: ID3D11Device,
}

// SAFETY: these are only released on another thread, once LibVLC has stopped.
unsafe impl Send for Screen {}

impl Screen {
    fn new((width, height): (i32, i32)) -> windows_core::Result<Self> {
        let make = |driver: D3D_DRIVER_TYPE, flags| {
            let (mut device, mut context) = (None, None);
            // SAFETY: both places outlive the call.
            unsafe { D3D11CreateDevice(None, driver, Default::default(), flags, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context)) }?;
            device.zip(context).ok_or_else(windows_core::Error::empty)
        };
        let (device, context) = make(D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
            .or_else(|_| make(D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT))?;
        let description = DXGI_SWAP_CHAIN_DESC1 {
            Width: width as u32,
            Height: height as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            ..Default::default()
        };
        // SAFETY: the description outlives the call.
        let chain = unsafe {
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))?;
            factory.CreateSwapChainForComposition(&device, &description, None)?
        };
        if let Ok(dxgi) = device.cast::<IDXGIDevice1>() {
            // SAFETY: this only sets a number.
            unsafe { dxgi.SetMaximumFrameLatency(1) }.ok();
        }
        Ok(Self { context, chain, _device: device })
    }

    /// Tells LibVLC how large to draw.
    fn set_size(&self, (width, height): (i32, i32)) {
        const WIDTH: GUID = GUID::from_u128(0xf1b59347_1643_411a_ad6b_c780177a06b6);
        const HEIGHT: GUID = GUID::from_u128(0x6ea976a0_9d60_4bb7_a5a9_7dd1187fc9bd);
        for (name, value) in [(WIDTH, width), (HEIGHT, height)] {
            // SAFETY: the swap chain copies the number.
            unsafe { self.chain.SetPrivateData(&name, size_of::<i32>() as u32, (&raw const value).cast()) }.ok();
        }
    }
}

// Chromecasts

/// A Chromecast that shows video.
pub struct Chromecast {
    pub name: String,
    item: Object,
}

// SAFETY: an item only counts who holds it.
unsafe impl Send for Chromecast {}
unsafe impl Sync for Chromecast {}

impl Drop for Chromecast {
    fn drop(&mut self) {
        if let Ok(api) = api() {
            // SAFETY: this gives back the hold from when it was found.
            unsafe { (api.libvlc_renderer_item_release)(self.item) };
        }
    }
}

type Found = Box<dyn Fn(Chromecast) + Send + Sync>;

/// Looks for Chromecasts until it is dropped, which waits for LibVLC.
pub struct ChromecastSearch {
    library: Arc<Library>,
    searches: Vec<Object>,
    found: Box<Found>,
}

// SAFETY: as for the library.
unsafe impl Send for ChromecastSearch {}

impl ChromecastSearch {
    /// Says what it finds on a thread of LibVLC.
    pub fn new(found: impl Fn(Chromecast) + Send + Sync + 'static) -> Result<Self, String> {
        let library = Library::new(&[])?;
        let mut search = Self { library: library.clone(), searches: Vec::new(), found: Box::new(Box::new(found)) };
        let api = library.api;
        // SAFETY: LibVLC gives as many kinds as it says, and what is called stays where it is.
        unsafe {
            let mut kinds = null_mut();
            let count = (api.libvlc_renderer_discoverer_list_get)(library.vlc, &mut kinds);
            for at in 0..count {
                let discoverer = (api.libvlc_renderer_discoverer_new)(library.vlc, (**kinds.add(at)).name);
                if discoverer.is_null() {
                    continue;
                }
                let events = (api.libvlc_renderer_discoverer_event_manager)(discoverer);
                (api.libvlc_event_attach)(events, RENDERER_ADDED, found_renderer, (&raw const *search.found).cast_mut().cast());
                if (api.libvlc_renderer_discoverer_start)(discoverer) == 0 {
                    search.searches.push(discoverer);
                } else {
                    (api.libvlc_renderer_discoverer_release)(discoverer);
                }
            }
            if !kinds.is_null() {
                (api.libvlc_renderer_discoverer_list_release)(kinds, count);
            }
        }
        Ok(search)
    }
}

impl Drop for ChromecastSearch {
    fn drop(&mut self) {
        for search in &self.searches {
            // SAFETY: each was started above.
            unsafe {
                (self.library.api.libvlc_renderer_discoverer_stop)(*search);
                (self.library.api.libvlc_renderer_discoverer_release)(*search);
            }
        }
    }
}

unsafe extern "C" fn found_renderer(event: *const Event, found: *mut c_void) {
    let Ok(api) = api() else { return };
    // SAFETY: the event carries an item, which is held for as long as it is kept.
    unsafe {
        let item = (*event).data.renderer;
        if (api.libvlc_renderer_item_flags)(item) & RENDERS_VIDEO != 0 {
            let item = (api.libvlc_renderer_item_hold)(item);
            let name = text((api.libvlc_renderer_item_name)(item)).unwrap_or_else(|| "Chromecast".into());
            (*found.cast::<Found>())(Chromecast { name, item });
        }
    }
}

// Small pictures from any moment

/// Gets small pictures from any moment of a video, over a connection of its own. This always uses LibVLC, whichever engine
/// plays, because that can draw into memory.
pub struct PreviewMaker {
    url: String,
    headers: BTreeMap<String, String>,
    kept: Mutex<BTreeMap<i64, Arc<[u8]>>>,
    /// Only one picture is made at a time.
    player: Mutex<Option<(Player, Receiver<Option<Vec<u8>>>)>>,
    /// The moment that was asked for last. Others are not worth finishing.
    wanted: Mutex<i64>,
    closed: AtomicBool,
}

impl PreviewMaker {
    pub const WIDTH: u32 = 240;
    pub const HEIGHT: u32 = 136;
    const STEP_MS: i64 = 10_000;
    const MOST_KEPT: usize = 400;
    const LIMIT: Duration = Duration::from_secs(8);

    pub fn new(url: String, headers: BTreeMap<String, String>) -> Self {
        Self { url, headers, kept: Mutex::default(), player: Mutex::default(), wanted: Mutex::new(-1), closed: AtomicBool::new(false) }
    }

    /// Moments close to each other share a picture.
    pub fn step(milliseconds: i64) -> i64 {
        milliseconds / Self::STEP_MS * Self::STEP_MS
    }

    pub fn find(&self, milliseconds: i64) -> Option<Arc<[u8]>> {
        self.kept.hold().get(&Self::step(milliseconds)).cloned()
    }

    /// Nothing if there is none, or if another moment has been asked for since. This waits, so it does not belong on the
    /// thread of the windows.
    pub fn get(&self, milliseconds: i64) -> Option<Arc<[u8]>> {
        let step = Self::step(milliseconds);
        *self.wanted.hold() = step;
        let mut player = self.player.hold();
        if let Some(known) = self.find(step) {
            return Some(known);
        }
        let given_up = || self.closed.load(SeqCst) || *self.wanted.hold() != step;
        if given_up() {
            return None;
        }
        if player.is_none() {
            *player = Some(Self::start().map_err(log).ok()?);
        }
        let (vlc, pictures) = player.as_ref()?;
        while pictures.try_recv().is_ok() {}
        // Opening it again at the moment is exact. Jumping in a paused player shows older pictures first.
        let options = [":start-paused".into(), ":network-caching=300".into(), format!(":start-time={}", (step / 1000).max(1))];
        vlc.play(&self.url, &self.headers, &options, &[]);
        let until = Instant::now() + Self::LIMIT;
        let pixels = loop {
            match pictures.recv_timeout(Duration::from_millis(100)) {
                Ok(Some(pixels)) => break pixels,
                Err(RecvTimeoutError::Timeout) if !given_up() && Instant::now() < until => {}
                _ => return None,
            }
        };
        let picture = crate::picture::bitmap(&pixels, Self::WIDTH, Self::HEIGHT);
        let mut kept = self.kept.hold();
        if kept.len() >= Self::MOST_KEPT {
            kept.clear();
        }
        kept.insert(step, picture.clone());
        Some(picture)
    }

    fn start() -> Result<(Player, Receiver<Option<Vec<u8>>>), String> {
        let library =
            Library::new(&["--no-audio", "--no-spu", "--no-osd", "--input-fast-seek", "--avcodec-skiploopfilter=4", "--avcodec-hw=none", "--no-stats"])?;
        let (sender, pictures) = channel();
        let failed = sender.clone();
        let mut player = Player::new(
            library,
            Box::new(move |said| {
                if matches!(said, Said::Failed) {
                    failed.send(None).ok();
                }
            }),
        )?;
        player.draw_into(Self::WIDTH, Self::HEIGHT, move |pixels| {
            sender.send(Some(pixels.to_vec())).ok();
        });
        Ok((player, pictures))
    }

    /// Stops the work. What is left is dropped on another thread, because that can wait for a stalled connection.
    pub fn close(self: Arc<Self>) {
        self.closed.store(true, SeqCst);
        std::thread::spawn(move || drop(self.player.hold().take()));
    }
}

// A video without sound

/// Plays a small video without sound into memory.
pub struct SilentPlayer {
    _player: Player,
}

impl SilentPlayer {
    /// Starts at once. This can take a moment, and so can dropping it, so neither belongs on the thread of the windows.
    pub fn new(url: &str, width: u32, height: u32, start_ms: i64, shown: impl Fn(&[u8]) + Send + Sync + 'static) -> Result<Self, String> {
        static LIBRARY: Mutex<Option<Arc<Library>>> = Mutex::new(None);
        let library = {
            let mut kept = LIBRARY.hold();
            if kept.is_none() {
                *kept = Some(Library::new(&["--no-audio", "--no-spu", "--no-osd", "--no-stats", "--avcodec-hw=none"])?);
            }
            kept.clone().ok_or("LibVLC could not start.")?
        };
        let mut player = Player::new(library, Box::new(|_| {}))?;
        player.draw_into(width, height, shown);
        player.play(url, &BTreeMap::new(), &[":network-caching=500".into(), format!(":start-time={}", start_ms / 1000)], &[]);
        Ok(Self { _player: player })
    }
}

// Sound

/// One channel of sound at the rate that finding the delay of subtitles needs.
pub struct SoundSample {
    pub samples: Vec<i16>,
    pub start_ms: i64,
}

/// Reads some minutes of a video's sound, faster than it plays. Nothing if it has no sound, or if the connection is too slow
/// for the time limit. This waits for all of it.
pub fn read_sound(
    url: &str,
    headers: &BTreeMap<String, String>,
    start_ms: i64,
    length: Duration,
    folder: &Path,
    limit: Duration,
    given_up: &AtomicBool,
) -> Result<Option<SoundSample>, String> {
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let file: PathBuf = folder.join(format!("sound-{:016x}.raw", rand::random::<u64>()));
    let (sender, done) = channel();
    let player = Player::new(
        Library::new(&["--no-stats"])?,
        Box::new(move |said| {
            if matches!(said, Said::Ended | Said::Failed) {
                sender.send(()).ok();
            }
        }),
    )?;
    // LibVLC reads the path inside quotes, where a backslash and a quote need another backslash.
    let target = file.to_string_lossy().replace('\\', "\\\\").replace('\'', "\\'");
    let stop = start_ms + length.as_millis() as i64;
    let seconds = |milliseconds: i64| (milliseconds as f64 / 1000.0).to_string();
    // The picture has to be read as well and thrown away, because LibVLC only jumps well with it.
    let sound = format!("transcode{{acodec=s16l,channels=1,samplerate={SAMPLE_RATE}}}:std{{access=file,mux=dummy,dst=\"{target}\"}}");
    let options = [
        ":sout-video".into(),
        ":network-caching=1000".into(),
        format!(":start-time={}", seconds(start_ms)),
        format!(":stop-time={}", seconds(stop)),
        format!(":sout=#duplicate{{dst='{sound}',select=audio}}"),
    ];
    player.play(url, headers, &options, &[]);
    let until = Instant::now() + limit;
    let finished = loop {
        match done.recv_timeout(Duration::from_millis(100)) {
            Ok(()) => break true,
            Err(_) if given_up.load(SeqCst) || Instant::now() >= until => break false,
            Err(_) => {}
        }
    };
    drop(player); // Closes the file.
    let bytes = if finished { std::fs::read(&file).ok() } else { None };
    std::fs::remove_file(&file).ok();
    let samples: Vec<i16> = bytes.unwrap_or_default().chunks_exact(2).map(|pair| i16::from_le_bytes([pair[0], pair[1]])).collect();
    // It begins at a full picture before the start, but ends exactly, so the start follows from the length.
    let start_ms = stop - samples.len() as i64 * 1000 / SAMPLE_RATE as i64;
    Ok((!samples.is_empty()).then_some(SoundSample { samples, start_ms }))
}

