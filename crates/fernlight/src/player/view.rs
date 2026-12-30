//! Plays one video after another in a window: what happens to it, and what the user can do with it. See `layout` for how it looks.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use fernlight_core::dlna::{self, CastSession, CastStatus, DlnaDevice};
use fernlight_core::extras::{SkipPart, skip_times};
use fernlight_core::models::{Episode, StreamSource, SubtitleTrack};
use fernlight_core::player::{Chapter, HdrScreen};
use fernlight_core::progress::{PlaybackTarget, rules};
use fernlight_core::relay::RelaySource;
use fernlight_core::requests::is_subtitle;
use fernlight_core::storage::{SubtitleStyle, log};
use fernlight_core::subsync::{Cue, find_delay};
use fernlight_core::torrents::TorrentVideo;
use fernlight_core::util::{Error, Result, distinct_by, file_name, file_url, path_of, read_all, spawn};
use fernlight_core::youtube::{YouTubePlayback, YouTubeVideo, next_unwatched};
use windows::Gaming::Input::GamepadButtons;
use windows::Win32::Foundation::{HWND, LRESULT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{WM_CLOSE, WM_EXITSIZEMOVE, WM_SIZING};
use windows_reactor::*;

use super::engine::*;
use super::frame::{Frame, Mode, first_place};
use super::media::{MediaButton, MediaControls};
use super::mpv::MpvEngine;
use super::vlc::{Chromecast, ChromecastSearch, PreviewMaker, VlcEngine, read_sound};
use super::{Open, Place, PlayerRequest, hdr, rate};
use crate::native::{self, TaskButton, Taskbar};
use crate::pad;
use crate::roots::{self, Happened};
use crate::services::{DATA_FOLDER, caption_folder, now, services, settings, torrent_folder};
use crate::shell::{self, Msg, SourcesRequest, tell};
use crate::ui::*;

pub const JUMP_MS: i64 = 10_000;
const SAVE_INTERVAL: Duration = Duration::from_secs(10);
const MOST_UNATTENDED: u32 = 3;
const MOST_UNATTENDED_VIDEOS: u32 = 15;
const NEXT_DELAY: u32 = 10;
const NEXT_SEARCH: Duration = Duration::from_secs(20);
const HIDE_DELAY: Duration = Duration::from_secs(3);
const PAUSE_INFO_DELAY: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(250);
const CLICK: Duration = Duration::from_millis(250);
const HOLD: Duration = Duration::from_millis(400);
const FLASH: Duration = Duration::from_millis(1200);
const TORRENT_PATIENCE: Duration = Duration::from_secs(5);
const TV_SEARCH: Duration = Duration::from_secs(30);
const SYNC_LENGTH: i64 = 4 * 60_000;
const SYNC_LIMIT: Duration = Duration::from_secs(90);
const MOST_DELAY: i32 = 60_000;
pub const SPEEDS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
/// The slider moves in steps of a second, which also tells it apart from others.
pub const SLIDER_STEP: f64 = 1000.0;

/// Grey sliders, as light as the rest.
const SLIDER_BRUSHES: [(&str, u32); 10] = [
    ("SliderTrackFill", 0x59FF_FFFF),
    ("SliderTrackFillPointerOver", 0x73FF_FFFF),
    ("SliderTrackFillPressed", 0x73FF_FFFF),
    ("SliderTrackValueFill", 0xFFC8_C8C8),
    ("SliderTrackValueFillPointerOver", 0xFFE0_E0E0),
    ("SliderTrackValueFillPressed", 0xFFE0_E0E0),
    ("SliderThumbBackground", 0xFFB4_B4B4),
    ("SliderThumbBackgroundPointerOver", 0xFFFF_FFFF),
    ("SliderThumbBackgroundPressed", 0xFFFF_FFFF),
    ("SliderOuterThumbBackground", 0xFF8C_8C8C),
];

pub enum PlayerMsg {
    // The window
    Window(isize),
    Known,
    Side(bool),
    Measured(f64, f64, f32, f32),
    SizingEnded,
    TaskbarReady,
    TaskButton(usize),
    Close,
    /// Puts another video in the place of this one.
    Swap(Box<PlayerRequest>),
    // Time passes
    Tick,
    Clicked,
    Held,
    FlashOver,
    Count(u64),
    DragPoll,
    // Engines
    Engine(u64, Report),
    EngineGone,
    /// The answer to something that a video asked for, by its number.
    Of(u64, Box<Got>),
    // The user
    Woken,
    Over(bool),
    PointerIn(bool),
    Pressed,
    Released,
    DoubleTapped,
    Do(Command),
    Wheel(i32),
    Pad(u32),
    Media(MediaButton),
    MediaSeek(i64),
    Dropped(String),
    Slid(f64),
    Hover(Option<f64>),
    Volume(f64),
    Boost(f64),
    Skip,
    SetMode(Mode),
    SeekTo(i64),
    Audio(i64),
    Subtitle(i64),
    SubtitleFile(SubtitleTrack),
    AudioDelay(i32),
    SubtitleDelay(i32),
    Match,
    SubtitleTab(usize),
    Season(usize),
    Episode(Box<Episode>),
    PlaysNext(bool),
    Speed(f64),
    Fit(PictureFit),
    Quality(i32),
    ChooseNext,
    ChooseSource,
    OpenElsewhere,
    FinishedAction,
    FinishedStop,
    Say(String),
    Unsay,
    // TVs
    CastPanel(bool),
    CastHere,
    CastTo(Arc<Chromecast>),
    CastToTv(Box<DlnaDevice>),
    FoundChromecast(Chromecast),
    FoundTv(Box<DlnaDevice>),
    TvSearchOver,
}

/// What came of something that took a while.
pub enum Got {
    Source(Result<StreamSource>),
    Torrent(Result<TorrentVideo>),
    YouTube(Result<(YouTubePlayback, Option<SubtitleTrack>)>),
    Captions(YouTubePlayback, Result<SubtitleTrack>),
    Suggestions(Vec<YouTubeVideo>),
    Subtitles(Vec<SubtitleTrack>),
    Skips(Vec<SkipPart>),
    NextSource(Option<StreamSource>),
    WantPreview,
    Preview(i64, Option<Arc<[u8]>>),
    Matched(String, std::result::Result<i32, &'static str>),
    Tv(Result<CastSession>),
    TvStatus(Option<CastStatus>),
    TvSaid(Error),
}

/// What keys, buttons and controllers can ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    TogglePlay,
    Back,
    Forward,
    Louder,
    Quieter,
    Mute,
    Subtitles,
    Audio,
    Next,
    Slower,
    Faster,
    PictureInPicture,
    FullScreen,
    ToFull,
}

/// What has to be known at once when a key or the mouse says something, and not only at the next message.
pub struct Hot {
    pub window: Cell<HWND>,
    pub mode: Cell<Mode>,
    pub full_screen: Cell<bool>,
    pub on_volume: Cell<bool>,
    pub has_next: Cell<bool>,
    pub casts: Cell<bool>,
    pub panel: Cell<bool>,
    pub over: Cell<bool>,
    pub awake: Cell<bool>,
    pub active: Cell<Instant>,
    pub pointer: Cell<Option<(f64, f64)>>,
    /// The user has done something since this video began.
    pub attended: Cell<bool>,
    closing: Cell<bool>,
}

/// What a key does, if anything.
fn command(key: u32, hot: &Hot, on_button: bool) -> Option<Command> {
    const BRACKETS: [u32; 2] = [219, 221];
    let full = hot.mode.get() == Mode::Full;
    Some(match key {
        // A button that was clicked keeps the focus. Only the Tab key says that Space is meant for it.
        0x20 if !on_button => Command::TogglePlay,
        0x25 if !hot.on_volume.get() => Command::Back,
        0x27 if !hot.on_volume.get() => Command::Forward,
        0x26 => Command::Louder,
        0x28 => Command::Quieter,
        0x4D => Command::Mute,
        0x53 => Command::Subtitles,
        0x41 => Command::Audio,
        0x4E if hot.has_next.get() => Command::Next,
        key if key == BRACKETS[0] => Command::Slower,
        key if key == BRACKETS[1] => Command::Faster,
        0x50 if full && !hot.casts.get() => Command::PictureInPicture,
        0x46 | 0x7A => Command::FullScreen,
        0x1B if hot.full_screen.get() => Command::FullScreen,
        0x1B if hot.mode.get() == Mode::PictureInPicture => Command::ToFull,
        _ => return None,
    })
}

#[derive(Clone)]
pub enum UpNext {
    Episode(Episode),
    Video(YouTubeVideo),
}

impl UpNext {
    pub fn name(&self) -> String {
        match self {
            Self::Episode(e) => join([Some(e.label()), Some(e.title.clone())]),
            Self::Video(v) => v.title.clone(),
        }
    }
}

/// Counts down to what follows.
struct Upcoming {
    what: UpNext,
    unattended: u32,
    left: u32,
    /// What the search for a source found, once it is over.
    found: Option<Option<StreamSource>>,
}

/// What the window says when nothing plays any more.
#[derive(Default)]
pub struct Finished {
    pub text: String,
    pub action: &'static str,
    pub stops: bool,
    pub cards: bool,
    pub hidden: bool,
    pub then: Option<UpNext>,
}

/// Everything that belongs to one video.
pub struct Run {
    pub id: u64,
    pub request: PlayerRequest,
    pub next: Option<Episode>,
    pub place: Rc<Place>,
    engine: Option<Box<dyn Engine>>,
    engine_id: u64,
    pub torrent: Option<TorrentVideo>,
    pub youtube: Option<YouTubePlayback>,
    jobs: Vec<Job>,
    opened: Instant,
    /// Whether the chosen tracks are numbers of mpv. They mean something only to the kind of engine that gave them.
    tracks_of_mpv: Option<bool>,
    shown_style: SubtitleStyle,
    pub source: Option<StreamSource>,
    /// A link, a torrent or a video of YouTube is being opened.
    opening: bool,
    pub skips: Vec<SkipPart>,
    addon_subtitles: Vec<SubtitleTrack>,
    pub chosen_subtitle: Option<SubtitleTrack>,
    chosen_spu: Option<i64>,
    chosen_audio: Option<i64>,
    pub fit: PictureFit,
    pub speed: f64,
    last_save: Instant,
    seeked: Option<Instant>,
    pending_seek: Option<i64>,
    pub skip: Option<(&'static str, i64)>,
    pub offers_next: bool,
    pub playing: bool,
    made_room: bool,
    auto_skipped: HashSet<i64>,
    rate_matched: bool,
    pub shows_hdr: bool,
    pub waiting: bool,
    pub buffered: f64,
    pub suggestions: Vec<YouTubeVideo>,
    pub next_video: Option<YouTubeVideo>,
    upcoming: Option<Upcoming>,
    pub finished: Option<Finished>,
    subtitles_again: Option<Again>,
    pub subtitle_delay: i32,
    pub audio_delay: i32,
    pub sync_text: Option<&'static str>,
    pub syncing: bool,
    pub chapters: Vec<Chapter>,
    pub audio: Vec<VideoTrack>,
    pub subtitles: Vec<VideoTrack>,
    previews: Option<Arc<PreviewMaker>>,
    previewing: bool,
    wanted_preview: Option<i64>,
    pub preview: Option<EncodedImage>,
    pub hovered: Option<i64>,
    pub season: Option<usize>,
    pub tv: Option<CastSession>,
    pub chromecast: Option<Arc<Chromecast>>,
    pub tv_started: bool,
    tv_opening: bool,
    tv_asked: Option<Instant>,
    asking_tv: bool,
    given_up: Arc<AtomicBool>,
}

#[derive(Clone)]
enum Again {
    Track(i64),
    File(SubtitleTrack),
}

impl Run {
    fn new(id: u64, request: PlayerRequest) -> Self {
        let next = rules::episode_after(&request.episodes, &request.target.video_id, now()).cloned();
        let place = Rc::new(Place::new(request.target.clone()));
        Self {
            id,
            request,
            next,
            place,
            engine: None,
            engine_id: 0,
            torrent: None,
            youtube: None,
            jobs: Vec::new(),
            opened: Instant::now(),
            tracks_of_mpv: None,
            shown_style: settings().subtitles.clone(),
            source: None,
            opening: false,
            skips: Vec::new(),
            addon_subtitles: Vec::new(),
            chosen_subtitle: None,
            chosen_spu: None,
            chosen_audio: None,
            fit: PictureFit::Fit,
            speed: 1.0,
            last_save: Instant::now(),
            seeked: None,
            pending_seek: None,
            skip: None,
            offers_next: false,
            playing: false,
            made_room: false,
            auto_skipped: HashSet::new(),
            rate_matched: false,
            shows_hdr: false,
            waiting: true,
            buffered: 0.0,
            suggestions: Vec::new(),
            next_video: None,
            upcoming: None,
            finished: None,
            subtitles_again: None,
            subtitle_delay: 0,
            audio_delay: 0,
            sync_text: None,
            syncing: false,
            chapters: Vec::new(),
            audio: Vec::new(),
            subtitles: Vec::new(),
            previews: None,
            previewing: false,
            wanted_preview: None,
            preview: None,
            hovered: None,
            season: None,
            tv: None,
            chromecast: None,
            tv_started: false,
            tv_opening: false,
            tv_asked: None,
            asking_tv: false,
            given_up: Arc::default(),
        }
    }

    pub fn started(&self) -> bool {
        self.place.started.get()
    }

    pub fn over(&self) -> bool {
        self.place.over.get()
    }

    pub fn position(&self) -> i64 {
        self.place.position.get()
    }

    pub fn duration(&self) -> i64 {
        self.place.duration.get()
    }

    pub fn has_next(&self) -> bool {
        self.next.is_some() || self.next_video.is_some()
    }

    /// The name of the TV that shows the video.
    pub fn elsewhere(&self) -> Option<&str> {
        self.tv.as_ref().map(|tv| tv.device.name.as_str()).or(self.chromecast.as_ref().map(|c| c.name.as_str()))
    }

    pub fn url(&self) -> String {
        if let Some(youtube) = &self.youtube {
            youtube.picture_url.clone()
        } else if let Some(torrent) = &self.torrent {
            torrent.url().to_owned()
        } else {
            self.source.as_ref().and_then(|s| s.url.clone()).unwrap_or_else(|| self.request.url.clone())
        }
    }

    pub fn torrent_status(&self) -> Option<String> {
        let torrent = self.torrent.as_ref().filter(|_| self.waiting && self.opened.elapsed() > TORRENT_PATIENCE)?;
        let (speed, peers) = torrent.figures();
        Some(if peers == 0 {
            "Looking for people who share this torrent".into()
        } else {
            format!("{peers} connected, {:.1} MB/s", speed as f64 / 1e6)
        })
    }

    pub fn other_subtitles(&self) -> Vec<SubtitleTrack> {
        let own = self.source.as_ref().filter(|s| !s.subtitles.is_empty()).map(|s| &s.subtitles).or(self.youtube.as_ref().map(|y| &y.captions));
        distinct_by(own.into_iter().flatten().chain(&self.addon_subtitles).cloned(), |s: &SubtitleTrack| s.url.clone())
    }

    /// Stops for good, without waiting for it.
    fn leave(&mut self, done: Option<ComponentCompletion<PlayerMsg>>) {
        self.given_up.store(true, Ordering::Relaxed);
        self.jobs.clear();
        self.place.leave();
        if let Some(previews) = self.previews.take() {
            previews.close();
        }
        if let Some(tv) = self.tv.take() {
            stop_tv(tv);
        }
        let closing = self.engine.take().map(Engine::close);
        let (torrent, youtube) = (self.torrent.take(), self.youtube.take());
        std::thread::spawn(move || {
            if let Some(closing) = closing {
                closing.join().ok();
                if let Some(done) = done {
                    done.complete(PlayerMsg::EngineGone);
                }
            }
            // Only now does nobody read them any more.
            let _runtime = fernlight_core::util::runtime().enter();
            drop((torrent, youtube));
        });
    }
}

fn stop_tv(tv: CastSession) {
    spawn(async move {
        tv.device.stop().await.ok(); // Or it is already off.
        drop(tv);
    });
}

pub struct PlayerView {
    pub hot: Rc<Hot>,
    pub root: ElementRef<Border>,
    pub surface: Surface,
    _metrics: ElementObservation,
    frame: Option<Rc<Frame>>,
    media: Option<MediaControls>,
    taskbar: Option<Rc<Taskbar>>,
    done: ComponentCompletion<PlayerMsg>,
    pub run: Run,
    next_engine: u64,
    /// How many engines are still being stopped.
    closing: u32,
    pub size: (f64, f64),
    /// Where the window opens.
    first: fernlight_core::window::Rect,
    pub volume: f64,
    volume_before: f64,
    pub boost: f64,
    /// The brushes of the window are in place.
    pub known: bool,
    /// They are, or it takes too long.
    pub ready: bool,
    ticks: u32,
    pub mode: Mode,
    pub awake: bool,
    pub pause_info: bool,
    over_bar: bool,
    pub pointer_in: bool,
    pub drag: Option<i64>,
    flyout: bool,
    pub subtitle_tab: usize,
    pub badge: Option<String>,
    pub notice: Option<String>,
    faster: bool,
    held: bool,
    screen: Option<HdrScreen>,
    pub cast_panel: bool,
    pub chromecasts: Vec<Arc<Chromecast>>,
    pub tvs: Vec<DlnaDevice>,
    pub searching_tvs: bool,
    chromecast_search: Option<ChromecastSearch>,
    tv_search: Option<Job>,
    clock: Option<ComponentTimer>,
    click: Option<ComponentTimer>,
    hold: Option<ComponentTimer>,
    flash: Option<ComponentTimer>,
    count: Option<ComponentTimer>,
    drag_poll: Option<ComponentTimer>,
}

type Ctx<'a> = ComponentContext<'a, PlayerView>;

impl Component for PlayerView {
    type Input = PlayerRequest;
    type Message = PlayerMsg;

    fn create(request: &PlayerRequest, context: &Ctx) -> Self {
        context.run_window(|window| PlayerMsg::Window(window.as_raw() as isize));
        let surface = Surface::default();
        let metrics = surface.panel.observe_surface_metrics({
            let sender = context.sender();
            move |event| {
                if let SwapChainPanelEvent::Metrics { width, height, scale_x, scale_y, .. } = event {
                    sender.send(PlayerMsg::Measured(width, height, scale_x, scale_y));
                }
            }
        });
        let mut view = Self {
            hot: Rc::new(Hot {
                window: Cell::default(),
                mode: Cell::default(),
                full_screen: Cell::default(),
                on_volume: Cell::default(),
                has_next: Cell::default(),
                casts: Cell::default(),
                panel: Cell::default(),
                over: Cell::default(),
                awake: Cell::new(true),
                active: Cell::new(Instant::now()),
                pointer: Cell::default(),
                attended: Cell::default(),
                closing: Cell::default(),
            }),
            root: ElementRef::new(),
            surface,
            _metrics: metrics,
            frame: None,
            media: None,
            taskbar: None,
            done: context.completion(),
            run: Run::new(1, request.clone()),
            next_engine: 1,
            closing: 0,
            size: (0.0, 0.0),
            first: first_place(shell::window(), (0, 0)),
            volume: f64::from(settings().volume),
            volume_before: 0.0,
            boost: 100.0,
            known: false,
            ready: false,
            ticks: 0,
            mode: Mode::Full,
            awake: true,
            pause_info: false,
            over_bar: false,
            pointer_in: false,
            drag: None,
            flyout: false,
            subtitle_tab: 0,
            badge: None,
            notice: None,
            faster: false,
            held: false,
            screen: None,
            cast_panel: false,
            chromecasts: Vec::new(),
            tvs: Vec::new(),
            searching_tvs: false,
            chromecast_search: None,
            tv_search: None,
            clock: Some(context.set_timeout(TICK, PlayerMsg::Tick)),
            click: None,
            hold: None,
            flash: None,
            count: None,
            drag_poll: None,
        };
        view.begin_run();
        view.register(context.sender());
        view
    }

    fn update(&mut self, message: PlayerMsg, context: &Ctx) {
        if self.hot.closing.get() {
            if let PlayerMsg::Of(..) | PlayerMsg::Engine(..) = message {
                return;
            }
        }
        match message {
            PlayerMsg::Window(window) => self.take_window(native::hwnd(window as _), context),
            PlayerMsg::Known => {
                if !self.known {
                    roots::set_brushes(self.window(), &SLIDER_BRUSHES);
                    (self.ready, self.known, self.ticks) = (true, true, 4);
                }
            }
            PlayerMsg::Side(back) => {
                if back {
                    self.go_back();
                }
            }
            PlayerMsg::Measured(width, height, x, y) => {
                self.size = (width, height);
                if self.surface.measure(width, height, (x, y))
                    && let Some(engine) = &self.run.engine
                {
                    engine.resize(self.surface.width, self.surface.height);
                }
                if let Some(frame) = &self.frame {
                    frame.fit_shape();
                    frame.set_caption();
                }
                if self.run.started() {
                    self.fit_picture();
                }
                self.open();
            }
            PlayerMsg::SizingEnded => {
                if let Some(frame) = &self.frame {
                    frame.sizing_ended();
                }
            }
            PlayerMsg::TaskbarReady => {
                if let Some(taskbar) = &self.taskbar {
                    taskbar.created();
                }
            }
            PlayerMsg::TaskButton(which) => {
                let command = [Command::Back, Command::TogglePlay, Command::Forward, Command::Next].get(which).copied();
                if let Some(command) = command {
                    self.obey(command);
                }
            }
            PlayerMsg::Close => self.close_window(context),
            PlayerMsg::Swap(request) => self.swap(*request, context),
            PlayerMsg::Tick => {
                self.clock = Some(context.set_timeout(TICK, PlayerMsg::Tick));
                self.tick();
            }
            PlayerMsg::Clicked => {
                self.click = None;
                self.toggle_play();
            }
            PlayerMsg::Held => self.speed_up(),
            PlayerMsg::FlashOver => {
                if !self.faster {
                    self.badge = None;
                }
            }
            PlayerMsg::Count(run) => {
                if run == self.run.id {
                    self.count_down();
                }
            }
            PlayerMsg::DragPoll => {
                if left_button_is_down() {
                    self.drag_poll = Some(context.set_timeout(Duration::from_millis(40), PlayerMsg::DragPoll));
                } else if let Some(to) = self.drag.take() {
                    self.seek_to(to);
                }
            }
            PlayerMsg::Engine(id, report) => {
                if id == self.run.engine_id && self.run.engine.is_some() {
                    match report {
                        Report::Playing(playing) => self.show_playing(playing),
                        Report::Failed => self.failed(),
                        Report::Ended => self.ended(),
                        Report::Picture(SwapChain(chain)) => self.surface.show(Some(chain)),
                    }
                }
            }
            PlayerMsg::EngineGone => {
                self.closing = self.closing.saturating_sub(1);
                self.open();
            }
            PlayerMsg::Of(run, got) => {
                if run == self.run.id {
                    self.take(*got);
                }
            }
            PlayerMsg::Woken => self.wake(),
            PlayerMsg::Over(over) => self.over_bar = over,
            PlayerMsg::PointerIn(inside) => self.pointer_in = inside,
            PlayerMsg::Pressed => {
                self.root.request_focus();
                self.held = false;
                let run = &self.run;
                if self.mode == Mode::Full && run.playing && run.started() && run.elsewhere().is_none() && settings().hold_speed > 0.0 {
                    self.hold = Some(context.set_timeout(HOLD, PlayerMsg::Held));
                }
            }
            PlayerMsg::Released => self.released(context),
            PlayerMsg::DoubleTapped => {
                self.click = None;
                if self.mode == Mode::Full {
                    self.toggle_full_screen();
                }
            }
            PlayerMsg::Do(command) => self.obey(command),
            PlayerMsg::Wheel(step) => {
                if !roots::has_flyout(self.window()) {
                    self.change_volume(f64::from(step));
                }
            }
            PlayerMsg::Pad(button) => self.pad(GamepadButtons(button)),
            PlayerMsg::Media(button) => self.media_pressed(button),
            PlayerMsg::MediaSeek(to) => self.seek_to(to),
            PlayerMsg::Dropped(path) => self.dropped(path),
            PlayerMsg::Slid(value) => {
                let value = value as i64;
                if left_button_is_down() {
                    if self.drag.is_none() {
                        self.drag_poll = Some(context.set_timeout(Duration::from_millis(40), PlayerMsg::DragPoll));
                    }
                    self.drag = Some(value);
                } else {
                    self.drag = None;
                    self.seek_to(value);
                }
            }
            PlayerMsg::Hover(at) => self.hover(at),
            PlayerMsg::Volume(value) => self.set_volume(value),
            PlayerMsg::Boost(value) => {
                self.boost = value;
                self.apply_volume();
            }
            PlayerMsg::Skip => {
                if let Some((_, to)) = self.run.skip {
                    self.seek_to(to);
                }
            }
            PlayerMsg::SetMode(mode) => self.set_mode(mode),
            PlayerMsg::SeekTo(to) => self.seek_to(to),
            PlayerMsg::Audio(id) => {
                self.run.chosen_audio = Some(id);
                self.with_engine(|e| e.select_audio(id));
                self.refresh_tracks();
            }
            PlayerMsg::Subtitle(id) => self.choose_track(id),
            PlayerMsg::SubtitleFile(track) => self.choose_file(track),
            PlayerMsg::AudioDelay(delay) => {
                let delay = delay.clamp(-MOST_DELAY, MOST_DELAY);
                self.run.audio_delay = delay;
                self.with_engine(|e| e.set_audio_delay(delay));
            }
            PlayerMsg::SubtitleDelay(delay) => self.set_subtitle_delay(delay),
            PlayerMsg::Match => self.match_subtitles(),
            PlayerMsg::SubtitleTab(tab) => self.subtitle_tab = tab,
            PlayerMsg::Season(season) => self.run.season = Some(season),
            PlayerMsg::Episode(episode) => self.choose_episode(*episode),
            PlayerMsg::PlaysNext(on) => services().settings.update(|s| s.youtube_auto_next = on),
            PlayerMsg::Speed(speed) => {
                self.run.speed = speed;
                self.with_engine(|e| e.set_speed(speed));
            }
            PlayerMsg::Fit(fit) => {
                self.run.fit = fit;
                self.fit_picture();
            }
            PlayerMsg::Quality(height) => self.change_quality(height),
            PlayerMsg::ChooseNext => self.choose_source(self.run.next.clone()),
            PlayerMsg::ChooseSource => self.choose_source(None),
            PlayerMsg::OpenElsewhere => {
                if self.run.playing {
                    self.toggle_play();
                }
                if !super::other::start(&self.run.url(), &self.run.request.target, self.run.position()) {
                    self.notice = Some(format!("{} could not be opened.", super::other::name().unwrap_or_default()));
                }
            }
            PlayerMsg::FinishedAction => self.finished_action(),
            PlayerMsg::FinishedStop => {
                (self.count, self.run.upcoming) = (None, None);
                if let Some(finished) = &mut self.run.finished {
                    finished.stops = false;
                    finished.text = format!("Up next: {}", finished.then.as_ref().map(UpNext::name).unwrap_or_default());
                }
            }
            PlayerMsg::Say(text) => self.notice = Some(text),
            PlayerMsg::Unsay => self.notice = None,
            PlayerMsg::CastPanel(open) => {
                self.cast_panel = open;
                self.hot.panel.set(open);
                if open {
                    self.search_tvs();
                }
            }
            PlayerMsg::CastHere => self.cast_to(None),
            PlayerMsg::CastTo(device) => self.cast_to(Some(device)),
            PlayerMsg::CastToTv(device) => self.cast_to_tv(*device),
            PlayerMsg::FoundChromecast(device) => self.chromecasts.push(Arc::new(device)),
            PlayerMsg::FoundTv(device) => {
                if !self.tvs.iter().any(|t| t.id == device.id) {
                    self.tvs.push(*device);
                }
            }
            PlayerMsg::TvSearchOver => (self.searching_tvs, self.tv_search) = (false, None),
        }
        if let Some(run) = self.run.upcoming.as_ref().filter(|u| u.left > 0).map(|_| self.run.id)
            && self.count.is_none()
        {
            self.count = Some(context.set_timeout(Duration::from_secs(1), PlayerMsg::Count(run)));
        }
        if self.badge.is_some() && !self.faster && self.flash.is_none() {
            self.flash = Some(context.set_timeout(FLASH, PlayerMsg::FlashOver));
        }
        self.publish();
    }

    fn view(&self, _: &PlayerRequest, context: &mut ViewContext<Self>) -> View {
        let target = &self.run.request.target;
        context.window_title(format!("{} - Fernlight", target.item.name));
        let place = self.first;
        context.window_visuals(
            WindowVisuals::new()
                .theme(WindowTheme::Dark)
                .icon(native::asset("Fernlight.ico").to_string_lossy().as_ref())
                .initial_placement(WindowPlacement { x: place.left, y: place.top, width: place.width(), height: place.height(), maximized: false }),
        );
        self.draw(context)
    }
}

fn left_button_is_down() -> bool {
    // SAFETY: this only asks.
    unsafe { GetAsyncKeyState(VK_LBUTTON.0.into()) < 0 }
}

impl PlayerView {
    fn window(&self) -> HWND {
        self.hot.window.get()
    }

    fn register(&self, sender: LocalSender<PlayerMsg>) {
        *super::VOICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(self.done.clone());
        super::OPEN.set(Some(Open { request: self.run.request.clone(), place: self.run.place.clone(), frame: self.frame.clone(), sender }));
    }

    fn take_window(&mut self, window: HWND, context: &Ctx) {
        self.hot.window.set(window);
        let frame = match Frame::new(window) {
            Ok(frame) => Rc::new(frame),
            Err(error) => {
                log(error);
                return self.close_window(context);
            }
        };
        self.frame = Some(frame.clone());
        self.register(context.sender());
        let taskbar = Rc::new(Taskbar::new(window));
        self.taskbar = Some(taskbar);
        native::watch_messages(window, {
            let (sender, hot) = (context.sender(), self.hot.clone());
            move |_, message, w, l| {
                match message {
                    WM_CLOSE if !hot.closing.get() => {
                        sender.send(PlayerMsg::Close);
                        return Some(LRESULT(0));
                    }
                    WM_SIZING => {
                        // SAFETY: Windows gives a rectangle that may be changed.
                        let place = unsafe { &mut *(l.0 as *mut RECT) };
                        *place = frame.sizing(w.0 as u32, *place);
                        return Some(LRESULT(1));
                    }
                    WM_EXITSIZEMOVE => {
                        sender.send(PlayerMsg::SizingEnded);
                    }
                    _ if message == native::button_created_message() => {
                        sender.send(PlayerMsg::TaskbarReady);
                    }
                    _ => {
                        if let Some(which) = native::clicked_button(message, w) {
                            sender.send(PlayerMsg::TaskButton(which));
                        }
                    }
                }
                None
            }
        });
        roots::attach(window, {
            let sender = context.sender();
            move |happened| {
                sender.send(match happened {
                    Happened::Searched(..) => return,
                    Happened::Known => PlayerMsg::Known,
                    Happened::SideBack => PlayerMsg::Side(true),
                    Happened::SideForward => PlayerMsg::Side(false),
                });
            }
        });
        pad::attach(window, {
            let sender = context.sender();
            move |button| {
                sender.send(PlayerMsg::Pad(button.0));
            }
        });
        let (press, seek) = (self.done.clone(), self.done.clone());
        self.media = MediaControls::new(
            window,
            move |button| {
                press.clone().complete(PlayerMsg::Media(button));
            },
            move |to| {
                seek.clone().complete(PlayerMsg::MediaSeek(to));
            },
        );
        self.show_media();
        self.root.request_focus();
    }

    fn show_media(&self) {
        if let Some(media) = &self.media {
            media.show(&self.run.request.target, self.run.next.is_some() || self.run.request.video.is_some());
        }
    }

    fn close_window(&mut self, context: &Ctx) {
        if self.hot.closing.replace(true) {
            return;
        }
        self.put_away();
        context.close_window();
    }

    /// Stops everything. Calling it again does nothing.
    fn put_away(&mut self) {
        self.hot.closing.set(true);
        let window = self.window();
        if let Some(frame) = self.frame.take() {
            frame.close();
            roots::detach(window);
            pad::detach(window);
        }
        rate::restore();
        super::forget(&self.run.place);
        self.media = None;
        (self.clock, self.count, self.tv_search) = (None, None, None);
        let volume = if self.volume > 0.0 { self.volume } else { self.volume_before };
        if volume > 0.0 {
            services().settings.update(|s| s.volume = volume as i32);
        }
        self.surface.show(None);
        self.run.leave(None);
        if let Some(search) = self.chromecast_search.take() {
            std::thread::spawn(move || drop(search));
        }
        tell(Msg::PlayerLeft);
    }

    // From one video to the next

    fn ask(&mut self, work: impl Future<Output = Got> + Send + 'static) {
        let run = self.run.id;
        let job = job(self.done.clone(), async move { PlayerMsg::Of(run, Box::new(work.await)) });
        self.run.jobs.push(job);
    }

    fn begin_run(&mut self) {
        let target = self.run.request.target.clone();
        self.run.place.position.set(services().progress.resume_position(&target));
        // Its captions come with the video, and nobody else knows its id.
        if let Some(video) = self.run.request.video.clone() {
            self.ask(async move {
                Got::Suggestions(services().youtube_suggestions.like(&video.id).await.unwrap_or_else(|error| {
                    log(error); // The video plays without them.
                    Vec::new()
                }))
            });
            return;
        }
        let about = target.clone();
        self.ask(async move { Got::Subtitles(services().addons.subtitles(&about.item.kind, &about.video_id).await) });
        if settings().skip_times {
            self.ask(async move { Got::Skips(skip_times(&services().service_http, &target).await) });
        }
    }

    fn swap(&mut self, request: PlayerRequest, context: &Ctx) {
        let done = self.done.clone();
        if self.run.engine.is_some() {
            self.closing += 1;
        }
        self.run.leave(Some(done));
        self.surface.show(None);
        self.run = Run::new(self.run.id + 1, request);
        (self.count, self.click, self.hold, self.drag, self.notice, self.badge) = (None, None, None, None, None, None);
        (self.faster, self.held, self.pause_info, self.cast_panel) = (false, false, false, false);
        self.hot.panel.set(false);
        self.hot.attended.set(false);
        self.register(context.sender());
        self.begin_run();
        self.show_media();
        // Not on the button of the panel that this may have been chosen from.
        self.root.request_focus();
        self.wake();
        self.open();
    }

    /// Starts a player at the current position, on this PC or on the chosen Chromecast.
    fn open(&mut self) {
        let run = &self.run;
        if self.hot.closing.get() || self.closing > 0 || run.opening || run.over() || run.tv.is_some() || run.tv_opening || run.engine.is_some() || self.surface.width == 0 {
            return;
        }
        if let Some(source) = run.request.source.clone().filter(|_| run.source.is_none()) {
            self.run.opening = true;
            let episode = self.run.request.target.episode.clone();
            return self.ask(async move { Got::Source(services().resolver.resolve(source, episode.as_ref()).await) });
        }
        if let Some(link) = run.source.as_ref().and_then(|s| s.torrent.clone()).filter(|_| run.torrent.is_none()) {
            let (hint, episode) = (run.source.as_ref().and_then(|s| s.file_name.clone()), run.request.target.episode.clone());
            self.run.opening = true;
            return self.ask(async move { Got::Torrent(TorrentVideo::open(&torrent_folder(), &link, hint.as_deref(), episode.as_ref()).await) });
        }
        if let Some(video) = run.request.video.clone().filter(|_| run.youtube.is_none()) {
            self.run.opening = true;
            return self.ask(async move {
                let settings = settings();
                let opened = services().youtube.open(&video.id, settings.youtube_height, video.is_live(), &caption_folder()).await;
                Got::YouTube(match opened {
                    Err(error) => Err(error),
                    Ok(mut opened) => {
                        let captions = opened.find_caption(&settings.subtitle_language).cloned();
                        let loaded = match captions {
                            // It plays without them.
                            Some(captions) => opened.load(&captions).await.map_err(log).ok(),
                            None => None,
                        };
                        Ok((opened, loaded))
                    }
                })
            });
        }
        self.start_engine();
    }

    fn start_engine(&mut self) {
        let settings = settings();
        self.run.shown_style = settings.subtitles.clone();
        let id = self.next_engine;
        self.next_engine += 1;
        let Some(engine) = self.create_engine(Reporter { id, done: self.done.clone() }) else {
            return self.finish("The video player could not start. The log in the app's data folder has the details.".into(), "", None);
        };
        let run = &mut self.run;
        if run.tracks_of_mpv.is_some_and(|mpv| mpv != engine.is_mpv()) {
            run.chosen_audio = run.chosen_audio.filter(|a| *a == OFF);
            run.chosen_spu = run.chosen_spu.filter(|s| *s == OFF);
        }
        (run.tracks_of_mpv, run.engine_id, run.made_room) = (Some(engine.is_mpv()), id, false);
        run.place.started.set(false);
        engine.set_screen(self.screen);
        engine.play(&VideoRequest {
            url: run.url(),
            start_ms: run.position(),
            sound_url: run.youtube.as_ref().and_then(|y| y.sound_url.clone()),
            headers: run.source.as_ref().map(|s| s.request_headers.clone()).unwrap_or_default(),
            audio_languages: settings.audio_language.clone(),
            subtitle_languages: settings.subtitle_language.clone(),
            audio_track: run.chosen_audio,
            subtitle_track: run.chosen_spu,
            addon_subtitle: run.chosen_subtitle.clone(),
        });
        run.engine = Some(engine);
    }

    fn create_engine(&mut self, reporter: Reporter) -> Option<Box<dyn Engine>> {
        let (settings, size) = (settings(), (self.surface.width, self.surface.height));
        self.screen = (settings.hdr && settings.use_mpv).then(|| hdr::screen_of(self.window())).flatten();
        // Only LibVLC can send video to a Chromecast.
        if settings.use_mpv && self.run.chromecast.is_none() {
            match MpvEngine::new(size, &settings, reporter.clone()) {
                Ok(engine) => return Some(Box::new(engine)),
                Err(error) => {
                    log(error);
                    self.notice = Some("mpv could not start, so this plays with VLC. See Settings, Playback.".into());
                }
            }
        }
        match VlcEngine::new(size, &settings, self.run.chromecast.as_deref(), reporter) {
            Ok(engine) => Some(Box::new(engine)),
            Err(error) => {
                log(error);
                None
            }
        }
    }

    fn with_engine(&self, act: impl FnOnce(&dyn Engine)) {
        if let Some(engine) = &self.run.engine {
            act(engine.as_ref());
        }
    }

    fn close_engine(&mut self) {
        let Some(engine) = self.run.engine.take() else { return };
        self.surface.show(None);
        self.closing += 1;
        let (closing, done) = (engine.close(), self.done.clone());
        std::thread::spawn(move || {
            closing.join().ok();
            done.complete(PlayerMsg::EngineGone);
        });
    }

    /// Carries on from the same place with a new player.
    fn reopen(&mut self) {
        self.close_engine();
        self.run.place.started.set(false);
        self.open();
    }

    fn change_quality(&mut self, height: i32) {
        if self.run.over() || self.run.youtube.is_none() {
            return;
        }
        services().settings.update(|s| s.youtube_height = height);
        self.close_engine();
        if let Some(Err(error)) = self.run.youtube.as_mut().map(|y| y.choose(height)) {
            self.notice = Some(error.message);
        }
        self.reopen();
    }

    fn take(&mut self, got: Got) {
        match got {
            Got::Source(found) => {
                self.run.opening = false;
                match found {
                    Ok(source) => {
                        self.run.source = Some(source);
                        self.open();
                    }
                    Err(error) => self.finish(error.message, "Choose another source", None),
                }
            }
            Got::Torrent(opened) => {
                self.run.opening = false;
                match opened {
                    Ok(torrent) => {
                        self.run.torrent = Some(torrent);
                        self.open();
                    }
                    Err(error) => {
                        log(&error.message);
                        self.finish(error.message, "Choose another source", None);
                    }
                }
            }
            Got::YouTube(opened) => {
                self.run.opening = false;
                match opened {
                    Ok((youtube, captions)) => {
                        if youtube.is_live {
                            self.run.place.position.set(0);
                            self.run.place.live.set(true);
                        }
                        if captions.is_some() {
                            self.run.chosen_subtitle = captions;
                        }
                        self.run.youtube = Some(youtube);
                        self.open();
                    }
                    Err(error) => {
                        log(&error.message);
                        self.finish(error.message, "Try again", None);
                    }
                }
            }
            Got::Captions(youtube, loaded) => {
                self.run.opening = false;
                self.run.youtube = Some(youtube);
                match loaded {
                    Ok(track) => self.use_file(track),
                    Err(error) => self.notice = Some(error.message),
                }
                self.open();
            }
            Got::Suggestions(found) => {
                let Some(video) = &self.run.request.video else { return };
                let mut watched: HashSet<String> = services().progress.youtube_history().into_iter().map(|p| p.video_id).collect();
                watched.insert(video.id.clone());
                self.run.next_video = next_unwatched(&found, &watched).cloned();
                // The one that plays next stands on top.
                let mut all: Vec<YouTubeVideo> = found.into_iter().filter(|v| v.id != video.id).collect();
                all.sort_by_key(|v| Some(&v.id) != self.run.next_video.as_ref().map(|n| &n.id));
                self.run.suggestions = all;
            }
            Got::Subtitles(found) => self.run.addon_subtitles.extend(found),
            Got::Skips(skips) => self.run.skips = skips,
            Got::NextSource(source) => {
                if let Some(upcoming) = &mut self.run.upcoming {
                    upcoming.found = Some(source);
                }
                self.go_on_if_ready();
            }
            Got::WantPreview => {
                self.run.previewing = false;
                self.load_preview();
            }
            Got::Preview(step, picture) => {
                self.run.previewing = false;
                if let Some(picture) = picture
                    && self.run.hovered.is_some_and(|h| PreviewMaker::step(h) == step)
                {
                    self.run.preview = Some(EncodedImage::new(picture));
                }
                self.load_preview();
            }
            Got::Matched(url, result) => {
                self.run.syncing = false;
                if self.run.chosen_subtitle.as_ref().is_none_or(|t| t.url != url) {
                    self.run.sync_text = None;
                    return;
                }
                self.run.sync_text = Some(match result {
                    Ok(delay) => {
                        self.set_subtitle_delay((f64::from(delay) / 100.0).round() as i32 * 100);
                        "Matched. If it is still off, change the delay above or press its number to go back to zero."
                    }
                    Err(why) => why,
                });
            }
            Got::Tv(started) => {
                self.run.tv_opening = false;
                match started {
                    Ok(tv) => {
                        (self.run.tv, self.run.tv_started, self.run.seeked) = (Some(tv), false, Some(Instant::now()));
                    }
                    Err(error) => {
                        self.notice = Some(format!("{} The video is back on this PC.", error.message));
                        self.cast_to(None);
                    }
                }
            }
            Got::TvStatus(status) => {
                self.run.asking_tv = false;
                self.run.tv_asked = Some(Instant::now());
                if let Some(status) = status {
                    self.tv_said(&status);
                }
            }
            Got::TvSaid(error) => self.notice = Some(error.message),
        }
    }

    // While playing

    fn tick(&mut self) {
        self.ticks += 1;
        // The brushes should be there first, but the controls cannot wait for ever.
        self.ready |= self.ticks > 3;
        if self.ready && self.ticks < 40 && self.ticks.is_multiple_of(4) {
            roots::hide_slider_tips(self.window(), SLIDER_STEP);
        }
        let settings = settings();
        let flyout = roots::has_flyout(self.window());
        let closed = std::mem::replace(&mut self.flyout, flyout) && !flyout;
        let full_screen = self.frame.as_ref().is_some_and(|f| f.is_full_screen());
        self.hot.full_screen.set(full_screen);
        if self.run.tv.is_some() {
            self.ask_tv();
        } else if !self.run.over() && self.run.engine.is_some() {
            self.follow_engine(&settings, full_screen);
            if flyout || self.ticks.is_multiple_of(4) {
                self.refresh_tracks();
            }
            if closed {
                self.flyout_closed();
            }
        }
        if self.run.over() || self.run.engine.is_none() {
            self.run.buffered = 0.0;
        }
        self.look_for_parts(&settings);
        let run = &self.run;
        if let Some(media) = &self.media {
            media.show_time(run.position(), run.duration());
        }
        self.show_waiting();
        if self.run.playing && self.run.started() && self.run.last_save.elapsed() > SAVE_INTERVAL {
            self.save(false);
        }
        let run = &self.run;
        let quiet_for = self.hot.active.get().elapsed();
        // Time spent in a menu does not count.
        if self.over_bar || self.drag.is_some() || flyout || self.cast_panel {
            self.hot.active.set(Instant::now());
        } else if run.playing && run.started() && quiet_for > HIDE_DELAY {
            self.rest();
        } else if !run.playing
            && run.started()
            && !run.over()
            && run.elsewhere().is_none()
            && self.mode == Mode::Full
            && quiet_for > PAUSE_INFO_DELAY
            && settings.pause_info
            && !self.pause_info
        {
            self.rest();
            self.pause_info = true;
        }
    }

    fn follow_engine(&mut self, settings: &fernlight_core::storage::Settings, full_screen: bool) {
        let mut begins = false;
        let run = &mut self.run;
        let Some(engine) = &run.engine else { return };
        if let Some(seek) = run.pending_seek.take() {
            run.place.position.set(seek);
            engine.seek(seek);
            run.seeked = Some(Instant::now());
        }
        // The engines report the old position for a moment after a seek.
        else if run.seeked.is_none_or(|at| at.elapsed() > Duration::from_secs(1)) {
            begins = !run.place.started.get() && engine.has_picture();
            let time = engine.time();
            if (begins || run.place.started.get()) && time > 0 {
                run.place.position.set(time);
            }
        }
        let duration = engine.duration();
        if duration > 0 {
            run.place.duration.set(duration);
        }
        run.buffered = match engine.buffered_until() {
            Some(until) if duration > 0 => (until as f64 / duration as f64).clamp(0.0, 1.0),
            _ => 0.0,
        };
        run.shows_hdr = engine.shows_hdr();
        run.chapters = engine.chapters();
        if run.shown_style != settings.subtitles && engine.try_set_style(&settings.subtitles) {
            run.shown_style = settings.subtitles.clone();
        }
        if self.ticks.is_multiple_of(8) && settings.hdr && engine.is_mpv() {
            let screen = hdr::screen_of(self.hot.window.get());
            if screen != self.screen {
                self.screen = screen;
                engine.set_screen(screen);
            }
        }
        if engine.has_picture()
            && let (Some(shape), Some(frame)) = (engine.shape(), &self.frame)
        {
            frame.set_shape(shape);
        }
        let frames = engine.frames_per_second();
        if !full_screen {
            run.rate_matched = false;
        } else if !run.rate_matched && engine.has_picture() && settings.match_refresh_rate && frames > 0.0 {
            run.rate_matched = true;
            rate::suit(self.hot.window.get(), frames);
        }
        if begins {
            self.begin();
        }
    }

    /// The first picture is there.
    fn begin(&mut self) {
        self.run.place.started.set(true);
        self.hot.active.set(Instant::now());
        self.apply_volume();
        let run = &self.run;
        self.with_engine(|engine| {
            if run.chosen_spu == Some(OFF) {
                engine.select_subtitle(OFF);
            }
            if run.subtitle_delay != 0 {
                engine.set_subtitle_delay(run.subtitle_delay);
            }
            if run.audio_delay != 0 {
                engine.set_audio_delay(run.audio_delay);
            }
            if run.speed != 1.0 {
                engine.set_speed(run.speed);
            }
        });
        self.fit_picture();
        self.make_room(self.awake && self.mode == Mode::Full);
    }

    fn refresh_tracks(&mut self) {
        if let Some(engine) = &self.run.engine {
            (self.run.audio, self.run.subtitles) = (engine.audio_tracks(), engine.subtitle_tracks());
        }
    }

    /// What can be skipped now, and whether the next one can be offered.
    fn look_for_parts(&mut self, settings: &fernlight_core::storage::Settings) {
        let run = &mut self.run;
        let (position, duration) = (run.position(), run.duration());
        let shown = run.started() && !run.over() && self.mode == Mode::Full && run.elsewhere().is_none() && run.engine.is_some();
        run.skip = shown.then(|| SkipPart::at(&run.skips, position, duration).or_else(|| Chapter::skip(&run.chapters, position, duration))).flatten();
        run.offers_next = shown && run.has_next() && settings.offer_next && is_ending(run.skip, position, duration);
        if let Some((label @ ("Skip intro" | "Skip recap"), end)) = run.skip
            && run.playing
            && run.pending_seek.is_none()
            && settings.auto_skip
            && run.auto_skipped.insert(end)
        {
            self.seek_to(end);
            self.say_briefly(if label == "Skip intro" { "Skipped the intro" } else { "Skipped the recap" });
        }
    }

    fn show_waiting(&mut self) {
        let run = &mut self.run;
        run.waiting = !run.over()
            && if run.tv.is_some() { !run.tv_started } else { !run.started() || (run.playing && run.engine.as_ref().is_some_and(|e| e.is_waiting())) };
    }

    fn show_playing(&mut self, playing: bool) {
        self.run.playing = playing;
        // LibVLC forgets the volume until audio has started.
        if playing && self.run.tv.is_none() {
            self.apply_volume();
        } else if !playing && self.run.started() {
            self.save(false);
        }
        native::set_playing(playing && self.run.tv.is_none());
        if let Some(media) = &self.media {
            media.show_playing(playing);
        }
        if playing {
            self.run.place.report("start", false);
        } else if self.run.started() {
            self.run.place.report("pause", false);
        }
        self.wake();
    }

    fn save(&mut self, ended: bool) {
        self.run.last_save = Instant::now();
        self.run.place.save(ended);
    }

    fn failed(&mut self) {
        if self.run.chromecast.is_some() {
            self.notice = Some("The TV could not play this video, so it is back on this PC.".into());
            return self.cast_to(None);
        }
        if self.run.request.video.is_some() {
            return self.finish("YouTube stopped sending this video.".into(), "Try again", None);
        }
        services().resolver.forget();
        let reused = self.run.request.is_reused;
        if reused {
            services().sources.forget(&self.run.request.target);
        }
        let text = if reused { "The source from last time does not work any more." } else { "This source could not be played." };
        self.finish(text.into(), "Choose another source", None);
    }

    fn ended(&mut self) {
        let (position, duration) = (self.run.position(), self.run.duration());
        // To a player, a file that YouTube cuts off looks finished.
        if self.run.youtube.as_ref().is_some_and(|y| !y.is_live) && duration > 0 && (position as f64) < duration as f64 * 0.95 && duration - position > 15_000 {
            return self.failed();
        }
        self.save(true);
        self.run.place.report("stop", true);
        if let Some(video) = self.run.next_video.clone() {
            return self.go_on_with_video(video);
        }
        let small = self.mode != Mode::Full;
        if let Some(next) = self.run.next.clone().filter(|_| settings().auto_next && self.run.elsewhere().is_none()) {
            let unattended = self.unattended();
            let name = UpNext::Episode(next.clone()).name();
            if unattended < MOST_UNATTENDED {
                return self.go_on(next, unattended + 1, if small { 0 } else { NEXT_DELAY });
            }
            return self.finish(format!("Are you still watching? Up next: {name}"), "Go on", Some(UpNext::Episode(next)));
        }
        if self.mode == Mode::Mini {
            // The user is busy elsewhere in the app. Continue watching has the next step.
            self.run.place.over.set(true);
            self.done.clone().complete(PlayerMsg::Close);
            return;
        }
        match self.run.next.clone().map(UpNext::Episode) {
            Some(next) => self.finish(format!("Up next: {}", next.name()), "Choose a source", Some(next)),
            None => self.finish("Finished".into(), "", None),
        }
    }

    fn unattended(&self) -> u32 {
        if self.hot.attended.get() { 0 } else { self.run.request.unattended }
    }

    /// Counts down to the next video, or offers it.
    fn go_on_with_video(&mut self, next: YouTubeVideo) {
        let (unattended, small, goes) = (self.unattended(), self.mode != Mode::Full, settings().youtube_auto_next);
        let then = Some(UpNext::Video(next.clone()));
        if !goes && small {
            self.run.place.over.set(true);
            self.done.clone().complete(PlayerMsg::Close);
            return;
        }
        if !goes || unattended >= MOST_UNATTENDED_VIDEOS {
            let asks = if unattended >= MOST_UNATTENDED_VIDEOS { "Are you still watching? " } else { "" };
            self.finish(format!("{asks}Up next: {}", next.title), "Play now", then);
        } else {
            if small {
                self.run.place.over.set(true);
            } else {
                self.finish(String::new(), "Play now", then);
            }
            let left = if small { 0 } else { NEXT_DELAY };
            self.run.upcoming = Some(Upcoming { what: UpNext::Video(next), unattended: unattended + 1, left, found: None });
            if let Some(finished) = &mut self.run.finished {
                finished.stops = true;
            }
            self.show_count();
            self.go_on_if_ready();
        }
        if let Some(finished) = &mut self.run.finished {
            finished.cards = true;
        }
    }

    /// Counts down to the next episode while looking for a source like this one.
    fn go_on(&mut self, next: Episode, unattended: u32, left: u32) {
        let target = PlaybackTarget::episode(self.run.request.target.item.clone(), next.clone());
        self.run.place.over.set(true);
        self.show_playing(false);
        self.show_waiting();
        let what = UpNext::Episode(next);
        self.run.finished = Some(Finished { action: "Choose a source", then: Some(what.clone()), hidden: self.mode != Mode::Full, ..Default::default() });
        self.run.upcoming = Some(Upcoming { what, unattended, left, found: None });
        let services = services();
        match services.downloads.find(&target, &services.owner()) {
            Some(saved) => self.ask(async move { Got::NextSource(Some(saved.local())) }),
            None => {
                let wish = settings().wish(self.run.request.source.clone());
                self.ask(async move { Got::NextSource(services.addons.find_source(&target, wish, NEXT_SEARCH).await) });
            }
        }
        self.show_count();
    }

    fn show_count(&mut self) {
        let (Some(upcoming), Some(finished)) = (&self.run.upcoming, &mut self.run.finished) else { return };
        let name = upcoming.what.name();
        finished.text = if upcoming.left > 0 { format!("Up next in {} s: {name}", upcoming.left) } else { format!("Looking for a source: {name}") };
    }

    fn count_down(&mut self) {
        self.count = None;
        if let Some(upcoming) = &mut self.run.upcoming {
            upcoming.left = upcoming.left.saturating_sub(1);
            self.show_count();
            self.go_on_if_ready();
        }
    }

    fn go_on_if_ready(&mut self) {
        let Some(upcoming) = self.run.upcoming.take_if(|u| u.left == 0 && (u.found.is_some() || matches!(u.what, UpNext::Video(_)))) else { return };
        let unattended = upcoming.unattended;
        match upcoming.what {
            UpNext::Video(video) => tell(Msg::Play(PlayerRequest { stays: true, unattended, ..PlayerRequest::youtube(video) })),
            UpNext::Episode(next) => match upcoming.found.flatten() {
                Some(source) => {
                    let target = PlaybackTarget::episode(self.run.request.target.item.clone(), next);
                    tell(Msg::Play(PlayerRequest { stays: true, unattended, ..PlayerRequest::from_source(target, source, self.run.request.episodes.clone()) }));
                }
                None => {
                    let what = UpNext::Episode(next);
                    self.finish(format!("No source was found by itself for {}", what.name()), "Choose a source", Some(what));
                }
            },
        }
    }

    /// Starts the next one now. From the credits on, this one counts as watched.
    fn start_next(&mut self) {
        let finished = self.run.offers_next;
        if let Some(next) = self.run.next.clone() {
            self.start_episode(next, finished);
        } else if let Some(video) = self.run.next_video.clone() {
            if !self.run.over() {
                self.save(finished);
            }
            self.run.place.over.set(true); // So that closing this does not save the place again.
            self.run.upcoming = None;
            super::switch(&video);
        }
    }

    /// Leaves this episode for another of the same series, from a source like this one.
    fn start_episode(&mut self, episode: Episode, finished: bool) {
        if self.run.over() || self.run.elsewhere().is_some() {
            return;
        }
        self.save(finished);
        if self.run.started() {
            self.run.place.report("stop", finished);
        }
        self.close_engine();
        self.run.place.started.set(false);
        self.go_on(episode, 0, 0);
    }

    fn finish(&mut self, text: String, action: &'static str, then: Option<UpNext>) {
        self.run.place.over.set(true);
        self.show_playing(false);
        self.show_waiting();
        self.run.finished = Some(Finished { text, action, then, ..Default::default() });
        self.set_mode(Mode::Full);
    }

    fn finished_action(&mut self) {
        (self.count, self.run.upcoming) = (None, None);
        let then = self.run.finished.as_ref().and_then(|f| f.then.clone());
        match (&self.run.request.video, then) {
            (Some(_), Some(UpNext::Video(video))) => super::switch(&video),
            (Some(video), _) => super::switch(video),
            (None, Some(UpNext::Episode(episode))) => self.choose_source(Some(episode)),
            (None, _) => self.choose_source(None),
        }
    }

    // Commands

    fn obey(&mut self, command: Command) {
        match command {
            Command::TogglePlay => self.toggle_play(),
            Command::Back => self.jump(-JUMP_MS),
            Command::Forward => self.jump(JUMP_MS),
            Command::Louder => self.change_volume(5.0),
            Command::Quieter => self.change_volume(-5.0),
            Command::Mute => {
                if self.volume > 0.0 {
                    self.volume_before = self.volume;
                    self.set_volume(0.0);
                } else {
                    self.set_volume(if self.volume_before > 0.0 { self.volume_before } else { 50.0 });
                }
            }
            Command::Subtitles => self.switch_subtitles(),
            Command::Audio => self.switch_audio(),
            Command::Next => self.start_next(),
            Command::Slower => self.change_speed(false),
            Command::Faster => self.change_speed(true),
            Command::PictureInPicture => self.set_mode(Mode::PictureInPicture),
            Command::FullScreen => self.toggle_full_screen(),
            Command::ToFull => self.set_mode(Mode::Full),
        }
    }

    fn toggle_play(&mut self) {
        if self.run.over() {
            return;
        }
        let playing = self.run.playing;
        if self.run.tv.is_some() {
            self.tell_tv(async move |tv| if playing { tv.pause().await } else { tv.play().await });
        } else {
            self.with_engine(|e| e.toggle_pause());
        }
    }

    fn jump(&mut self, by: i64) {
        self.seek_to(self.run.pending_seek.unwrap_or(self.run.position()) + by);
    }

    fn seek_to(&mut self, to: i64) {
        let duration = self.run.duration();
        if duration <= 0 || self.run.over() {
            return;
        }
        let to = to.clamp(0, (duration - 1000).max(0));
        self.run.place.position.set(to);
        if self.run.tv.is_some() {
            self.run.seeked = Some(Instant::now());
            self.tell_tv(async move |tv| tv.seek(Duration::from_millis(to as u64)).await);
        } else {
            self.run.pending_seek = Some(to);
        }
    }

    fn toggle_full_screen(&mut self) {
        if self.mode == Mode::Full
            && let Some(frame) = &self.frame
        {
            frame.set_full_screen(!frame.is_full_screen());
            self.hot.full_screen.set(frame.is_full_screen());
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        let Some(frame) = self.frame.clone().filter(|_| mode != self.mode) else { return };
        if self.mode == Mode::Full {
            tell(Msg::PlayerLeft);
        }
        (self.mode, self.pointer_in, self.over_bar, self.run.hovered) = (mode, false, false, None);
        self.hot.mode.set(mode);
        frame.set_mode(mode);
        self.wake();
    }

    /// Leaves full screen first, and then the player.
    fn go_back(&mut self) {
        if self.frame.as_ref().is_some_and(|f| f.is_full_screen()) {
            self.toggle_full_screen();
        } else {
            self.done.clone().complete(PlayerMsg::Close);
        }
    }

    fn set_volume(&mut self, volume: f64) {
        self.volume = volume.clamp(0.0, 100.0);
        self.apply_volume();
    }

    fn change_volume(&mut self, step: f64) {
        self.set_volume(self.volume + step);
        self.say_briefly(format!("Volume {} %", self.volume as i32));
    }

    fn apply_volume(&mut self) {
        if self.run.tv.is_some() {
            let volume = self.volume as i32;
            self.tell_tv(async move |tv| tv.set_volume(volume).await);
        } else {
            self.with_engine(|e| e.set_volume((self.volume * self.boost / 100.0) as i32));
        }
    }

    fn fit_picture(&self) {
        if self.size.1 > 0.0 {
            self.with_engine(|e| e.set_fit(self.run.fit, self.size.0, self.size.1));
        }
    }

    /// Says something over the picture for a moment.
    fn say_briefly(&mut self, text: impl Into<String>) {
        (self.badge, self.flash) = (Some(text.into()), None);
    }

    fn change_speed(&mut self, up: bool) {
        if self.run.tv.is_some() || self.run.engine.is_none() {
            return;
        }
        let at = SPEEDS.iter().position(|s| *s == self.run.speed).unwrap_or(2);
        let to = if up { (at + 1).min(SPEEDS.len() - 1) } else { at.saturating_sub(1) };
        self.run.speed = SPEEDS[to];
        self.with_engine(|e| e.set_speed(SPEEDS[to]));
        self.say_briefly(format!("{}×", SPEEDS[to]));
    }

    fn speed_up(&mut self) {
        self.hold = None;
        if self.run.engine.is_none() || !self.run.playing {
            return;
        }
        let speed = settings().hold_speed;
        (self.held, self.faster) = (true, true);
        self.with_engine(|e| e.set_speed(speed));
        self.badge = Some(format!("{speed}×"));
    }

    fn released(&mut self, context: &Ctx) {
        self.hold = None;
        if self.faster {
            (self.faster, self.badge) = (false, None);
            self.with_engine(|e| e.set_speed(self.run.speed));
        }
        // Letting go after speeding up is not a click.
        if self.held {
            self.held = false;
        } else if self.mode == Mode::Full && !self.run.over() {
            // Waits to see whether a second click follows, which means full screen instead.
            self.click = if self.click.is_none() { Some(context.set_timeout(CLICK, PlayerMsg::Clicked)) } else { None };
        }
    }

    /// Without an episode, the user wants another source for this one.
    fn choose_source(&mut self, episode: Option<Episode>) {
        (self.count, self.run.upcoming) = (None, None);
        if self.run.playing {
            self.toggle_play();
        }
        let ask = episode.is_none();
        let request = &self.run.request;
        let target = episode.map_or_else(|| request.target.clone(), |e| PlaybackTarget::episode(request.target.item.clone(), e));
        let sources = SourcesRequest { target, episodes: request.episodes.clone(), ask, save: false };
        if let Some(frame) = &self.frame {
            frame.set_full_screen(false);
        }
        tell(Msg::ComeForward);
        tell(Msg::Sources(sources));
    }

    fn choose_episode(&mut self, episode: Episode) {
        native::press(VK_ESCAPE); // Closes the panel, which reactor has no way to do.
        if episode.id == self.run.request.target.video_id {
        } else if self.run.elsewhere().is_some() {
            self.notice = Some("Come back to this PC first to change the episode.".into());
        } else if self.run.over() {
            self.choose_source(Some(episode));
        } else {
            self.start_episode(episode, false);
        }
    }

    fn media_pressed(&mut self, button: MediaButton) {
        self.hot.attended.set(true);
        match button {
            MediaButton::Play if !self.run.playing => self.toggle_play(),
            MediaButton::Pause if self.run.playing => self.toggle_play(),
            MediaButton::Stop => {
                self.done.clone().complete(PlayerMsg::Close);
            }
            MediaButton::Next => self.start_next(),
            MediaButton::FastForward => self.jump(JUMP_MS),
            MediaButton::Rewind => self.jump(-JUMP_MS),
            _ => {}
        }
    }

    fn pad(&mut self, button: GamepadButtons) {
        self.hot.attended.set(true);
        self.wake();
        if self.run.over() || self.cast_panel || roots::has_flyout(self.window()) {
            // The keyboard's own keys work in menus and on the buttons at the end.
            let key = match button {
                GamepadButtons::B if self.run.over() => {
                    self.done.clone().complete(PlayerMsg::Close);
                    return;
                }
                GamepadButtons::DPadUp => VK_UP,
                GamepadButtons::DPadDown => VK_DOWN,
                GamepadButtons::DPadLeft => VK_LEFT,
                GamepadButtons::DPadRight => VK_RIGHT,
                GamepadButtons::A => VK_RETURN,
                GamepadButtons::B => VK_ESCAPE,
                _ => return,
            };
            // Something has to have the focus before the keys can move it.
            native::press(if roots::is_on_button(self.window()) || roots::has_flyout(self.window()) { key } else { VK_TAB });
            return;
        }
        match button {
            GamepadButtons::A => self.toggle_play(),
            GamepadButtons::B => self.go_back(),
            GamepadButtons::X => self.switch_subtitles(),
            GamepadButtons::Y => self.start_next(),
            GamepadButtons::View | GamepadButtons::Menu => self.toggle_full_screen(),
            GamepadButtons::RightShoulder => {
                if let Some((_, to)) = self.run.skip {
                    self.seek_to(to);
                }
            }
            GamepadButtons::DPadLeft => self.jump(-JUMP_MS),
            GamepadButtons::DPadRight => self.jump(JUMP_MS),
            GamepadButtons::DPadUp => self.change_volume(5.0),
            GamepadButtons::DPadDown => self.change_volume(-5.0),
            _ => {}
        }
    }

    /// Subtitle files belong to this video. Another video takes its place.
    fn dropped(&mut self, path: String) {
        if !is_subtitle(&path) {
            shell::open_file(&path);
        } else if self.run.tv.is_none() && !self.run.over() {
            let name = file_name(&path).to_owned();
            let track = SubtitleTrack { url: file_url(&path), language: "Your files".into(), name: Some(name.clone()) };
            self.run.addon_subtitles.insert(0, track.clone());
            self.choose_file(track);
            self.say_briefly(name);
        }
    }

    // Tracks

    /// Turns subtitles off, or on again with those from before. At first it takes the first there are.
    fn switch_subtitles(&mut self) {
        if self.run.tv.is_some() || self.run.engine.is_none() {
            return;
        }
        self.refresh_tracks();
        let shown = self.run.chosen_subtitle.clone().map(Again::File).or_else(|| self.run.subtitles.iter().find(|t| t.selected).map(|t| Again::Track(t.id)));
        if shown.is_some() {
            self.run.subtitles_again = shown;
            self.choose_track(OFF);
            return self.say_briefly("Subtitles off");
        }
        let first = || self.run.subtitles.first().map(|t| Again::Track(t.id)).or_else(|| self.run.other_subtitles().into_iter().next().map(Again::File));
        match self.run.subtitles_again.clone().or_else(first) {
            Some(Again::Track(id)) => self.choose_track(id),
            Some(Again::File(file)) => self.choose_file(file),
            None => return self.say_briefly("No subtitles"),
        }
        self.say_briefly("Subtitles on");
    }

    fn switch_audio(&mut self) {
        self.refresh_tracks();
        if self.run.tv.is_some() || self.run.engine.is_none() || self.run.audio.len() < 2 {
            return;
        }
        let at = self.run.audio.iter().position(|t| t.selected).map_or(0, |at| (at + 1) % self.run.audio.len());
        let next = self.run.audio[at].clone();
        self.run.chosen_audio = Some(next.id);
        self.with_engine(|e| e.select_audio(next.id));
        self.say_briefly(next.name);
    }

    fn choose_track(&mut self, id: i64) {
        (self.run.chosen_subtitle, self.run.chosen_spu) = (None, Some(id));
        self.with_engine(|e| e.select_subtitle(id));
        self.refresh_tracks();
        self.forget_match();
    }

    fn choose_file(&mut self, track: SubtitleTrack) {
        if let Some(mut youtube) = self.run.youtube.take_if(|y| y.captions.contains(&track)) {
            self.run.opening = true;
            // The player already has its address, so nobody misses this meanwhile.
            return self.ask(async move {
                let loaded = youtube.load(&track).await;
                Got::Captions(youtube, loaded)
            });
        }
        self.use_file(track);
    }

    fn use_file(&mut self, track: SubtitleTrack) {
        self.with_engine(|e| e.add_subtitle(&track));
        (self.run.chosen_subtitle, self.run.chosen_spu) = (Some(track), None);
        self.forget_match();
    }

    fn forget_match(&mut self) {
        if !self.run.syncing {
            self.run.sync_text = None;
        }
    }

    fn set_subtitle_delay(&mut self, delay: i32) {
        let delay = delay.clamp(-MOST_DELAY, MOST_DELAY);
        self.run.subtitle_delay = delay;
        self.with_engine(|e| e.set_subtitle_delay(delay));
    }

    /// LibVLC needs to start again to show a new style. mpv has already changed it.
    fn flyout_closed(&mut self) {
        if self.run.started() && self.run.elsewhere().is_none() && self.run.shown_style != settings().subtitles {
            self.reopen();
        }
    }

    /// Compares when people speak with when the subtitles show text.
    fn match_subtitles(&mut self) {
        let (position, duration) = (self.run.position(), self.run.duration());
        let Some(track) = self.run.chosen_subtitle.clone().filter(|_| !self.run.syncing && duration > 0) else { return };
        self.run.syncing = true;
        self.run.sync_text = Some("Listening to some minutes of the video. This can take a while, and the video goes on meanwhile.");
        let start = (position - 30_000).clamp(0, (duration - SYNC_LENGTH - 10_000).max(0));
        let length = Duration::from_millis(SYNC_LENGTH.min(duration - start - 5_000).max(1) as u64);
        let sound = self.run.youtube.as_ref().and_then(|y| y.sound_url.clone()).unwrap_or_else(|| self.run.url());
        let headers = self.run.source.as_ref().map(|s| s.request_headers.clone()).unwrap_or_default();
        let given_up = self.run.given_up.clone();
        self.ask(async move {
            const UNREADABLE: &str = "The subtitle file or the sound could not be read.";
            let unreadable = |error: String| {
                log(error);
                UNREADABLE
            };
            let find = async {
                let file = match path_of(&track.url) {
                    Some(path) => tokio::fs::read(path).await.map_err(|e| unreadable(e.to_string()))?,
                    None => {
                        let http = &services().account_http;
                        let answer = http.send(http.get(&track.url)).await.map_err(|_| UNREADABLE)?;
                        read_all(answer, 20 << 20).await.map_err(|_| UNREADABLE)?
                    }
                };
                let cues = Cue::read(&file);
                if cues.is_empty() {
                    return Err("This kind of subtitle file cannot be matched.");
                }
                tokio::task::spawn_blocking(move || {
                    match read_sound(&sound, &headers, start, length, &DATA_FOLDER.join("sound"), SYNC_LIMIT, &given_up).map_err(unreadable)? {
                        None => Err("The sound could not be read in time, so nothing was changed."),
                        Some(heard) => find_delay(&heard.samples, heard.start_ms, &cues)
                            .ok_or("There was no clear match, so nothing was changed. A scene with more speech may help."),
                    }
                })
                .await
                .unwrap_or(Err(UNREADABLE))
            };
            let result = find.await;
            Got::Matched(track.url, result)
        });
    }

    // The timeline

    pub fn slider_width(&self) -> f64 {
        (self.size.0 - 56.0).max(0.0)
    }

    /// Where a time is on the slider. The slider's thumb stops 10 pixels before each end.
    pub fn place_of(&self, milliseconds: i64) -> f64 {
        10.0 + milliseconds as f64 / self.run.duration().max(1) as f64 * (self.slider_width() - 20.0).max(0.0)
    }

    fn hover(&mut self, at: Option<f64>) {
        let (width, duration) = (self.slider_width(), self.run.duration());
        self.run.hovered = at.filter(|_| duration > 0 && width > 20.0).map(|x| (((x - 10.0) / (width - 20.0)).clamp(0.0, 1.0) * duration as f64) as i64);
        self.run.wanted_preview = None;
        self.run.preview = None;
        let run = &self.run;
        // A torrent would have to fetch other parts than those that are needed next, and YouTube does not like many requests.
        let Some(hovered) = run.hovered.filter(|_| {
            settings().previews && run.torrent.is_none() && run.request.video.is_none() && run.elsewhere().is_none() && run.started() && !native::saves_energy()
        }) else {
            return;
        };
        if let Some(known) = run.previews.as_ref().and_then(|p| p.find(hovered)) {
            self.run.preview = Some(EncodedImage::new(known));
            return;
        }
        self.run.wanted_preview = Some(hovered);
        if !self.run.previewing {
            self.run.previewing = true;
            // Someone who only passes by needs none.
            self.ask(async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                Got::WantPreview
            });
        }
    }

    /// Gets one picture at a time, always the one that was asked for last.
    fn load_preview(&mut self) {
        let Some(wanted) = self.run.wanted_preview.take() else { return };
        self.run.previewing = true;
        let (url, source) = (self.run.url(), self.run.source.as_ref());
        let headers = source.map(|s| s.request_headers.clone()).unwrap_or_default();
        let maker = self.run.previews.get_or_insert_with(|| Arc::new(PreviewMaker::new(url, headers))).clone();
        self.ask(async move {
            let picture = tokio::task::spawn_blocking(move || maker.get(wanted)).await.ok().flatten();
            Got::Preview(PreviewMaker::step(wanted), picture)
        });
    }

    // Casting

    /// Looks for devices only when asked, because Windows may then ask to allow the app on the network.
    fn search_tvs(&mut self) {
        if self.chromecast_search.is_none() {
            let done = self.done.clone();
            let search = ChromecastSearch::new(move |device| {
                done.clone().complete(PlayerMsg::FoundChromecast(device));
            });
            self.chromecast_search = search.map_err(log).ok();
        }
        if !self.searching_tvs {
            self.searching_tvs = true;
            let done = self.done.clone();
            self.tv_search = Some(job(self.done.clone(), async move {
                let found = |device| {
                    done.clone().complete(PlayerMsg::FoundTv(Box::new(device)));
                };
                within(TV_SEARCH, dlna::discover(&services().cast_http, found)).await;
                PlayerMsg::TvSearchOver
            }));
        }
    }

    /// Moves playback to a Chromecast, or back to this PC.
    fn cast_to(&mut self, device: Option<Arc<Chromecast>>) {
        self.cast_panel = false;
        self.hot.panel.set(false);
        if self.run.over() {
            return;
        }
        if let Some(tv) = self.run.tv.take() {
            stop_tv(tv);
        }
        self.run.chromecast = device;
        self.reopen();
    }

    fn cast_to_tv(&mut self, device: DlnaDevice) {
        self.cast_panel = false;
        self.hot.panel.set(false);
        if self.run.over() {
            return;
        }
        if let Some(tv) = self.run.tv.take() {
            stop_tv(tv);
        }
        self.run.chromecast = None;
        self.run.place.started.set(false);
        self.close_engine();
        self.run.tv_opening = true;
        let run = &self.run;
        let url = run.url();
        let headers = run.source.as_ref().map(|s| s.request_headers.clone()).unwrap_or_default();
        let source = match path_of(&url) {
            Some(path) => RelaySource::File(path),
            None => RelaySource::Web { url: url.clone(), headers, http: services().stream_http.clone() },
        };
        let name = run.source.as_ref().and_then(|s| s.file_name.clone()).or_else(|| run.torrent.as_ref().map(|t| t.file_name.clone()));
        let name = name.unwrap_or_else(|| fernlight_core::util::web(&url).map_or(url, |u| u.path().to_owned()));
        let (title, from) = (run.request.target.item.name.clone(), Duration::from_millis(run.position().max(0) as u64));
        self.ask(async move { Got::Tv(CastSession::start(device, source, &name, &title, from).await) });
    }

    fn tell_tv<F: Future<Output = Result<()>> + Send>(&self, act: impl FnOnce(DlnaDevice) -> F + Send + 'static)
    where
        F: 'static,
    {
        let Some(tv) = &self.run.tv else { return };
        let (work, done, run) = (act(tv.device.clone()), self.done.clone(), self.run.id);
        spawn(async move {
            if let Err(error) = work.await {
                done.complete(PlayerMsg::Of(run, Box::new(Got::TvSaid(error))));
            }
        });
    }

    fn ask_tv(&mut self) {
        let Some(tv) = self.run.tv.as_ref().filter(|_| !self.run.asking_tv && self.run.tv_asked.is_none_or(|at| at.elapsed() > Duration::from_millis(750))) else {
            return;
        };
        let device = tv.device.clone();
        self.run.asking_tv = true;
        // One lost answer is normal. The next tick asks again.
        self.ask(async move { Got::TvStatus(device.status().await.ok()) });
    }

    fn tv_said(&mut self, status: &CastStatus) {
        if self.run.tv.is_none() {
            return;
        }
        let run = &mut self.run;
        if !status.duration.is_zero() {
            run.place.duration.set(status.duration.as_millis() as i64);
        }
        if status.is_playing() {
            run.tv_started = true;
            run.place.started.set(true);
        }
        let recent = run.seeked.is_some_and(|at| at.elapsed() < Duration::from_secs(3));
        if run.tv_started && !status.is_stopped() && !status.position.is_zero() && !recent {
            run.place.position.set(status.position.as_millis() as i64);
        }
        if status.is_playing() != run.playing {
            self.show_playing(status.is_playing());
        }
        if self.run.tv_started && status.is_stopped() {
            // Stopped near the end means finished. Earlier, someone stopped it with the TV's own remote.
            if rules::is_complete(self.run.position(), self.run.duration(), false) {
                self.run.tv = None;
                self.ended();
            } else {
                self.cast_to(None);
            }
        }
    }

    // Showing and hiding the controls

    fn wake(&mut self) {
        self.hot.active.set(Instant::now());
        self.pause_info = false;
        if !self.awake {
            self.awake = true;
            if let Some(frame) = &self.frame {
                frame.show_buttons(true);
            }
            roots::hide_pointer(self.window(), false);
        }
        self.make_room(self.mode == Mode::Full);
    }

    fn rest(&mut self) {
        if self.mode != Mode::Full || !self.awake {
            return;
        }
        self.awake = false;
        if let Some(frame) = &self.frame {
            frame.show_buttons(false);
        }
        roots::hide_pointer(self.window(), true);
        self.make_room(false);
    }

    fn make_room(&mut self, room: bool) {
        if let Some(engine) = &self.run.engine
            && room != std::mem::replace(&mut self.run.made_room, room)
        {
            engine.make_room(room);
        }
    }

    /// Tells others what they need to know at once.
    fn publish(&self) {
        let (hot, run) = (&self.hot, &self.run);
        hot.awake.set(self.awake && !self.pause_info);
        hot.has_next.set(run.has_next());
        hot.casts.set(run.elsewhere().is_some());
        hot.over.set(run.over());
        if let Some(taskbar) = &self.taskbar {
            let button = |icon, tip: &str, enabled| TaskButton { icon, tip: tip.into(), enabled };
            taskbar.set_buttons(vec![
                button("taskbar-back.ico", "Back 10 seconds", true),
                if run.playing { button("taskbar-pause.ico", "Pause", true) } else { button("taskbar-play.ico", "Play", true) },
                button("taskbar-forward.ico", "Forward 10 seconds", true),
                button("taskbar-next.ico", if run.request.video.is_none() { "Next episode" } else { "Next video" }, run.has_next()),
            ]);
        }
    }

    /// Answers at once whether a key is for the player.
    pub fn keys(&self, sender: LocalSender<PlayerMsg>) -> RoutedCallback<KeyEventInfo> {
        let hot = self.hot.clone();
        RoutedCallback::new(move |info: KeyEventInfo| {
            let key = info.key.0;
            if pad::is_pad_key(key) {
                return true;
            }
            hot.attended.set(true);
            hot.active.set(Instant::now());
            if !hot.awake.get() {
                sender.send(PlayerMsg::Woken);
            }
            if hot.panel.get() && key == 0x1B {
                sender.send(PlayerMsg::CastPanel(false));
                return true;
            }
            // Leave the keys alone while a menu or panel is open, or a control that uses them has focus.
            if hot.panel.get() || info.status.is_menu_down || roots::has_flyout(hot.window.get()) {
                return false;
            }
            match command(key, &hot, roots::is_on_button_by_key(hot.window.get())) {
                Some(command) => {
                    sender.send(PlayerMsg::Do(command));
                    true
                }
                None => false,
            }
        })
    }
}

impl Drop for PlayerView {
    fn drop(&mut self) {
        if !self.hot.closing.get() {
            self.put_away();
        }
    }
}

/// Without a mark for the credits, the last moments have to do.
fn is_ending(skip: Option<(&str, i64)>, position: i64, duration: i64) -> bool {
    match skip {
        Some(("Skip credits", to)) => to > duration - 60_000,
        _ => duration > 0 && duration - position <= 90_000.min(duration / 20),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_the_next_one_near_the_end() {
        assert!(is_ending(Some(("Skip credits", 3_600_000)), 3_300_000, 3_600_000));
        assert!(!is_ending(Some(("Skip credits", 3_400_000)), 3_300_000, 3_600_000));
        assert!(is_ending(None, 3_520_000, 3_600_000));
        assert!(!is_ending(None, 3_500_000, 3_600_000));
        assert!(!is_ending(None, 0, 0));
    }

    #[test]
    fn keys_follow_what_is_shown() {
        let hot = Hot {
            window: Cell::default(),
            mode: Cell::default(),
            full_screen: Cell::default(),
            on_volume: Cell::default(),
            has_next: Cell::default(),
            casts: Cell::default(),
            panel: Cell::default(),
            over: Cell::default(),
            awake: Cell::default(),
            active: Cell::new(Instant::now()),
            pointer: Cell::default(),
            attended: Cell::default(),
            closing: Cell::default(),
        };
        assert_eq!(command(0x20, &hot, false), Some(Command::TogglePlay));
        assert_eq!(command(0x20, &hot, true), None);
        assert_eq!(command(0x4E, &hot, false), None);
        assert_eq!(command(0x1B, &hot, false), None);
        hot.mode.set(Mode::PictureInPicture);
        assert_eq!(command(0x1B, &hot, false), Some(Command::ToFull));
        assert_eq!(command(0x50, &hot, false), None);
        hot.on_volume.set(true);
        assert_eq!(command(0x25, &hot, false), None);
    }
}
