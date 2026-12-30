//! Plays with mpv, whose library comes with the app or from the user.
//!
//! mpv draws into its own swap chain, which the surface shows. Every request is sent without waiting for the answer, and one
//! thread listens for events, so a stalled connection cannot freeze the window.

use std::ffi::{c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use fernlight_core::caption::{self, Caption};
use fernlight_core::models::SubtitleTrack;
use fernlight_core::player::{Chapter, HdrScreen, MpvTrack};
use fernlight_core::storage::{Settings, SubtitleStyle, Upscaling, log};
use fernlight_core::util::Locked;
use windows_core::{IUnknown, Interface};

use super::engine::*;
use crate::native::{program_folder, saves_energy};
use crate::services::DATA_FOLDER;

fn places() -> [PathBuf; 2] {
    [program_folder(), DATA_FOLDER.clone()].map(|f| f.join("mpv").join("libmpv-2.dll"))
}

pub fn find() -> Option<PathBuf> {
    places().into_iter().find(|p| p.is_file())
}

/// Copies a library the user has chosen to where the app looks for it.
pub fn install(library: &Path) -> std::io::Result<()> {
    let [_, to] = places();
    std::fs::create_dir_all(to.parent().unwrap_or(&to))?;
    std::fs::copy(library, to).map(drop)
}

type Mpv = *mut c_void;

#[repr(C)]
pub struct Event {
    id: c_int,
    error: c_int,
    reply: u64,
    data: *mut c_void,
}

#[repr(C)]
struct Property {
    name: *const c_char,
    format: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
union NodeValue {
    list: *mut NodeList,
    double: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Node {
    value: NodeValue,
    format: c_int,
}

#[repr(C)]
struct NodeList {
    count: c_int,
    values: *mut Node,
    keys: *mut *mut c_char,
}

library!(Api {
    fn mpv_create() -> Mpv;
    fn mpv_initialize(Mpv) -> c_int;
    fn mpv_terminate_destroy(Mpv);
    fn mpv_wakeup(Mpv);
    fn mpv_wait_event(Mpv, f64) -> *mut Event;
    fn mpv_error_string(c_int) -> *const c_char;
    fn mpv_set_option_string(Mpv, *const c_char, *const c_char) -> c_int;
    fn mpv_set_property_async(Mpv, u64, *const c_char, c_int, *mut c_void) -> c_int;
    fn mpv_command_async(Mpv, u64, *const *const c_char) -> c_int;
    fn mpv_command_ret(Mpv, *const *const c_char, *mut Node) -> c_int;
    fn mpv_observe_property(Mpv, u64, *const c_char, c_int) -> c_int;
    fn mpv_get_property(Mpv, *const c_char, c_int, *mut c_void) -> c_int;
    fn mpv_free(*mut c_void);
    fn mpv_free_node_contents(*mut Node);
});

const FORMAT_STRING: c_int = 1;
const FORMAT_FLAG: c_int = 3;
const FORMAT_INT64: c_int = 4;
const FORMAT_DOUBLE: c_int = 5;
const FORMAT_MAP: c_int = 8;

const SHUTDOWN: c_int = 1;
const END_FILE: c_int = 7;
const FILE_LOADED: c_int = 8;
const VIDEO_RECONFIG: c_int = 17;
const PLAYBACK_RESTART: c_int = 21;
const PROPERTY_CHANGE: c_int = 22;

const END_OF_FILE: c_int = 0;
const ENDED_WITH_ERROR: c_int = 4;

fn api() -> Result<&'static Api, String> {
    static LOADED: Mutex<Option<&'static Api>> = Mutex::new(None);
    let mut loaded = LOADED.hold();
    if let Some(api) = *loaded {
        return Ok(api);
    }
    let path = find().ok_or("There is no libmpv-2.dll")?;
    Ok(*loaded.insert(Box::leak(Box::new(Api::load(&path)?))))
}

/// A number that one thread writes and another reads.
#[derive(Default)]
struct Number(AtomicU64);

impl Number {
    fn set(&self, value: f64) {
        self.0.store(value.to_bits(), Relaxed);
    }

    fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Relaxed))
    }

    fn milliseconds(&self) -> i64 {
        (self.get() * 1000.0) as i64
    }
}

