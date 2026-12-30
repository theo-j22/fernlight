//! Plays a video of YouTube without sound on its card while the mouse rests there. Only one card can have the mouse.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fernlight_core::storage::log;
use fernlight_core::util::{Result, runtime};
use fernlight_core::youtube::{YouTubePreview, YouTubeVideo};
use windows::Storage::Streams::IBuffer;
use windows::Win32::System::WinRT::IBufferByteAccess;
use windows_core::Interface;
use windows_reactor::*;

use crate::native;
use crate::player::vlc::SilentPlayer;
use crate::services::{services, settings};
use crate::ui::*;
use crate::winui::{IWriteableBitmap, WriteableBitmap};

const MOST_WIDTH: f64 = 480.0;
const MOST_HEIGHT: f64 = 270.0;
/// Whoever only passes over a card wants no video, and YouTube should not be asked for one.
const REST: Duration = Duration::from_millis(800);

/// The newest picture, and whether the window still has to draw it.
#[derive(Default)]
struct Frame {
    pixels: Mutex<Vec<u8>>,
    waits: AtomicBool,
}

/// What plays. The address has to work for as long as the player does.
struct Playing {
    player: Option<SilentPlayer>,
    video: Option<YouTubePreview>,
}

impl Drop for Playing {
    fn drop(&mut self) {
        let (player, video) = (self.player.take(), self.video.take());
        // LibVLC can take a moment to stop.
        std::thread::spawn(move || {
            drop(player);
            let _runtime = runtime().enter();
            drop(video);
        });
    }
}

enum Msg {
    Opened(Result<Option<YouTubePreview>>),
    Started(Option<Playing>),
    Drawn,
}

struct Preview {
    _opening: Job,
    starting: Option<Job>,
    playing: Option<Playing>,
    frame: Arc<Frame>,
    bitmap: Option<WriteableBitmap>,
    image: ElementRef<Image>,
    shown: bool,
    set: bool,
}

impl Component for Preview {
    type Input = YouTubeVideo;
    type Message = Msg;

    fn create(video: &YouTubeVideo, context: &ComponentContext<Self>) -> Self {
        let id = video.id.clone();
        let opening = work(context, async move {
            tokio::time::sleep(REST).await;
            Msg::Opened(services().youtube.open_preview(&id).await)
        });
        Self { _opening: opening, starting: None, playing: None, frame: Arc::default(), bitmap: None, image: ElementRef::new(), shown: false, set: false }
    }

    fn update(&mut self, message: Msg, context: &ComponentContext<Self>) {
        match message {
            // The card keeps its picture if there is no video.
            Msg::Opened(Ok(Some(video))) => {
                let height = MOST_HEIGHT.min(MOST_WIDTH / video.shape);
                let (width, height) = (even(height * video.shape), even(height));
                self.bitmap = WriteableBitmap::CreateInstanceWithDimensions(width as i32, height as i32).map_err(log).ok();
                let start = services().progress.resume_position(&context.input().target());
                let (frame, done) = (self.frame.clone(), context.completion());
                self.starting = Some(work(context, async move {
                    let start = move || {
                        let shown = move |pixels: &[u8]| {
                            frame.pixels.lock().unwrap_or_else(|e| e.into_inner()).splice(.., pixels.iter().copied());
                            // One that comes before the last was drawn takes its place.
                            if !frame.waits.swap(true, Ordering::AcqRel) {
                                done.clone().complete(Msg::Drawn);
                            }
                        };
                        let player = SilentPlayer::new(video.url(), width, height, start, shown).map_err(log).ok();
                        Playing { player, video: Some(video) }
                    };
                    Msg::Started(tokio::task::spawn_blocking(start).await.ok())
                }));
            }
            Msg::Opened(_) => {}
            Msg::Started(playing) => self.playing = playing,
            Msg::Drawn => {
                self.frame.waits.store(false, Ordering::Release);
                if let Some(bitmap) = &self.bitmap {
                    draw(bitmap, &self.frame.pixels.lock().unwrap_or_else(|e| e.into_inner())).unwrap_or_else(log);
                    // The image is there from the second picture on.
                    if self.shown && !self.set {
                        self.set = self.image.request_set_native_source(bitmap.cast().ok(), |set| {
                            if let Err(error) = set {
                                log(format!("{error:?}"));
                            }
                        });
                    }
                    self.shown = true;
                }
            }
        }
    }

    fn view(&self, _: &YouTubeVideo, _: &mut ViewContext<Self>) -> View {
        if !self.shown {
            return Border::new().is_hit_test_visible(false).into();
        }
        let back = if self.set { Color::argb(255, 0, 0, 0) } else { Color::argb(0, 0, 0, 0) };
        Border::new().is_hit_test_visible(false).background(back).content(Image::new().element_ref(&self.image).stretch(Stretch::Uniform)).into()
    }
}

fn even(size: f64) -> u32 {
    ((size / 2.0).round() as u32 * 2).max(2)
}

fn draw(bitmap: &WriteableBitmap, pixels: &[u8]) -> windows_core::Result<()> {
    let bitmap = bitmap.cast::<IWriteableBitmap>()?;
    let buffer: IBuffer = bitmap.PixelBuffer()?.cast()?;
    let length = (buffer.Capacity()? as usize).min(pixels.len());
    // SAFETY: the buffer has room for this much, and only this thread writes to it.
    unsafe {
        let to = buffer.cast::<IBufferByteAccess>()?.Buffer()?;
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), to, length);
    }
    bitmap.Invalidate()
}

pub fn view(video: &YouTubeVideo) -> View {
    if video.is_live() || !settings().youtube_hover_play || native::saves_energy() {
        return Border::new().is_hit_test_visible(false).into();
    }
    View::component::<Preview>(video.clone())
}
