//! The window a video plays in. It keeps the shape of the video, so the picture reaches every edge.
//!
//! The mini player and picture in picture are this same window made small, because a video cannot move to another window
//! without starting again.

use std::cell::Cell;

use fernlight_core::storage::{Settings, log};
use fernlight_core::window::{Rect, shape};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{GWLP_HWNDPARENT, SetWindowLongPtrW};
use windows_core::{Interface, Result};

use super::rate;
use crate::native;
use crate::services::{services, settings};
use crate::shell;
use crate::winui::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Full,
    Mini,
    PictureInPicture,
}

const MINIMUM_WIDTH: f64 = 640.0;
const MINIMUM_HEIGHT: f64 = 340.0;
const MINIMUM_SMALL_WIDTH: f64 = 256.0;
const GAP: f64 = 24.0;
/// The part at the top that moves the window, in units of layout.
pub const HEADER: f64 = 48.0;

pub struct Frame {
    window: HWND,
    app: AppWindow,
    presenter: OverlappedPresenter,
    mode: Cell<Mode>,
    shape: Cell<f64>,
    shape_waits: Cell<bool>,
    before: Cell<Rect>,
    was_maximized: Cell<bool>,
    closed: Cell<bool>,
}

fn client_size(app: &AppWindow) -> Result<SizeInt32> {
    app.cast::<IAppWindow2>()?.ClientSize()
}

fn set_height(bar: &AppWindowTitleBar, height: TitleBarHeightOption) -> Result<()> {
    bar.cast::<IAppWindowTitleBar2>()?.SetPreferredHeightOption(height)
}

fn rect(area: RECT) -> Rect {
    Rect::new(area.left, area.top, area.right, area.bottom)
}

fn scale_of(window: HWND) -> f64 {
    // SAFETY: this only asks.
    f64::from(unsafe { GetDpiForWindow(window) }.max(96)) / 96.0
}

/// Leaves room for the controls, whatever the shape.
fn smallest_width(mode: Mode, shape: f64) -> f64 {
    if mode != Mode::Full {
        MINIMUM_SMALL_WIDTH * shape.min(1.0)
    } else if shape < 1.0 {
        MINIMUM_WIDTH * shape
    } else {
        MINIMUM_WIDTH.max(MINIMUM_HEIGHT * shape)
    }
}

/// On the screen the app is on, as large as last time.
pub fn first_place(near: HWND, edge: (i32, i32)) -> Rect {
    let (area, scale) = (rect(native::work_area(near)), scale_of(near));
    let last = f64::from(settings().player_width);
    let width = if last >= MINIMUM_WIDTH { (last * scale) as i32 } else { area.width() * 7 / 10 }.min(area.width());
    let left = area.left + (area.width() - width) / 2;
    let ratio = 16.0 / 9.0;
    shape::around(Rect::new(left, area.top, left + width, area.bottom), area, ratio, edge, (smallest_width(Mode::Full, ratio) * scale) as i32)
}

impl Frame {
    pub fn new(window: HWND) -> Result<Self> {
        let app = AppWindow::GetFromWindowId(WindowId { value: window.0 as u64 })?;
        let presenter: OverlappedPresenter = app.Presenter()?.cast()?;
        let frame = Self {
            window,
            app,
            presenter,
            mode: Cell::default(),
            shape: Cell::new(16.0 / 9.0),
            shape_waits: Cell::default(),
            before: Cell::default(),
            was_maximized: Cell::default(),
            closed: Cell::default(),
        };
        let bar = frame.app.TitleBar()?;
        bar.SetExtendsContentIntoTitleBar(true)?;
        set_height(&bar, TitleBarHeightOption::Tall)?;
        frame.color_buttons(&bar)?;
        frame.move_to(first_place(if shell::window().is_invalid() { window } else { shell::window() }, frame.edge()));
        frame.set_caption();
        Ok(frame)
    }

    /// Windows ignores transparency in the colour of its buttons, except when nothing is left of it.
    fn color_buttons(&self, bar: &AppWindowTitleBar) -> Result<()> {
        let white = |alpha| Some(Color { a: alpha, r: 255, g: 255, b: 255 });
        bar.SetButtonBackgroundColor(white(0))?;
        bar.SetButtonInactiveBackgroundColor(white(0))?;
        bar.SetButtonForegroundColor(white(255))?;
        bar.SetButtonHoverForegroundColor(white(255))?;
        bar.SetButtonPressedForegroundColor(white(255))?;
        bar.SetButtonInactiveForegroundColor(Some(Color { a: 255, r: 211, g: 211, b: 211 }))?;
        bar.SetButtonHoverBackgroundColor(white(0x33))?;
        bar.SetButtonPressedBackgroundColor(white(0x22))
    }

