//! Pictures from the web. Recent ones stay ready, so they appear at once.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use fernlight_core::models::ArtworkShape;
use fernlight_core::storage::log;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, GetHGlobalFromStream};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_reactor::*;

use crate::services::services;
use crate::ui::{Job, job};

/// Cards and the details page decode posters at one size, so that they can share the picture.
pub const POSTER_WIDTH: u32 = 220;
pub const LANDSCAPE_WIDTH: u32 = 300;
/// Stretching a few pixels over the whole card blurs them, for a picture that may give something away.
pub const HIDDEN_WIDTH: u32 = 8;
const MOST: usize = 250;

pub const fn width_for(shape: ArtworkShape) -> u32 {
    if matches!(shape, ArtworkShape::Landscape) { LANDSCAPE_WIDTH } else { POSTER_WIDTH }
}

/// How a picture runs out, so that text can sit there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Fade {
    #[default]
    None,
    /// Towards the left and the bottom.
    Soft,
    /// Keeps as much of the picture as the text allows.
    Clear,
}

static SCALE: AtomicU64 = AtomicU64::new(100);

/// Physical pixels per unit of layout.
pub fn pixel_scale() -> f64 {
    SCALE.load(Ordering::Relaxed) as f64 / 100.0
}

pub fn set_pixel_scale(scale: f64) {
    SCALE.store((scale * 100.0).round().max(50.0) as u64, Ordering::Relaxed);
}

#[derive(Clone, Default, PartialEq)]
pub struct PictureInput {
    pub url: Option<String>,
    /// In units of layout.
    pub width: u32,
    pub fade: Fade,
    /// Leaves the present picture up until the new one is ready.
    pub keep: bool,
    /// Shows the whole picture instead of filling the space.
    pub whole: bool,
}

type Key = (String, u32, Fade);

thread_local! {
    // The most recent one is last.
    static READY: RefCell<Vec<(Key, EncodedImage)>> = const { RefCell::new(Vec::new()) };
}

fn ready(key: &Key) -> Option<EncodedImage> {
    READY.with_borrow_mut(|all| {
        let at = all.iter().position(|(k, _)| k == key)?;
        let found = all.remove(at);
        let picture = found.1.clone();
        all.push(found);
        Some(picture)
    })
}

fn keep(key: Key, picture: EncodedImage) {
    READY.with_borrow_mut(|all| {
        all.push((key, picture));
        if all.len() > MOST {
            all.remove(0);
        }
    });
}

pub struct Picture {
    shown: Option<EncodedImage>,
    loading: Option<Job>,
}

type Loaded = (Key, Option<Arc<[u8]>>);

impl Picture {
    fn load(&mut self, input: &PictureInput, context: &ComponentContext<Self>) {
        self.loading = None;
        let Some(url) = input.url.clone().filter(|u| !u.is_empty()) else {
            if !input.keep {
                self.shown = None;
            }
            return;
        };
        let key = (url, input.width, input.fade);
        if let Some(picture) = ready(&key) {
            self.shown = Some(picture);
            return;
        }
        if !input.keep {
            self.shown = None;
        }
        self.loading = Some(job(context.completion(), async move {
            let made = load(&key).await;
            (key, made)
        }));
    }
}

impl Component for Picture {
    type Input = PictureInput;
    type Message = Loaded;

    fn create(input: &PictureInput, context: &ComponentContext<Self>) -> Self {
        let mut picture = Self { shown: None, loading: None };
        picture.load(input, context);
        picture
    }

    fn input_changed(&mut self, _: &PictureInput, context: &ComponentContext<Self>) {
        self.load(&context.input().clone(), context);
    }

    fn update(&mut self, (key, bytes): Loaded, _: &ComponentContext<Self>) {
        let Some(bytes) = bytes else { return };
        let picture = EncodedImage::new(bytes);
        // The large ones take too much room.
        if key.1 <= LANDSCAPE_WIDTH * 3 / 2 {
            keep(key, picture.clone());
        }
        self.shown = Some(picture);
    }