struct Shared {
    api: &'static Api,
    mpv: Mpv,
    closing: AtomicBool,
    has_picture: AtomicBool,
    waiting: AtomicBool,
    paused: AtomicBool,
    loaded: AtomicBool,
    // Seconds, written by the thread that listens.
    time: Number,
    duration: Number,
    buffered: Number,
    // Pixels, already corrected for the shape of a pixel.
    width: Number,
    height: Number,
    rate: Number,
    tracks: Mutex<Vec<MpvTrack>>,
    chapters: Mutex<Vec<Chapter>>,
    /// The subtitle on a round background. The thread that listens draws it when something about it has changed.
    caption_changed: AtomicBool,
    raised: AtomicBool,
    style: Mutex<SubtitleStyle>,
    /// The screen comes from the player, and how the video stores brightness from the thread that listens.
    hdr: Mutex<(Option<HdrScreen>, Option<String>)>,
    shows_hdr: AtomicBool,
    upscaling: Upscaling,
    reporter: Reporter,
}

// SAFETY: mpv allows calls from any thread, and is only ended by the last one to use it.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Shared {
    fn describe(&self, error: c_int) -> String {
        // SAFETY: mpv gives a constant text.
        unsafe { text((self.api.mpv_error_string)(error)) }.unwrap_or_default()
    }

    fn check(&self, result: c_int, what: &str) {
        if result < 0 {
            log(format!("mpv did not accept {what}: {}", self.describe(result)));
        }
    }

    fn set(&self, name: &str, value: &str) {
        if self.closing.load(SeqCst) {
            return;
        }
        let (name_text, value) = (c(name), c(value));
        let mut address = value.as_ptr();
        // SAFETY: mpv copies the texts before it returns.
        let result = unsafe { (self.api.mpv_set_property_async)(self.mpv, 0, name_text.as_ptr(), FORMAT_STRING, (&raw mut address).cast()) };
        self.check(result, name);
    }

    fn set_number(&self, name: &str, value: f64) {
        self.set(name, &number(value));
    }

    fn command(&self, arguments: &[&str]) {
        if self.closing.load(SeqCst) {
            return;
        }
        let texts: Vec<_> = arguments.iter().map(|a| c(a)).collect();
        let list: Vec<_> = texts.iter().map(|t| t.as_ptr()).chain([null()]).collect();
        // SAFETY: as above.
        let result = unsafe { (self.api.mpv_command_async)(self.mpv, 0, list.as_ptr()) };
        self.check(result, arguments[0]);
    }

    fn use_hdr(&self, change: impl FnOnce(&mut (Option<HdrScreen>, Option<String>))) {
        let mut hdr = self.hdr.hold();
        let before = HdrScreen::mpv_options(hdr.0, hdr.1.as_deref());
        change(&mut hdr);
        let options = HdrScreen::mpv_options(hdr.0, hdr.1.as_deref());
        if options != before {
            for (name, value) in &options {
                self.set(name, value);
            }
        }
    }

    fn redraw_caption(&self) {
        self.caption_changed.store(true, SeqCst);
        if !self.closing.load(SeqCst) {
            // SAFETY: mpv lives until the closing.
            unsafe { (self.api.mpv_wakeup)(self.mpv) };
        }
    }
}

fn number(value: f64) -> String {
    ((value * 1000.0).round() / 1000.0).to_string()
}

pub struct MpvEngine {
    shared: Arc<Shared>,
    listener: JoinHandle<()>,
}