    pub fn mode(&self) -> Mode {
        self.mode.get()
    }

    pub fn is_full_screen(&self) -> bool {
        self.app.Presenter().and_then(|p| p.Kind()).is_ok_and(|k| k == AppWindowPresenterKind::FullScreen)
    }

    fn scale(&self) -> f64 {
        scale_of(self.window)
    }

    /// Makes an upright video as tall as others are wide.
    fn narrow(&self) -> f64 {
        self.shape.get().min(1.0)
    }

    fn smallest(&self) -> i32 {
        (smallest_width(self.mode.get(), self.shape.get()) * self.scale()) as i32
    }

    /// The part of the window around its contents. Most of it is the invisible border for resizing.
    fn edge(&self) -> (i32, i32) {
        match (self.app.Size(), client_size(&self.app)) {
            (Ok(size), Ok(client)) => (size.width - client.width, size.height - client.height),
            _ => (0, 0),
        }
    }

    fn place(&self) -> Rect {
        let (at, size) = (self.app.Position().unwrap_or_default(), self.app.Size().unwrap_or_default());
        Rect::new(at.x, at.y, at.x + size.width, at.y + size.height)
    }

    fn area(&self) -> Rect {
        rect(native::work_area(self.window))
    }

    fn is_restored(&self) -> bool {
        self.presenter.State().is_ok_and(|s| s == OverlappedPresenterState::Restored)
    }

    fn move_to(&self, to: Rect) {
        self.app.MoveAndResize(RectInt32 { x: to.left, y: to.top, width: to.width(), height: to.height() }).unwrap_or_else(log);
    }

    pub fn set_full_screen(&self, full: bool) {
        if full == self.is_full_screen() {
            return;
        }
        if full {
            self.app.SetPresenterByKind(AppWindowPresenterKind::FullScreen).unwrap_or_else(log);
        } else {
            rate::restore();
            self.app.SetPresenter(&self.presenter).unwrap_or_else(log);
            self.fit_shape();
        }
    }

    /// Called once the video is open, and again if its shape changes.
    pub fn set_shape(&self, shape: f64) {
        if self.closed.get() || !(0.2..=5.0).contains(&shape) || (shape - self.shape.get()).abs() < 0.005 {
            return;
        }
        self.shape.set(shape);
        self.shape_waits.set(true);
        self.fit_shape();
    }

    /// A maximised or full screen window gets its shape when it goes back to its ordinary size.
    pub fn fit_shape(&self) {
        if !self.shape_waits.get() || self.is_full_screen() || !self.is_restored() {
            return;
        }
        self.shape_waits.set(false);
        if self.mode.get() == Mode::Mini {
            self.dock();
        } else {
            self.move_to(shape::around(self.place(), self.area(), self.shape.get(), self.edge(), self.smallest()));
        }
    }

    pub fn set_mode(&self, mode: Mode) {
        if self.closed.get() || mode == self.mode.get() {
            return;
        }
        if self.mode.get() == Mode::Full {
            self.set_full_screen(false);
            let maximized = self.presenter.State().is_ok_and(|s| s == OverlappedPresenterState::Maximized);
            self.was_maximized.set(maximized);
            if maximized {
                self.presenter.Restore().ok();
            }
            self.before.set(self.place());
        }
        self.mode.set(mode);
        self.apply(mode).unwrap_or_else(log);
        self.set_caption();
    }

    fn apply(&self, mode: Mode) -> Result<()> {
        let full = mode == Mode::Full;
        self.presenter.SetIsMaximizable(full)?;
        self.presenter.SetIsMinimizable(full)?;
        self.presenter.SetIsAlwaysOnTop(mode == Mode::PictureInPicture)?;
        // The small windows have their own buttons. The mini player belongs to the app: above it, and minimised with it.
        set_height(&self.app.TitleBar()?, if full { TitleBarHeightOption::Tall } else { TitleBarHeightOption::Collapsed })?;
        self.app.SetIsShownInSwitchers(mode != Mode::Mini)?;
        let owner = if mode == Mode::Mini { shell::window().0 as isize } else { 0 };
        // SAFETY: both windows live.
        unsafe { SetWindowLongPtrW(self.window, GWLP_HWNDPARENT, owner) };
        match mode {
            Mode::Full => {
                self.move_to(self.before.get());
                self.shape_waits.set(true);
                self.fit_shape();
                if self.was_maximized.get() {
                    self.presenter.Maximize()?;
                }
            }
            Mode::PictureInPicture => {
                let scale = self.scale();
                self.move_to(shape::corner(self.area(), (480.0 * self.narrow() * scale) as i32, (16.0 * scale) as i32, self.shape.get(), self.edge()));
            }
            Mode::Mini => {
                shell::tell(shell::Msg::ComeForward);
                self.dock();
            }
        }
        Ok(())
    }