    fn view(&self, input: &PictureInput, _: &mut ViewContext<Self>) -> View {
        match &self.shown {
            Some(picture) => Image::new()
                .source_data(picture.clone())
                .stretch(if input.whole { Stretch::Uniform } else { Stretch::UniformToFill })
                .horizontal_alignment(HorizontalAlignment::Center)
                .vertical_alignment(VerticalAlignment::Center)
                .is_hit_test_visible(false)
                .into(),
            None => Border::new().into(),
        }
    }
}

pub async fn load((url, width, fade): &Key) -> Option<Arc<[u8]>> {
    let bytes = services().images.get(url).await?;
    let (pixels, fade) = ((f64::from(*width) * pixel_scale()).round() as u32, *fade);
    // Not every picture is one that Windows can decode. The placeholder stays.
    tokio::task::spawn_blocking(move || prepare(&bytes, pixels, fade).map_err(|e| log(e.message())).ok()).await.ok()?
}

/// Decodes a picture, makes it as small as it will be shown, and packs it so that WinUI reads it quickly.
pub fn prepare(bytes: &[u8], width: u32, fade: Fade) -> windows_core::Result<Arc<[u8]>> {
    // SAFETY: the bytes outlive the decoder, and every buffer is as large as is said.
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let frame = factory.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?.GetFrame(0)?;
        let (mut across, mut down) = (0, 0);
        frame.GetSize(&mut across, &mut down)?;
        let share = (f64::from(width) / f64::from(across.max(1))).min(1.0);
        let (w, h) = (((f64::from(across) * share).round() as u32).max(1), ((f64::from(down) * share).round() as u32).max(1));
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&converter, w, h, WICBitmapInterpolationModeFant)?;
        let mut pixels = vec![0; w as usize * h as usize * 4];
        scaler.CopyPixels(std::ptr::null(), w * 4, &mut pixels)?;
        match fade {
            Fade::None => {}
            Fade::Soft => fade_softly(&mut pixels, w as usize, h as usize),
            Fade::Clear => fade_edges(&mut pixels, w as usize, h as usize),
        }
        if fade == Fade::None && pixels.chunks_exact(4).all(|p| p[3] == 255) {
            return Ok(bitmap(&pixels, w, h));
        }
        png(&factory, &pixels, w, h)
    }
}

/// A file without any compression.
pub fn bitmap(pixels: &[u8], w: u32, h: u32) -> Arc<[u8]> {
    const HEAD: usize = 54;
    let mut file = Vec::with_capacity(HEAD + pixels.len());
    file.extend_from_slice(b"BM");
    for value in [(HEAD + pixels.len()) as u32, 0, HEAD as u32, 40, w, (h as i32).wrapping_neg() as u32, 1 | 32 << 16, 0, pixels.len() as u32, 0, 0, 0, 0] {
        file.extend_from_slice(&value.to_le_bytes());
    }
    file.extend_from_slice(pixels);
    file.into()
}

