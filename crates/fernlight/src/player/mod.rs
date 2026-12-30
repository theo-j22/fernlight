//! Playing videos, in a window of their own.

pub mod engine;
mod frame;
pub mod hdr;
mod layout;
mod media;
pub mod mpv;
pub mod other;
mod rate;
mod view;
pub mod vlc;

use std::collections::BTreeMap;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use fernlight_core::models::{Episode, StreamSource};
use fernlight_core::progress::{PlaybackTarget, rules};
use fernlight_core::youtube::YouTubeVideo;
use windows_reactor::{ComponentCompletion, ComponentContext, LocalSender, WindowPolicy, WindowTheme};

use self::frame::Frame;
use self::view::{PlayerMsg, PlayerView};
use crate::native;
use crate::services::{now, services, settings};
use crate::shell::{Msg, Shell, tell};

/// What to play.
#[derive(Clone, PartialEq)]
pub struct PlayerRequest {
    pub target: PlaybackTarget,
    /// Empty if it is not known yet, as for torrents and YouTube.
    pub url: String,
    pub source: Option<StreamSource>,
    pub episodes: Arc<Vec<Episode>>,
    /// The source is the one from last time, whose link may have expired.
    pub is_reused: bool,
    /// What to play from YouTube, which then takes the place of an address.
    pub video: Option<YouTubeVideo>,
    /// How many episodes have followed by themselves since the user last did something.
    pub unattended: u32,
    /// It takes the place of the video that is playing, in the same window.
    pub stays: bool,
}

impl PlayerRequest {
    pub fn new(target: PlaybackTarget, url: String) -> Self {
        Self { target, url, source: None, episodes: Arc::default(), is_reused: false, video: None, unattended: 0, stays: false }
    }

    pub fn from_source(target: PlaybackTarget, source: StreamSource, episodes: Arc<Vec<Episode>>) -> Self {
        let url = source.url.clone().unwrap_or_default();
        Self { source: Some(source), episodes, ..Self::new(target, url) }
    }

    pub fn youtube(video: YouTubeVideo) -> Self {
        Self { video: Some(video.clone()), ..Self::new(video.target(), String::new()) }
    }

    /// The video is a file on this PC.
    pub fn is_local(&self) -> bool {
        self.url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:"))
    }

    pub fn headers(&self) -> BTreeMap<String, String> {
        self.source.as_ref().map(|s| s.request_headers.clone()).unwrap_or_default()
    }
}

/// Notes which source was used, so that it can be used again.
pub fn remember(request: &PlayerRequest) {
    if let Some(source) = &request.source
        && !request.is_local()
        && !request.target.item.is_loose()
        && settings().reuse_hours > 0
    {
        services().sources.remember(&request.target, source, now());
    }
}

/// Plays another video of YouTube in place of the present one.
pub fn switch(video: &YouTubeVideo) {
    tell(Msg::Play(PlayerRequest { stays: true, ..PlayerRequest::youtube(video.clone()) }));
}

/// How far a video is, and whether anyone should hear of it.
pub struct Place {
    target: PlaybackTarget,
    pub position: Cell<i64>,
    pub duration: Cell<i64>,
    /// The first picture has been shown.
    pub started: Cell<bool>,
    /// Nothing is left to play.
    pub over: Cell<bool>,
    /// It will not be there again.
    pub live: Cell<bool>,
    left: Cell<bool>,
}

impl Place {
    fn new(target: PlaybackTarget) -> Self {
        Self {
            target,
            position: Cell::default(),
            duration: Cell::default(),
            started: Cell::default(),
            over: Cell::default(),
            live: Cell::default(),
            left: Cell::default(),
        }
    }

    pub fn save(&self, ended: bool) {
        if !self.live.get() && !self.left.get() {
            services().progress.record(&self.target, self.position.get(), self.duration.get(), ended, now());
        }
    }

    /// Tells Trakt, if the user has connected it. Short clips such as notices from an add-on do not count.
    pub fn report(&self, action: &'static str, ended: bool) {
        let (position, duration) = (self.position.get(), self.duration.get());
        if duration > 0 && !rules::should_store(position, duration, true) {
            return;
        }
        let percent = if ended {
            100.0
        } else if duration > 0 {
            100.0 * position as f64 / duration as f64
        } else {
            0.0
        };
        services().trakt.report(action, &self.target, percent);
    }

    /// The user goes elsewhere. Calling it again does nothing.
    pub fn leave(&self) {
        if self.left.get() {
            return;
        }
        if !self.over.get() {
            self.save(false);
            if self.started.get() {
                self.report("stop", false);
            }
        }
        self.left.set(true);
        services().sync.send_soon();
        native::set_playing(false);
    }
}

/// The window that is open.
struct Open {
    request: PlayerRequest,
    place: Rc<Place>,
    frame: Option<Rc<Frame>>,
    sender: LocalSender<PlayerMsg>,
}

thread_local! {
    static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) };
}

static VOICE: Mutex<Option<ComponentCompletion<PlayerMsg>>> = Mutex::new(None);

/// Says something in the player, from any thread.
pub fn say(text: String) {
    let voice = VOICE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(voice) = voice {
        voice.complete(PlayerMsg::Say(text));
    }
}

pub fn open(request: PlayerRequest, context: &ComponentContext<Shell>) {
    let title = format!("{} - Fernlight", request.target.item.name);
    context.open_window_with_policy::<PlayerView>(request, WindowPolicy::new().title(title).theme(WindowTheme::Dark));
}

/// Plays another video in the window that is open. Gives the request back if there is none.
pub fn swap(request: PlayerRequest) -> Option<PlayerRequest> {
    OPEN.with_borrow(|open| match open {
        Some(open) => {
            open.sender.send(PlayerMsg::Swap(Box::new(request)));
            None
        }
        None => Some(request),
    })
}

/// Closes the player. The place in the video is saved before this returns.
pub fn close() {
    if let Some(open) = OPEN.take() {
        open.place.leave();
        open.sender.send(PlayerMsg::Close);
    }
}

pub fn close_if(test: impl Fn(&PlayerRequest) -> bool) {
    if OPEN.with_borrow(|open| open.as_ref().is_some_and(|o| test(&o.request))) {
        close();
    }
}

/// Keeps the mini player in its corner.
pub fn dock() {
    let frame = OPEN.with_borrow(|open| open.as_ref().and_then(|o| o.frame.clone()));
    if let Some(frame) = frame {
        frame.dock();
    }
}

/// A window has closed by itself.
fn forget(place: &Rc<Place>) {
    OPEN.with_borrow_mut(|open| {
        if open.as_ref().is_some_and(|o| Rc::ptr_eq(&o.place, place)) {
            *open = None;
        }
    });
}