    /// Keeps the mini player in the corner of the app when that moves or changes size.
    pub fn dock(&self) {
        if self.closed.get() || self.mode.get() != Mode::Mini {
            return;
        }
        let Ok(app) = AppWindow::GetFromWindowId(WindowId { value: shell::window().0 as u64 }) else { return };
        let (Ok(at), Ok(size), Ok(client)) = (app.Position(), app.Size(), client_size(&app)) else { return };
        if size.width < 100 {
            return;
        }
        let edge = (size.width - client.width) / 2;
        let app = Rect::new(at.x + edge, at.y, at.x + size.width - edge, at.y + size.height - edge);
        // An earlier version could store 0.
        let width = match settings().mini_width {
            last if last > 0 => last,
            _ => Settings::default().mini_width,
        };
        let scale = self.scale();
        self.move_to(shape::corner(app, (f64::from(width) * self.narrow() * scale) as i32, (GAP * scale) as i32, self.shape.get(), self.edge()));
    }

    /// Windows asks about every step while the user drags an edge, which is the only way to keep a shape without flicker.
    pub fn sizing(&self, side: u32, to: RECT) -> RECT {
        let kept = shape::drag(rect(to), side, self.shape.get(), self.edge(), self.smallest(), self.area());
        RECT { left: kept.left, top: kept.top, right: kept.right, bottom: kept.bottom }
    }

    pub fn sizing_ended(&self) {
        if self.mode.get() == Mode::Mini
            && let Ok(size) = client_size(&self.app)
        {
            let width = (f64::from(size.width) / self.scale() / self.narrow()).round() as i32;
            services().settings.update(|s| s.mini_width = width);
            self.dock();
        }
    }

    /// Windows' own buttons come and go with the controls.
    pub fn show_buttons(&self, show: bool) {
        if self.closed.get() || self.mode.get() != Mode::Full {
            return;
        }
        let height = if show { TitleBarHeightOption::Tall } else { TitleBarHeightOption::Collapsed };
        self.app.TitleBar().and_then(|bar| set_height(&bar, height)).unwrap_or_else(log);
        if show {
            self.set_caption();
        }
    }

    /// Tells Windows which part of the window moves it. The mini player stays in its corner.
    pub fn set_caption(&self) {
        let set = || -> Result<()> {
            let input = InputNonClientPointerSource::GetForWindowId(WindowId { value: self.window.0 as u64 })?;
            let (scale, size) = (self.scale(), client_size(&self.app)?);
            // The window's own buttons have to stay outside, or they stop working.
            let (left, right, height) = match self.mode.get() {
                Mode::Mini => return input.ClearRegionRects(NonClientRegionKind::Caption),
                Mode::Full => (0, size.width - self.app.TitleBar()?.RightInset()?, HEADER),
                Mode::PictureInPicture => ((52.0 * scale) as i32, size.width - (52.0 * scale) as i32, 44.0),
            };
            if right <= left {
                return Ok(());
            }
            input.SetRegionRects(NonClientRegionKind::Caption, &[RectInt32 { x: left, y: 0, width: right - left, height: (height * scale) as i32 }])
        };
        if !self.closed.get() {
            set().unwrap_or_else(log);
        }
    }

    /// Has to be called before the window closes.
    pub fn close(&self) {
        if self.closed.replace(true) {
            return;
        }
        rate::restore();
        // An upright video says nothing about the width that suits others.
        if self.shape.get() >= 1.0
            && self.mode.get() == Mode::Full
            && !self.is_full_screen()
            && self.is_restored()
            && let Ok(size) = self.app.Size()
        {
            let width = (f64::from(size.width) / self.scale()).round() as i32;
            services().settings.update(|s| s.player_width = width);
        }
    }
}