unsafe fn png(factory: &IWICImagingFactory, pixels: &[u8], w: u32, h: u32) -> windows_core::Result<Arc<[u8]>> {
    unsafe {
        let source = factory.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppPBGRA, w * 4, pixels)?;
        let straight = factory.CreateFormatConverter()?;
        straight.Initialize(&source, &GUID_WICPixelFormat32bppBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let stream = CreateStreamOnHGlobal(Default::default(), true)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let (mut frame, mut options) = (None, None);
        encoder.CreateNewFrame(&mut frame, &mut options)?;
        let frame = frame.ok_or_else(windows_core::Error::empty)?;
        frame.Initialize(options.as_ref())?;
        frame.SetSize(w, h)?;
        let mut format = GUID_WICPixelFormat32bppBGRA;
        frame.SetPixelFormat(&mut format)?;
        frame.WriteSource(&straight, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
        let memory = GetHGlobalFromStream(&stream)?;
        let from = GlobalLock(memory).cast::<u8>();
        let made: Arc<[u8]> = std::slice::from_raw_parts(from, GlobalSize(memory)).into();
        GlobalUnlock(memory).ok();
        Ok(made)
    }
}

fn smooth(value: f64) -> f64 {
    let value = value.clamp(0.0, 1.0);
    value * value * (3.0 - 2.0 * value)
}

fn dim(pixel: &mut [u8], strength: f64) {
    for channel in pixel {
        *channel = (f64::from(*channel) * strength) as u8;
    }
}

fn fade_softly(pixels: &mut [u8], across: usize, down: usize) {
    let columns: Vec<f64> = (0..across).map(|x| smooth((x as f64 / across as f64 - 0.4) / 0.6)).collect();
    for (y, line) in pixels.chunks_exact_mut(across * 4).enumerate() {
        let row = 1.0 - smooth((y as f64 / down as f64 - 0.45) / 0.53);
        for (pixel, column) in line.chunks_exact_mut(4).zip(&columns) {
            dim(pixel, row * column);
        }
    }
}

/// Only the left and bottom edges run out. The lower left, where the text is, is dimmed.
fn fade_edges(pixels: &mut [u8], across: usize, down: usize) {
    let wide = across as f64;
    let columns: Vec<(f64, f64)> = (0..across).map(|x| (smooth(x as f64 / (wide * 0.25)), 1.0 - smooth((x as f64 / wide - 0.35) / 0.35))).collect();
    for (y, line) in pixels.chunks_exact_mut(across * 4).enumerate() {
        let at = y as f64 / down as f64;
        let (row, low) = (1.0 - smooth((at - 0.72) / 0.27), 0.88 * smooth((at - 0.04) / 0.28));
        for (pixel, (edge, side)) in line.chunks_exact_mut(4).zip(&columns) {
            dim(pixel, row * edge * (1.0 - low * side));
        }
    }
}

/// Gets darker towards the bottom, below white text on a picture.
pub fn shade() -> EncodedImage {
    thread_local! {
        static SHADE: std::cell::OnceCell<EncodedImage> = const { std::cell::OnceCell::new() };
    }
    const LINES: u32 = 64;
    SHADE.with(|shade| {
        shade
            .get_or_init(|| {
                let strength = |at: f64| if at < 0.5 { at * 2.0 * 153.0 } else { 153.0 + (at - 0.5) * 2.0 * 77.0 };
                let pixels: Vec<u8> = (0..LINES).flat_map(|y| [0, 0, 0, strength(f64::from(y) / f64::from(LINES - 1)) as u8]).collect();
                // SAFETY: COM runs on this thread, and the pixels are as many as is said.
                let made = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).and_then(|f| png(&f, &pixels, 1, LINES)) };
                EncodedImage::new(made.unwrap_or_else(|_| bitmap(&[0, 0, 0, 255], 1, 1)))
            })
            .clone()
    })
}

/// A picture that fills the space it is given.
pub fn picture(url: Option<String>, width: u32) -> View {
    View::component::<Picture>(PictureInput { url, width, ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_made_small_and_opaque_ones_stay_plain() {
        // SAFETY: this only keeps COM running.
        unsafe { windows::Win32::System::Com::CoIncrementMTAUsage() }.unwrap();
        let large = bitmap(&[200; 400 * 100 * 4], 400, 100);
        let small = prepare(&large, 100, Fade::None).unwrap();
        assert_eq!((&small[..2], i32::from_le_bytes(small[18..22].try_into().unwrap()), i32::from_le_bytes(small[22..26].try_into().unwrap())), (&b"BM"[..], 100, -25));
        assert!(prepare(&large, 4000, Fade::Clear).unwrap().starts_with(b"\x89PNG"));
    }

    #[test]
    fn a_soft_picture_ends_at_the_left_and_at_the_bottom() {
        let mut pixels = vec![255; 20 * 20 * 4];
        fade_softly(&mut pixels, 20, 20);
        assert_eq!((pixels[0], pixels[(19 * 20 + 19) * 4]), (0, 0));
        assert!(pixels[19 * 4] > 240);
    }
}
