//! The media keys, and the video in Windows' own controls on the volume panel and the lock screen.

use std::cell::Cell;
use std::time::{Duration, Instant};

use fernlight_core::progress::PlaybackTarget;
use fernlight_core::storage::log;
use fernlight_core::youtube::certain_picture;
use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
use windows::Media::*;
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows_core::{HSTRING, Result};

pub use windows::Media::SystemMediaTransportControlsButton as MediaButton;

const TIME_STEP: Duration = Duration::from_secs(5);

pub struct MediaControls {
    controls: SystemMediaTransportControls,
    shown: Cell<Option<(Instant, i64)>>,
}

impl MediaControls {
    /// Both functions are called on a thread of Windows. The player works without any of this.
    pub fn new(window: HWND, pressed: impl Fn(MediaButton) + Send + Sync + 'static, seek: impl Fn(i64) + Send + Sync + 'static) -> Option<Self> {
        let make = || -> Result<Self> {
            let factory = windows_core::factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
            // SAFETY: the window lives.
            let controls: SystemMediaTransportControls = unsafe { factory.GetForWindow(window) }?;
            controls.SetIsPlayEnabled(true)?;
            controls.SetIsPauseEnabled(true)?;
            controls.SetIsStopEnabled(true)?;
            controls.SetIsRewindEnabled(true)?;
            controls.SetIsFastForwardEnabled(true)?;
            controls.ButtonPressed(&TypedEventHandler::new(move |_, args: windows_core::Ref<SystemMediaTransportControlsButtonPressedEventArgs>| {
                if let Some(args) = args.as_ref() {
                    pressed(args.Button()?);
                }
                Ok(())
            }))?;
            controls.PlaybackPositionChangeRequested(&TypedEventHandler::new(move |_, args: windows_core::Ref<PlaybackPositionChangeRequestedEventArgs>| {
                if let Some(args) = args.as_ref() {
                    seek(args.RequestedPlaybackPosition()?.duration / 10_000);
                }
                Ok(())
            }))?;
            Ok(Self { controls, shown: Cell::new(None) })
        };
        make().map_err(log).ok()
    }

    pub fn show(&self, target: &PlaybackTarget, has_next: bool) {
        let show = || -> Result<()> {
            self.controls.SetIsNextEnabled(has_next)?;
            let display = self.controls.DisplayUpdater()?;
            display.ClearAll()?;
            display.SetType(MediaPlaybackType::Video)?;
            let about = display.VideoProperties()?;
            about.SetTitle(&HSTRING::from(&target.item.name))?;
            about.SetSubtitle(&HSTRING::from(target.subtitle()))?;
            let item = &target.item;
            let picture =
                if item.kind == "youtube" { Some(certain_picture(&target.video_id)) } else { item.poster.clone().or_else(|| item.background.clone()) };
            if let Some(picture) = picture.filter(|p| fernlight_core::util::web(p).is_some()) {
                display.SetThumbnail(&RandomAccessStreamReference::CreateFromUri(&Uri::CreateUri(&HSTRING::from(picture))?)?)?;
            }
            display.Update()
        };
        show().unwrap_or_else(log);
    }

    pub fn show_playing(&self, playing: bool) {
        self.controls.SetPlaybackStatus(if playing { MediaPlaybackStatus::Playing } else { MediaPlaybackStatus::Paused }).ok();
        self.shown.set(None);
    }

    /// Windows counts on by itself, so it only needs to hear now and then.
    pub fn show_time(&self, position: i64, duration: i64) {
        let recent = |(at, time): (Instant, i64)| at.elapsed() < TIME_STEP && (position - time).abs() < 2 * TIME_STEP.as_millis() as i64;
        if duration <= 0 || self.shown.get().is_some_and(recent) {
            return;
        }
        self.shown.set(Some((Instant::now(), position)));
        let span = |milliseconds: i64| TimeSpan { duration: milliseconds * 10_000 };
        let show = || -> Result<()> {
            let line = SystemMediaTransportControlsTimelineProperties::new()?;
            line.SetStartTime(span(0))?;
            line.SetMinSeekTime(span(0))?;
            line.SetMaxSeekTime(span(duration))?;
            line.SetEndTime(span(duration))?;
            line.SetPosition(span(position.min(duration)))?;
            self.controls.UpdateTimelineProperties(&line)
        };
        show().ok();
    }
}

impl Drop for MediaControls {
    fn drop(&mut self) {
        self.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed).ok();
        self.controls.SetIsEnabled(false).ok();
    }
}