impl MpvEngine {
    pub fn new(size: (i32, i32), settings: &Settings, reporter: Reporter) -> Result<Self, String> {
        let api = api()?;
        // SAFETY: the functions are used as their headers say.
        let mpv = unsafe { (api.mpv_create)() };
        if mpv.is_null() {
            return Err("mpv could not be created.".into());
        }
        let shared = Arc::new(Shared {
            api,
            mpv,
            closing: AtomicBool::new(false),
            has_picture: AtomicBool::new(false),
            waiting: AtomicBool::new(true),
            paused: AtomicBool::new(false),
            loaded: AtomicBool::new(false),
            time: Number::default(),
            duration: Number::default(),
            buffered: Number::default(),
            width: Number::default(),
            height: Number::default(),
            rate: Number::default(),
            tracks: Mutex::default(),
            chapters: Mutex::default(),
            caption_changed: AtomicBool::new(false),
            raised: AtomicBool::new(false),
            style: Mutex::new(settings.subtitles.clone()),
            hdr: Mutex::default(),
            shows_hdr: AtomicBool::new(false),
            upscaling: if saves_energy() { Upscaling::Off } else { settings.upscaling },
            reporter,
        });

        let composition = format!("{}x{}", size.0, size.1);
        let mut options: Vec<(&str, String)> = [
            ("vo", "gpu-next"),
            ("gpu-api", "d3d11"),
            ("gpu-context", "d3d11"),
            ("d3d11-output-mode", "composition"),
            ("d3d11-composition-size", &composition),
            ("hwdec", if settings.hardware_decoding { "auto-safe" } else { "no" }),
            ("audio-channels", if settings.stereo { "stereo" } else { "auto-safe" }),
            ("volume-max", "200"),
            ("idle", "yes"),
            ("osd-level", "0"),
            ("ytdl", "no"),
            ("sub-auto", "no"),
            ("audio-client-name", "Fernlight"),
        ]
        .map(|(name, value)| (name, value.to_owned()))
        .into();
        // The receiver decodes these itself, which only works if nothing else uses the sound output.
        if settings.passthrough && !settings.stereo {
            options.extend([("audio-spdif", "ac3,eac3,dts-hd,truehd".to_owned()), ("audio-exclusive", "yes".to_owned())]);
        }
        options.extend(settings.subtitles.mpv_options());
        for (name, value) in &options {
            let (key, text) = (c(name), c(value));
            // SAFETY: mpv copies both texts.
            let result = unsafe { (api.mpv_set_option_string)(mpv, key.as_ptr(), text.as_ptr()) };
            // A build without scripts has no such option, and nothing to turn off.
            if *name != "ytdl" {
                shared.check(result, name);
            }
        }
        // SAFETY: as above.
        let started = unsafe { (api.mpv_initialize)(mpv) };
        if started < 0 {
            let problem = format!("mpv could not start: {}", shared.describe(started));
            // SAFETY: nobody else knows this mpv yet.
            unsafe { (api.mpv_terminate_destroy)(mpv) };
            return Err(problem);
        }

        let watch = |names: &[&str], format| {
            for name in names {
                // SAFETY: mpv copies the name.
                unsafe { (api.mpv_observe_property)(mpv, 0, c(name).as_ptr(), format) };
            }
        };
        watch(
            &["time-pos", "duration", "demuxer-cache-time", "dwidth", "dheight", "osd-width", "osd-height", "video-params/h", "container-fps"],
            FORMAT_DOUBLE,
        );
        watch(&["pause", "paused-for-cache"], FORMAT_FLAG);
        watch(
            &["track-list", "chapter-list", "sub-text", "current-tracks/sub/codec", "video-out-params/gamma", "video-target-params/gamma"],
            FORMAT_STRING,
        );
        let listener = {
            let shared = shared.clone();
            std::thread::Builder::new().name("mpv events".into()).spawn(move || Listener::new(shared).run()).map_err(|e| e.to_string())?
        };
        Ok(Self { shared, listener })
    }

    fn tracks(&self, wanted: impl Fn(&MpvTrack) -> bool) -> Vec<VideoTrack> {
        let tracks = self.shared.tracks.hold();
        tracks.iter().filter(|t| wanted(t)).map(|t| VideoTrack { id: t.id, name: t.name.clone(), selected: t.selected }).collect()
    }
}

