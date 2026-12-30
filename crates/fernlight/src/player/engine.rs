//! What every video engine can do, and how it tells what happens.

use std::collections::BTreeMap;
use std::ffi::{CString, c_char, c_void};
use std::path::Path;
use std::thread::JoinHandle;

use fernlight_core::models::SubtitleTrack;
use fernlight_core::player::{Chapter, HdrScreen};
use fernlight_core::storage::SubtitleStyle;
use windows::Win32::Graphics::Dxgi::{DXGI_MATRIX_3X2_F, IDXGISwapChain2};
use windows_core::{HSTRING, IUnknown, Interface, PCSTR};
use windows_reactor::{ComponentCompletion, ElementRef, SwapChainPanel};

use super::view::PlayerMsg;

/// What to open and where to start. Tracks are named by the engine's own ids.
#[derive(Clone, Default)]
pub struct VideoRequest {
    pub url: String,
    pub start_ms: i64,
    /// The sound, if it is not in the same file.
    pub sound_url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub audio_languages: String,
    pub subtitle_languages: String,
    pub audio_track: Option<i64>,
    pub subtitle_track: Option<i64>,
    pub addon_subtitle: Option<SubtitleTrack>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoTrack {
    pub id: i64,
    pub name: String,
    pub selected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PictureFit {
    #[default]
    Fit,
    Fill,
    Stretch,
}

/// The id that means no track.
pub const OFF: i64 = -1;

/// What an engine says about itself, from any thread.
pub enum Report {
    Playing(bool),
    Failed,
    Ended,
    /// The picture is drawn here from now on.
    Picture(SwapChain),
}

/// Tells the player which of its engines is speaking, so that one that was closed goes unheard.
#[derive(Clone)]
pub struct Reporter {
    pub id: u64,
    pub done: ComponentCompletion<PlayerMsg>,
}

impl Reporter {
    pub fn send(&self, report: Report) {
        self.done.clone().complete(PlayerMsg::Engine(self.id, report));
    }
}

/// A video player drawing on a `Surface`. Used on the thread of the windows only.
pub trait Engine {
    /// Tracks and styles mean something only to the kind of engine that gave them.
    fn is_mpv(&self) -> bool;
    /// The first picture has been shown.
    fn has_picture(&self) -> bool;
    /// Playback is held up by the connection.
    fn is_waiting(&self) -> bool;
    fn time(&self) -> i64;
    fn duration(&self) -> i64;
    /// The time up to which the video is downloaded, for engines that know.
    fn buffered_until(&self) -> Option<i64> {
        None
    }
    /// Width by height of the picture as it should look, once known.
    fn shape(&self) -> Option<f64>;
    /// Zero while it is not known.
    fn frames_per_second(&self) -> f64;
    /// The picture goes to the screen in HDR.
    fn shows_hdr(&self) -> bool {
        false
    }
    /// Which HDR screen it is on, or that there is none, for engines that can use it.
    fn set_screen(&self, _screen: Option<HdrScreen>) {}
    fn set_speed(&self, speed: f64);
    fn audio_tracks(&self) -> Vec<VideoTrack>;
    fn subtitle_tracks(&self) -> Vec<VideoTrack>;
    fn chapters(&self) -> Vec<Chapter>;
    fn play(&self, request: &VideoRequest);
    fn toggle_pause(&self);
    fn seek(&self, milliseconds: i64);
    /// In percent. More than 100 makes quiet sound louder.
    fn set_volume(&self, percent: i32);
    fn select_audio(&self, id: i64);
    fn select_subtitle(&self, id: i64);
    fn add_subtitle(&self, subtitle: &SubtitleTrack);
    fn set_audio_delay(&self, milliseconds: i32);
    fn set_subtitle_delay(&self, milliseconds: i32);
    fn set_fit(&self, fit: PictureFit, width: f64, height: f64);
    /// Returns false if a new style needs a new engine.
    fn try_set_style(&self, _style: &SubtitleStyle) -> bool {
        false
    }
    /// Moves subtitles above the player's controls, if the engine can do that while playing.
    fn make_room(&self, _room: bool) {}
    /// The size of the surface in pixels has changed.
    fn resize(&self, width: i32, height: i32);
    /// Stops for good. The thread ends once nothing plays any more.
    fn close(self: Box<Self>) -> JoinHandle<()>;
}

// The surface

/// A swap chain on its way from an engine to the window.
pub struct SwapChain(pub IUnknown);

// SAFETY: swap chains are made to be handed between threads.
unsafe impl Send for SwapChain {}

/// The part of the window that a video engine draws on.
#[derive(Default)]
pub struct Surface {
    pub panel: ElementRef<SwapChainPanel>,
    /// In pixels.
    pub width: i32,
    pub height: i32,
    scale: (f32, f32),
    shown: Option<IUnknown>,
}

impl Surface {
    /// Shows a swap chain, or nothing. The panel keeps its own reference.
    pub fn show(&mut self, swap_chain: Option<IUnknown>) {
        if self.shown == swap_chain {
            return;
        }
        let _ = match &swap_chain {
            Some(chain) => self.panel.request_set_swap_chain(chain.clone(), |_| {}),
            None => self.panel.request_clear_swap_chain(|_| {}),
        };
        self.shown = swap_chain;
        self.fit_scale();
    }

    /// Returns whether the size in pixels has changed.
    pub fn measure(&mut self, width: f64, height: f64, scale: (f32, f32)) -> bool {
        self.scale = scale;
        self.fit_scale();
        let size = ((width * f64::from(scale.0)) as i32, (height * f64::from(scale.1)) as i32);
        if size.0 <= 0 || size.1 <= 0 || size == (self.width, self.height) {
            return false;
        }
        (self.width, self.height) = size;
        true
    }

    /// Swap chains are in physical pixels, and XAML would otherwise enlarge them on a scaled display.
    fn fit_scale(&self) {
        if self.scale.0 > 0.0
            && let Some(chain) = self.shown.as_ref().and_then(|c| c.cast::<IDXGISwapChain2>().ok())
        {
            let matrix = DXGI_MATRIX_3X2_F { _11: 1.0 / self.scale.0, _22: 1.0 / self.scale.1, ..Default::default() };
            // SAFETY: the matrix outlives the call.
            unsafe { chain.SetMatrixTransform(&matrix) }.ok();
        }
    }
}

// Libraries that are loaded when they are needed

pub fn c(text: &str) -> CString {
    CString::new(text.replace('\0', "")).unwrap_or_default()
}

/// # Safety
/// The pointer has to be null or a text that ends with a zero.
pub unsafe fn text(address: *const c_char) -> Option<String> {
    // SAFETY: as said above.
    (!address.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(address) }.to_string_lossy().into_owned())
}

pub struct Module(windows::Win32::Foundation::HMODULE);

impl Module {
    /// Loads a library, and what it needs from its own folder. It stays for as long as the app runs.
    pub fn load(path: &Path) -> Result<Self, String> {
        use windows::Win32::System::LibraryLoader::{LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
        // SAFETY: the path outlives the call.
        unsafe { LoadLibraryExW(&HSTRING::from(path.as_os_str()), None, LOAD_WITH_ALTERED_SEARCH_PATH) }
            .map(Self)
            .map_err(|e| format!("{} could not be loaded: {}", fernlight_core::util::file_name(&path.to_string_lossy()), e.message()))
    }

    pub fn find(&self, name: &str) -> Result<*const c_void, String> {
        let text = c(name);
        // SAFETY: the name outlives the call.
        unsafe { windows::Win32::System::LibraryLoader::GetProcAddress(self.0, PCSTR(text.as_ptr().cast())) }
            .map(|f| f as *const c_void)
            .ok_or_else(|| format!("The library has no {name}"))
    }
}

/// Declares the functions of a library as a structure that is filled when the library is loaded.
macro_rules! library {
    ($name:ident { $(fn $function:ident($($argument:ty),* $(,)?) $(-> $result:ty)?;)* }) => {
        pub struct $name { $(pub $function: unsafe extern "C" fn($($argument),*) $(-> $result)?,)* }
        impl $name {
            fn load(path: &std::path::Path) -> Result<Self, String> {
                let module = $crate::player::engine::Module::load(path)?;
                // SAFETY: the declarations follow the headers of the library.
                Ok(unsafe { Self { $($function: std::mem::transmute::<*const std::ffi::c_void, unsafe extern "C" fn($($argument),*) $(-> $result)?>(module.find(stringify!($function))?),)* } })
            }
        }
    };
}
pub(crate) use library;
