#![windows_subsystem = "windows"]
//! Fernlight, a native Windows app for films, series and YouTube.

// Whether somebody still listens to a message or an element is still there makes no difference to who sends it.
#![allow(unused_must_use)]

mod accent;
mod actions;
mod cards;
mod dialogs;
mod native;
mod pages;
mod pad;
mod paged;
mod picture;
mod player;
mod preview;
mod roots;
mod services;
mod shell;
mod slideshow;
mod style_panel;
mod ui;
mod vault;
#[allow(non_snake_case, non_camel_case_types, non_upper_case_globals, dead_code, clippy::all)]
mod winui;

use std::cell::RefCell;
use std::path::PathBuf;

use fernlight_core::requests::{OpenRequest, RESUME};
use fernlight_core::storage::log;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Com::CoIncrementMTAUsage;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
use windows_reactor::*;

use crate::services::{DATA_FOLDER, settings, test_folder};
use crate::shell::{Msg, Shell, tell};

thread_local! {
    static APP: RefCell<Option<LocalSender<AppMsg>>> = const { RefCell::new(None) };
}

struct Fernlight {
    /// The window is hidden, and an icon next to the clock brings it back.
    tray: bool,
}

enum AppMsg {
    Tray(bool),
    Exit,
}

impl Application for Fernlight {
    type Input = ();
    type Message = AppMsg;

    fn create((): &(), context: &ApplicationContext<Self>) -> Self {
        APP.set(Some(context.sender()));
        if let Err(error) = accent::apply(&settings().accent) {
            log(error);
        }
        roots::start();
        context.show_window("main");
        Self { tray: false }
    }

    fn update(&mut self, message: AppMsg, context: &ApplicationContext<Self>) {
        match message {
            AppMsg::Tray(on) => self.tray = on,
            AppMsg::Exit => context.exit(),
        }
    }

    fn view(&self, (): &(), _: &ApplicationViewContext<Self>) -> ApplicationView {
        let mut view = ApplicationView::new().window::<Shell>("main", ());
        if self.tray {
            let mut menu = ui::Choices::new();
            menu.add("Open Fernlight", || tell(Msg::ComeForward));
            menu.line();
            menu.add("Quit", || tell(Msg::Quit));
            let icon = NotifyIcon::new(native::asset("Fernlight.ico"))
                .tooltip("Fernlight")
                .on_activate(Callback::new(|_: ScreenPoint| tell(Msg::ComeForward)))
                .menu(menu.menu());
            view = view.notify_icon("tray", icon);
        }
        view
    }
}

fn send(message: AppMsg) {
    APP.with_borrow(|app| {
        if let Some(app) = app {
            app.send(message);
        }
    });
}

/// Shows or hides the icon next to the clock.
pub fn set_tray(on: bool) {
    send(AppMsg::Tray(on));
}

pub fn exit() {
    send(AppMsg::Exit);
}

fn main() {
    let mut request = OpenRequest::read(&std::env::args().skip(1).collect::<Vec<_>>());
    if let Some(OpenRequest::File(file)) = &mut request
        && !file.contains("://")
        && let Ok(full) = std::path::absolute(&*file)
    {
        *file = full.to_string_lossy().into_owned();
    }
    let Some(opened) = first_copy(request.as_ref()) else { return };
    // SAFETY: this only keeps COM ready for the threads in the background.
    if let Err(error) = unsafe { CoIncrementMTAUsage() } {
        log(error);
    }
    if let Some(request) = request {
        shell::open_at_start(request);
    }
    let handle = opened.0 as usize;
    std::thread::spawn(move || {
        // SAFETY: the event stays open for as long as the app runs.
        while unsafe { WaitForSingleObject(HANDLE(handle as _), INFINITE) }.0 == 0 {
            tell(Msg::ComeForward);
            if let Some(request) = handed_over() {
                tell(Msg::Open(request));
            }
        }
    });
    if let Err(error) = App::run_application::<Fernlight>(()) {
        log(error);
    }
}

fn request_file() -> PathBuf {
    DATA_FOLDER.join("open.txt")
}

/// The event that another copy raises, or nothing if this is the other copy. It would overwrite the files of the first,
/// so it only brings that one forward.
fn first_copy(request: Option<&OpenRequest>) -> Option<HANDLE> {
    // A copy that is only being tried out leaves the real one alone.
    let name = windows_core::HSTRING::from(if test_folder().is_some() { r"Local\FernlightRust.Test" } else { r"Local\FernlightRust.Opened" });
    // SAFETY: the name outlives the call.
    unsafe {
        let event = CreateEventW(None, false, false, &name).ok()?;
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return Some(event);
        }
        if let Some(request) = request {
            let text = match request {
                OpenRequest::File(file) => file.clone(),
                OpenRequest::Resume(key) => format!("{RESUME}\n{key}"),
            };
            std::fs::create_dir_all(&*DATA_FOLDER).ok();
            if let Err(error) = std::fs::write(request_file(), text) {
                log(error);
            }
        }
        const ANY_PROCESS: u32 = u32::MAX;
        AllowSetForegroundWindow(ANY_PROCESS).ok();
        SetEvent(event).ok();
        None
    }
}

/// What the other copy was started with.
fn handed_over() -> Option<OpenRequest> {
    let text = std::fs::read_to_string(request_file()).ok()?;
    std::fs::remove_file(request_file()).ok();
    OpenRequest::read(&text.lines().map(str::to_owned).collect::<Vec<_>>())
}