fn track(id: Option<i64>) -> String {
    match id {
        None => "auto".into(),
        Some(OFF) => "no".into(),
        Some(id) => id.to_string(),
    }
}

impl Engine for MpvEngine {
    fn is_mpv(&self) -> bool {
        true
    }

    fn has_picture(&self) -> bool {
        self.shared.has_picture.load(SeqCst)
    }

    fn is_waiting(&self) -> bool {
        self.shared.waiting.load(SeqCst)
    }

    fn time(&self) -> i64 {
        self.shared.time.milliseconds()
    }

    fn duration(&self) -> i64 {
        self.shared.duration.milliseconds()
    }

    fn buffered_until(&self) -> Option<i64> {
        Some(self.shared.buffered.milliseconds()).filter(|b| *b > 0)
    }

    fn shape(&self) -> Option<f64> {
        let (width, height) = (self.shared.width.get(), self.shared.height.get());
        (width > 0.0 && height > 0.0).then(|| width / height)
    }

    fn frames_per_second(&self) -> f64 {
        self.shared.rate.get()
    }

    fn shows_hdr(&self) -> bool {
        self.shared.shows_hdr.load(SeqCst)
    }

    fn set_screen(&self, screen: Option<HdrScreen>) {
        self.shared.use_hdr(|hdr| hdr.0 = screen);
    }

    fn set_speed(&self, speed: f64) {
        self.shared.set_number("speed", speed);
    }

    fn audio_tracks(&self) -> Vec<VideoTrack> {
        self.tracks(|t| t.is_audio)
    }

    fn subtitle_tracks(&self) -> Vec<VideoTrack> {
        self.tracks(|t| !t.is_audio && !t.is_external)
    }

    fn chapters(&self) -> Vec<Chapter> {
        self.shared.chapters.hold().clone()
    }

    fn play(&self, request: &VideoRequest) {
        let mpv = &self.shared;
        mpv.has_picture.store(false, SeqCst);
        mpv.waiting.store(true, SeqCst);
        mpv.loaded.store(false, SeqCst);
        mpv.set_number("start", request.start_ms as f64 / 1000.0);
        mpv.set("alang", &request.audio_languages.replace(' ', ""));
        mpv.set("slang", &request.subtitle_languages.replace(' ', ""));
        mpv.set("aid", &track(request.audio_track));
        mpv.set("sid", &track(request.subtitle_track));
        for (list, address) in [("sub-files", request.addon_subtitle.as_ref().map(|s| &s.url)), ("audio-files", request.sound_url.as_ref())] {
            mpv.command(&["change-list", list, "clr", ""]);
            if let Some(address) = address {
                mpv.command(&["change-list", list, "append", address]);
            }
        }
        mpv.command(&["change-list", "http-header-fields", "clr", ""]);
        for (name, value) in &request.headers {
            if name.eq_ignore_ascii_case("User-Agent") {
                mpv.set("user-agent", value);
            } else if name.eq_ignore_ascii_case("Referer") {
                mpv.set("referrer", value);
            } else {
                mpv.command(&["change-list", "http-header-fields", "append", &format!("{name}: {value}")]);
            }
        }
        // A torrent is handed over by this PC, and may need long to find a part.
        let here = matches!(fernlight_core::util::host(&request.url).as_str(), "127.0.0.1" | "localhost" | "[::1]");
        mpv.set("network-timeout", if here { "600" } else { "60" });
        mpv.command(&["loadfile", &request.url]);
    }

    fn toggle_pause(&self) {
        self.shared.command(&["cycle", "pause"]);
    }

    fn seek(&self, milliseconds: i64) {
        self.shared.command(&["seek", &number(milliseconds as f64 / 1000.0), "absolute"]);
    }

    fn set_volume(&self, percent: i32) {
        self.shared.set("volume", &percent.to_string());
    }

    fn select_audio(&self, id: i64) {
        self.shared.set("aid", &track(Some(id)));
    }

