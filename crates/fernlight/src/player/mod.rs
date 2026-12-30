//! Playing videos, in a window of their own.

pub mod hdr;
pub mod mpv;
pub mod other;

use std::collections::BTreeMap;
use std::sync::Arc;

use fernlight_core::models::{Episode, StreamSource};
use fernlight_core::progress::PlaybackTarget;
use fernlight_core::youtube::YouTubeVideo;
use windows_reactor::ComponentContext;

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

pub fn open(_request: PlayerRequest, _context: &ComponentContext<Shell>) {}
pub fn close() {}
pub fn close_if(_test: impl Fn(&PlayerRequest) -> bool) {}
pub fn dock() {}