    fn select_subtitle(&self, id: i64) {
        self.shared.set("sid", &track(Some(id)));
    }

    fn add_subtitle(&self, subtitle: &SubtitleTrack) {
        self.shared.command(&["sub-add", &subtitle.url, "cached"]);
    }

    fn set_audio_delay(&self, milliseconds: i32) {
        self.shared.set_number("audio-delay", f64::from(milliseconds) / 1000.0);
    }

    fn set_subtitle_delay(&self, milliseconds: i32) {
        self.shared.set_number("sub-delay", f64::from(milliseconds) / 1000.0);
    }

    fn set_fit(&self, fit: PictureFit, _: f64, _: f64) {
        self.shared.set("keepaspect", if fit == PictureFit::Stretch { "no" } else { "yes" });
        self.shared.set("panscan", if fit == PictureFit::Fill { "1" } else { "0" });
    }

    fn try_set_style(&self, style: &SubtitleStyle) -> bool {
        for (name, value) in style.mpv_options() {
            self.shared.set(name, &value);
        }
        *self.shared.style.hold() = style.clone();
        self.shared.redraw_caption();
        true
    }

    fn make_room(&self, room: bool) {
        self.shared.set("sub-pos", if room { "80" } else { "100" });
        self.shared.raised.store(room, SeqCst);
        self.shared.redraw_caption();
    }

    fn resize(&self, width: i32, height: i32) {
        self.shared.set("d3d11-composition-size", &format!("{width}x{height}"));
    }

    fn close(self: Box<Self>) -> JoinHandle<()> {
        // The wake-up comes first, because the thread ends mpv as soon as it sees the other.
        // SAFETY: mpv lives until the thread has seen that this is closing.
        unsafe { (self.shared.api.mpv_wakeup)(self.shared.mpv) };
        self.shared.closing.store(true, SeqCst);
        self.listener
    }
}

/// The thread that hears what mpv says, which is also the one that ends it.
struct Listener {
    shared: Arc<Shared>,
    source_height: f64,
    scale: i32,
    screen: (f64, f64),
    codec: Option<String>,
    draws_caption: bool,
}

impl Listener {
    fn new(shared: Arc<Shared>) -> Self {
        Self { shared, source_height: 0.0, scale: 1, screen: (0.0, 0.0), codec: None, draws_caption: false }
    }

    fn run(mut self) {
        let shared = self.shared.clone();
        while !shared.closing.load(SeqCst) {
            // The limit is for a wake-up that came just before the closing was marked.
            // SAFETY: an event is valid until the next is asked for.
            let event = unsafe { &*(shared.api.mpv_wait_event)(shared.mpv, 0.5) };
            if event.id == SHUTDOWN {
                break;
            }
            self.handle(event);
            if shared.caption_changed.load(SeqCst) && !shared.closing.load(SeqCst) {
                self.draw_caption();
            }
        }
        // The player may still send requests.
        while !shared.closing.load(SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
        // SAFETY: nobody uses mpv once it is marked as closing.
        unsafe { (shared.api.mpv_terminate_destroy)(shared.mpv) };
    }

    fn handle(&mut self, event: &Event) {
        let shared = self.shared.clone();
        match event.id {
            FILE_LOADED => {
                shared.loaded.store(true, SeqCst);
                shared.reporter.send(Report::Playing(!shared.paused.load(SeqCst)));
            }
            VIDEO_RECONFIG | PLAYBACK_RESTART => {
                self.show_swap_chain();
                if event.id == PLAYBACK_RESTART {
                    shared.has_picture.store(true, SeqCst);
                    shared.waiting.store(false, SeqCst);
                }
            }
            END_FILE => {
                // SAFETY: this event has this data.
                let end = unsafe { &*event.data.cast::<EndFile>() };
                if end.reason == END_OF_FILE {
                    shared.reporter.send(Report::Ended);
                } else if end.reason == ENDED_WITH_ERROR {
                    log(format!("mpv could not play this: {}", shared.describe(end.error)));
                    shared.reporter.send(Report::Failed);
                }
            }
            // SAFETY: as above.
            PROPERTY_CHANGE => self.changed(unsafe { &*event.data.cast::<Property>() }),
            _ if event.error < 0 => log(format!("mpv refused a request: {}", shared.describe(event.error))),
            _ => {}
        }
    }

    fn changed(&mut self, property: &Property) {
        let shared = self.shared.clone();
        // SAFETY: the data is of the kind that the format says, and lives until the next event.
        let (name, double, flag, word) = unsafe {
            let known = !property.data.is_null();
            (
                text(property.name).unwrap_or_default(),
                (known && property.format == FORMAT_DOUBLE).then(|| *property.data.cast::<f64>()),
                (known && property.format == FORMAT_FLAG).then(|| *property.data.cast::<c_int>() != 0),
                if known && property.format == FORMAT_STRING { text(*property.data.cast::<*const c_char>()) } else { None },
            )
        };
        match (name.as_str(), double, flag) {
            ("time-pos", Some(value), _) => shared.time.set(value),
            ("duration", Some(value), _) => shared.duration.set(value),
            ("dwidth", value, _) => shared.width.set(value.unwrap_or(0.0)),
            ("dheight", value, _) => shared.height.set(value.unwrap_or(0.0)),
            ("osd-width", Some(value), _) => {
                self.screen.0 = value;
                shared.caption_changed.store(true, SeqCst);
            }
            ("osd-height", Some(value), _) => {
                self.screen.1 = value;
                shared.caption_changed.store(true, SeqCst);
                self.upscale();
            }
            ("video-params/h", Some(value), _) => {
                self.source_height = value;
                self.upscale();
            }
            ("container-fps", value, _) => shared.rate.set(value.unwrap_or(0.0)),
            ("demuxer-cache-time", value, _) => shared.buffered.set(value.unwrap_or(0.0)),
            ("paused-for-cache", _, Some(on)) => shared.waiting.store(on || !shared.has_picture.load(SeqCst), SeqCst),
            ("pause", _, Some(on)) => {
                shared.paused.store(on, SeqCst);
                if shared.loaded.load(SeqCst) {
                    shared.reporter.send(Report::Playing(!on));
                }
            }
            ("chapter-list", ..) => {
                if let Some(json) = word {
                    *shared.chapters.hold() = Chapter::read(&json);
                }
            }
            ("track-list", ..) => {
                if let Some(json) = word {
                    *shared.tracks.hold() = MpvTrack::read(&json);
                }
            }
            ("sub-text", ..) => shared.caption_changed.store(true, SeqCst),
            ("current-tracks/sub/codec", ..) => {
                self.codec = word;
                shared.caption_changed.store(true, SeqCst);
            }
            ("video-out-params/gamma", ..) => shared.use_hdr(|hdr| hdr.1 = word),
            ("video-target-params/gamma", ..) => shared.shows_hdr.store(word.as_deref() == Some("pq"), SeqCst),
            _ => {}
        }
    }

    /// Lets the graphics driver enlarge a video that is smaller than the window. Whole steps, so that resizing the window
    /// rarely restarts it.
    fn upscale(&mut self) {
        let mode = match self.shared.upscaling {
            Upscaling::Off => return,
            Upscaling::Nvidia => "nvidia",
            Upscaling::Intel => "intel",
        };
        if self.source_height <= 0.0 || self.screen.1 <= 0.0 {
            return;
        }
        let scale = (self.screen.1 / self.source_height - 0.05).ceil().clamp(1.0, 4.0) as i32;
        if std::mem::replace(&mut self.scale, scale) != scale {
            self.shared.set("vf", &if scale == 1 { String::new() } else { format!("d3d11vpp=scaling-mode={mode}:scale={scale}") });
        }
    }

    fn show_swap_chain(&self) {
        let mut address = 0_i64;
        // SAFETY: mpv writes one number, which is the address of its swap chain while it has one. This is the thread that
        // hears of a new one, and the clone takes its own reference.
        let chain = unsafe {
            if (self.shared.api.mpv_get_property)(self.shared.mpv, c("display-swapchain").as_ptr(), FORMAT_INT64, (&raw mut address).cast()) < 0 {
                return;
            }
            let address = address as *mut c_void;
            IUnknown::from_raw_borrowed(&address).cloned()
        };
        if let Some(chain) = chain {
            self.shared.reporter.send(Report::Picture(SwapChain(chain)));
        }
    }

    // The caption. Measuring text waits for mpv, so all of it happens on this thread.

    fn draw_caption(&mut self) {
        let shared = self.shared.clone();
        shared.caption_changed.store(false, SeqCst);
        let style = shared.style.hold().clone();
        let draws = Caption::suits(&style, self.codec.as_deref());
        if draws != self.draws_caption {
            self.draws_caption = draws;
            shared.set("sub-visibility", if draws { "no" } else { "yes" });
            if !draws {
                self.hide_caption();
            }
        }
        if !draws || self.screen.0 <= 0.0 || self.screen.1 <= 0.0 {
            return;
        }
        let mut address: *mut c_char = null_mut();
        // SAFETY: mpv gives a text that this frees.
        let words = unsafe {
            (shared.api.mpv_get_property)(shared.mpv, c("sub-text/ass").as_ptr(), FORMAT_STRING, (&raw mut address).cast());
            let words = text(address);
            if !address.is_null() {
                (shared.api.mpv_free)(address.cast());
            }
            words.unwrap_or_default()
        };
        let width = (f64::from(caption::HEIGHT) * self.screen.0 / self.screen.1).round() as i32;
        if words.trim().is_empty() || !self.show_caption(&Caption::new(&style, &words, width, shared.raised.load(SeqCst)), width) {
            self.hide_caption();
        }
    }

    fn overlay(&self, arguments: &[&str], result: *mut Node) -> c_int {
        let texts: Vec<_> = arguments.iter().map(|a| c(a)).collect();
        let list: Vec<_> = texts.iter().map(|t| t.as_ptr()).chain([null()]).collect();
        // SAFETY: the texts outlive the call, and the result is a node or null.
        unsafe { (self.shared.api.mpv_command_ret)(self.shared.mpv, list.as_ptr(), result) }
    }

    fn hide_caption(&self) {
        self.overlay(&["osd-overlay", "1", "none", ""], null_mut());
    }

    /// Returns false if mpv could not measure the text.
    fn show_caption(&self, caption: &Caption, width: i32) -> bool {
        let (across, down) = (width.to_string(), caption::HEIGHT.to_string());
        let mut bounds = Node { value: NodeValue { double: 0.0 }, format: 0 };
        if self.overlay(&["osd-overlay", "1", "ass-events", &caption.to_measure(), &across, &down, "0", "yes", "yes"], &mut bounds) < 0 {
            return false;
        }
        let (mut left, mut top, mut bottom) = (f64::from(width), 0.0, 0.0);
        let measured = bounds.format == FORMAT_MAP;
        // SAFETY: a map has as many keys and values as it says, and is freed after they were read.
        unsafe {
            if measured {
                let list = &*bounds.value.list;
                for at in 0..list.count as usize {
                    let node = &*list.values.add(at);
                    if node.format != FORMAT_DOUBLE {
                        continue;
                    }
                    match text(*list.keys.add(at)).as_deref() {
                        Some("x0") => left = node.value.double,
                        Some("y0") => top = node.value.double,
                        Some("y1") => bottom = node.value.double,
                        _ => {}
                    }
                }
            }
            (self.shared.api.mpv_free_node_contents)(&mut bounds);
        }
        measured
            && left < f64::from(width) / 2.0
            && self.overlay(&["osd-overlay", "1", "ass-events", &caption.with_background(left, top, bottom), &across, &down, "0", "no", "no"], null_mut()) >= 0
    }
}
