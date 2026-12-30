//! The main window: its frame, the menu at the side, and which page is shown.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fernlight_core::addons::CatalogRef;
use fernlight_core::calendar;
use fernlight_core::collections::CollectionFolder;
use fernlight_core::downloads::Download;
use fernlight_core::extras::Person;
use fernlight_core::lists::WatchStatus;
use fernlight_core::models::{Episode, MediaItem, StreamSource};
use fernlight_core::progress::{PlaybackTarget, ProgressEntry};
use fernlight_core::requests::{OpenRequest, VIDEO_TYPES, is_video};
use fernlight_core::storage::log;
use fernlight_core::updates::{self, NewVersion};
use fernlight_core::util::{Locked, Time, contains_ignoring_case, file_name, file_url, spawn, unescape};
use fernlight_core::window::WindowPlace;
use fernlight_core::youtube::{YouTubeItem, YouTubeVideo, is_address};
use windows::Gaming::Input::GamepadButtons;
use windows::Win32::Foundation::{HWND, LRESULT};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, WM_ACTIVATE, WM_CLOSE};
use windows_reactor::*;

use crate::actions;
use crate::dialogs::{self, Dialog};
use crate::native::{self, Choice, Taskbar};
use crate::pages;
use crate::player::{self, PlayerRequest};
use crate::pad;
use crate::roots::{self, Happened};
use crate::services::{VERSION, now, services, settings};
use crate::ui::*;
use crate::winui::FocusNavigationDirection;

/// What can be shown in the window.
#[derive(Clone, PartialEq)]
pub enum Route {
    Home,
    Library,
    Calendar,
    YouTube,
    Downloads,
    Addons,
    Account,
    Settings,
    Search(String),
    Details(Box<MediaItem>),
    Catalog(Box<Listing>),
    YouTubeList(Box<YouTubeItem>),
}

/// A page full of titles.
#[derive(Clone, PartialEq)]
pub enum Listing {
    Catalog(CatalogRef),
    Folder(CollectionFolder),
    Person(Person),
}

/// One time that the user has been at a page.
#[derive(Clone, PartialEq)]
pub struct Visit {
    pub id: u64,
    pub route: Route,
}

/// What the user wants to watch, before it is known from where.
#[derive(Clone, PartialEq)]
pub struct SourcesRequest {
    pub target: PlaybackTarget,
    pub episodes: Arc<Vec<Episode>>,
    /// Lets the user choose, whatever the settings say.
    pub ask: bool,
    /// Saves the video on this PC instead of playing it.
    pub save: bool,
}

impl SourcesRequest {
    pub fn new(target: PlaybackTarget, episodes: Vec<Episode>, ask: bool) -> Self {
        Self { target, episodes: Arc::new(episodes), ask, save: false }
    }
}

pub enum Msg {
    Ready(isize),
    Go(Route),
    Back,
    Forward,
    Find,
    Refresh,
    Menu(Option<String>),
    TogglePane,
    PaneOpen(bool),
    Resized(f64, f64, f64),
    Dark(bool),
    Placed(WindowPlacement),
    SettingsChanged,
    Tell(String),
    Untell,
    Update(NewVersion),
    UpdateClosed,
    // The search box
    Typed(String),
    SearchFocus(bool),
    Suggestion(String),
    SearchKey(u32),
    // Dialogs
    Ask(Dialog),
    DialogClosed(ContentDialogResult),
    // Playing
    Sources(SourcesRequest),
    Chosen(SourcesRequest, StreamSource, bool),
    TorrentsAllowed(SourcesRequest, StreamSource, bool),
    Play(PlayerRequest),
    PlayDownload(Download),
    StopPlaying(Download),
    // The window
    CloseAsked,
    Quit,
    ComeForward,
    Activated(bool),
    DownloadsChanged,
    DownloadFinished(Download),
    Open(OpenRequest),
    OpenFile(String),
    Notified(HashMap<String, String>),
    ProfileChosen,
    /// In the dialog that is open.
    SourcePicked(StreamSource, bool),
    PinEntered(Option<String>),
    Dropped(Vec<String>),
    PlayerLeft,
    Pad(u32),
}

static SHELL: Mutex<Option<ComponentCompletion<Msg>>> = Mutex::new(None);
static FIRST_REQUEST: Mutex<Option<OpenRequest>> = Mutex::new(None);

thread_local! {
    static WINDOW: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) };
    static IN_VIEW: Cell<bool> = const { Cell::new(true) };
}

/// The main window.
pub fn window() -> HWND {
    WINDOW.get()
}

/// The user is looking at the main window.
pub fn is_in_view() -> bool {
    IN_VIEW.get()
}

/// What the app was started with.
pub fn open_at_start(request: OpenRequest) {
    *FIRST_REQUEST.hold() = Some(request);
}

/// Asks the main window for something, from anywhere.
pub fn tell(message: Msg) {
    let shell = SHELL.hold().clone();
    if let Some(shell) = shell {
        shell.complete(message);
    }
}

pub fn go(route: Route) {
    tell(Msg::Go(route));
}

/// Says something at the bottom of the page for a while.
pub fn say(text: impl Into<String>) {
    tell(Msg::Tell(text.into()));
}

pub fn show_details(item: &MediaItem) {
    go(Route::Details(Box::new(item.clone())));
}

pub fn show_sources(request: SourcesRequest) {
    tell(Msg::Sources(request));
}

const SYNC_INTERVAL: Duration = Duration::from_secs(5 * 60);
const NEWS_INTERVAL: Duration = Duration::from_secs(60 * 60);
const FIRST_NEWS: Duration = Duration::from_secs(20);
const MOST_NEWS: usize = 3;

pub struct Shell {
    window: HWND,
    started: bool,
    quitting: bool,
    hidden: bool,
    active: bool,
    look: Look,
    theme: String,
    visit: Visit,
    back: Vec<Visit>,
    forward: Vec<Visit>,
    next_visit: u64,
    pane_open: bool,
    /// Until the user says something, the menu decides by itself whether there is room for its words.
    pane_chosen: bool,
    notice: Option<String>,
    notice_timer: Option<ComponentTimer>,
    update: Option<NewVersion>,
    search: String,
    search_box: ElementRef<AutoSuggestBox>,
    suggestions: Vec<String>,
    arrows: bool,
    dialog: Option<Dialog>,
    waiting_dialogs: Vec<Dialog>,
    active_downloads: usize,
    taskbar: Option<Taskbar>,
    place: Option<WindowPlace>,
    last_sync: Option<std::time::Instant>,
    request: Option<OpenRequest>,
    page_host: ElementRef<Grid>,
    _page_size: ElementObservation,
    _watches: Vec<fernlight_core::util::Watch>,
}

impl Component for Shell {
    type Input = ();
    type Message = Msg;

    fn create((): &(), context: &ComponentContext<Self>) -> Self {
        let done = context.completion();
        *SHELL.hold() = Some(done.clone());
        context.run_window(|window| Msg::Ready(window.as_raw() as isize));
        let services = services();
        let settings = services.settings.get();
        let page_host = ElementRef::<Grid>::new();
        let page_size = page_host.observe_composition_host({
            let sender = context.sender();
            move |event| {
                let (CompositionHostEvent::Ready { width, height, scale, .. } | CompositionHostEvent::Metrics { width, height, scale }) = event;
                sender.send(Msg::Resized(width, height, scale));
            }
        });
        let watch = |event: &fernlight_core::util::Event, message: fn() -> Msg| {
            let done = done.clone();
            event.watch(move |()| {
                done.clone().complete(message());
            })
        };
        let watches = vec![watch(&services.settings.changed, || Msg::SettingsChanged), watch(&services.downloads.changed, || Msg::DownloadsChanged), {
            let done = done.clone();
            services.downloads.finished.watch(move |download| {
                done.clone().complete(Msg::DownloadFinished(download.clone()));
            })
        }];
        let started = !dialogs::asks_profile();
        let mut look = Look::default();
        look.take(&settings);
        let mut shell = Self {
            window: HWND::default(),
            started: false,
            quitting: false,
            hidden: false,
            active: true,
            look,
            theme: settings.theme.clone(),
            visit: Visit { id: 1, route: Route::Home },
            back: Vec::new(),
            forward: Vec::new(),
            next_visit: 2,
            pane_open: true,
            pane_chosen: false,
            notice: None,
            notice_timer: None,
            update: None,
            search: String::new(),
            search_box: ElementRef::new(),
            suggestions: Vec::new(),
            arrows: false,
            dialog: None,
            waiting_dialogs: Vec::new(),
            active_downloads: 0,
            taskbar: None,
            place: settings.window,
            last_sync: None,
            request: FIRST_REQUEST.hold().take(),
            page_host,
            _page_size: page_size,
            _watches: watches,
        };
        if started {
            shell.start();
        }
        shell
    }

    fn update(&mut self, message: Msg, context: &ComponentContext<Self>) {
        match message {
            Msg::Ready(window) => self.ready(native::hwnd(window as _)),
            Msg::Go(route) => self.go(route),
            Msg::Back => {
                if self.started && let Some(visit) = self.back.pop() {
                    self.forward.push(std::mem::replace(&mut self.visit, visit));
                }
            }
            Msg::Forward => {
                if self.started && let Some(visit) = self.forward.pop() {
                    self.back.push(std::mem::replace(&mut self.visit, visit));
                }
            }
            Msg::Find => {
                self.search_box.request_focus();
            }
            Msg::Refresh => pages::youtube::REFRESH.raise(&()),
            Msg::Menu(tag) => self.menu(tag.as_deref()),
            Msg::TogglePane => {
                self.pane_open = !self.pane_open;
                self.pane_chosen = true;
            }
            Msg::PaneOpen(open) => self.pane_open = open,
            Msg::Resized(width, height, scale) => {
                crate::picture::set_pixel_scale(scale);
                // Less than a unit makes no difference, and every change draws the whole page again.
                if (self.look.width - width).abs() >= 1.0 || (self.look.height - height).abs() >= 1.0 {
                    (self.look.width, self.look.height) = (width, height);
                }
            }
            Msg::Dark(dark) => self.look.dark = dark,
            Msg::Placed(at) => self.placed(at),
            Msg::SettingsChanged => {
                let settings = settings();
                self.look.take(&settings);
                self.theme.clone_from(&settings.theme);
            }
            Msg::Tell(text) => {
                self.notice = Some(text);
                self.notice_timer = Some(context.set_timeout(Duration::from_secs(8), Msg::Untell));
            }
            Msg::Untell => self.notice = None,
            Msg::Update(update) => self.update = Some(update),
            Msg::UpdateClosed => {
                if let Some(update) = self.update.take() {
                    services().settings.update(|s| s.update_ignored = update.version);
                }
            }
            Msg::Typed(text) => {
                if text != self.search {
                    self.search = text;
                    self.suggest();
                }
            }
            Msg::SearchFocus(on) => {
                if on {
                    self.suggest();
                } else {
                    self.suggestions.clear();
                }
            }
            Msg::Suggestion(text) => {
                self.search = text;
                // With the arrow keys the user is still choosing.
                if !std::mem::take(&mut self.arrows) {
                    self.submit();
                }
            }
            Msg::SearchKey(key) => {
                self.arrows = matches!(key, 0x26 | 0x28);
                if key == VirtualKey::ENTER.0 {
                    self.submit();
                }
            }
            Msg::Ask(dialog) => self.ask(dialog),
            Msg::DialogClosed(result) => self.dialog_closed(result),
            Msg::Sources(request) => self.sources(request),
            Msg::Chosen(request, source, save) => {
                if services().resolver.needs_consent(&source) && !settings().allow_torrents {
                    self.ask(Dialog::Torrents(Box::new((request, source, save))));
                } else {
                    self.use_source(request, source, save, context);
                }
            }
            Msg::TorrentsAllowed(request, source, save) => {
                services().settings.update(|s| s.allow_torrents = true);
                self.use_source(request, source, save, context);
            }
            Msg::Play(request) => self.play(request, context),
            Msg::PlayDownload(download) => play_download(download),
            Msg::StopPlaying(download) => player::close_if(|r| Some(&r.url) == download.local().url.as_ref()),
            Msg::CloseAsked => self.close_asked(),
            Msg::Quit => self.quit(context),
            Msg::ComeForward => self.come_forward(),
            Msg::Activated(active) => {
                self.active = active;
                IN_VIEW.set(active);
                if active && self.started && self.last_sync.is_none_or(|at| at.elapsed() >= SYNC_INTERVAL) {
                    self.last_sync = Some(std::time::Instant::now());
                    spawn(services().sync.sync());
                }
            }
            Msg::DownloadsChanged => self.show_downloads(),
            Msg::DownloadFinished(download) => {
                // Whoever is looking at the app sees it there.
                if !self.active || self.hidden {
                    spawn(tell_finished(download));
                }
            }
            Msg::Open(request) => {
                if self.started {
                    self.open(request);
                } else {
                    self.request = Some(request); // After the question about the profile.
                }
            }
            Msg::OpenFile(path) => open_file(&path),
            Msg::Notified(choice) => {
                self.come_forward();
                if self.started {
                    self.notified(choice);
                }
            }
            Msg::ProfileChosen => {
                self.start();
                self.last_sync = Some(std::time::Instant::now());
            }
            Msg::SourcePicked(source, save) => {
                if let Some(Dialog::Sources(request)) = self.dialog.take() {
                    self.next_dialog();
                    tell(Msg::Chosen(*request, source, save));
                }
            }
            Msg::PinEntered(pin) => {
                if let Some(Dialog::Pin(_, answer)) = self.dialog.take() {
                    answer(pin);
                }
                self.next_dialog();
            }
            Msg::Dropped(paths) => {
                if let Some(path) = paths.first() {
                    open_file(path);
                }
            }
            Msg::PlayerLeft => native::update_jump_list(),
            Msg::Pad(button) => self.pad(GamepadButtons(button)),
        }
    }

    fn view(&self, (): &(), context: &mut ViewContext<Self>) -> View {
        context.window_title("Fernlight");
        context.window_visuals(self.visuals());
        context.on_color_scheme(context.callback(|scheme| Msg::Dark(scheme == ColorScheme::Dark)));
        context.on_window_placement(context.callback(Msg::Placed));

        let mut parts = Parts::new();
        parts.add("bar", self.title_bar(context));
        if self.started {
            parts.add("menu", self.navigation(context));
        } else {
            parts.add("profile", Border::new().grid_row(1).content(View::component::<dialogs::ProfilePicker>(())));
        }
        parts.with(self.dialog.as_ref(), "dialog", |d| d.view(&self.look));
        let mut root = Border::new()
            .drop_policy(DragDropPolicy {
                storage_items: Some(DragDropAction::new(DragDropOperation::Copy).caption("Play in Fernlight")),
                ..Default::default()
            })
            .on_drop(context.callback(|data| match data {
                DroppedData::StorageItems(items) => Msg::Dropped(items.into_iter().map(|i| i.path).collect()),
                _ => Msg::Dropped(Vec::new()),
            }))
            .on_preview_key_down(self.keys(context.sender()));
        if self.look.black {
            root = root.background(Color::rgb(0, 0, 0));
        }
        provide(&LOOK, self.look.clone(), root.content(parts.grid().rows([GridLength::Auto, GridLength::Star(1.0)])))
    }
}

impl Shell {
    fn visuals(&self) -> WindowVisuals {
        let mut visuals = WindowVisuals::new()
            .backdrop(if self.look.black { SystemBackdrop::None } else { SystemBackdrop::Mica })
            .theme(match self.theme.as_str() {
                "Light" => WindowTheme::Light,
                "Dark" | "Black" => WindowTheme::Dark,
                _ => WindowTheme::System,
            })
            .constraints(WindowConstraints { min_width: Some(640.0), min_height: Some(480.0), ..Default::default() })
            .icon(native::asset("Fernlight.ico").to_string_lossy().as_ref());
        // Only what is said the first time counts.
        match settings().window {
            Some(last) => {
                let place = windows::Win32::Foundation::RECT { left: last.x, top: last.y, right: last.x + last.width, bottom: last.y + last.height };
                let area = native::work_area_of(place);
                let last = last.within(fernlight_core::window::Rect::new(area.left, area.top, area.right, area.bottom));
                visuals = visuals.initial_placement(WindowPlacement { x: last.x, y: last.y, width: last.width, height: last.height, maximized: last.maximized });
            }
            None => {
                let area = native::work_area(HWND::default());
                let (width, height) = ((area.right - area.left) * 4 / 5, (area.bottom - area.top) * 4 / 5);
                let scale = native::scale();
                let (width, height) = (width.min((1600.0 * scale) as i32), height.min((1000.0 * scale) as i32));
                let (x, y) = (area.left + (area.right - area.left - width) / 2, area.top + (area.bottom - area.top - height) / 2);
                visuals = visuals.initial_placement(WindowPlacement { x, y, width, height, maximized: false });
            }
        }
        visuals
    }

    fn title_bar(&self, context: &ViewContext<Self>) -> View {
        let mut bar = TitleBar::new()
            .title("Fernlight")
            .is_back_button_visible(true)
            .is_back_button_enabled(self.started && !self.back.is_empty())
            .on_back_requested(context.callback(|()| Msg::Back))
            .is_pane_toggle_button_visible(self.started)
            .on_pane_toggle_requested(context.callback(|()| Msg::TogglePane));
        if self.started {
            let sender = context.sender();
            let search = AutoSuggestBox::new()
                .element_ref(&self.search_box)
                .width((self.look.width - 300.0).clamp(160.0, 360.0))
                .vertical_alignment(VerticalAlignment::Center)
                .placeholder_text(if settings().unify_youtube { "Search your add-ons and YouTube" } else { "Search your add-ons" })
                .query_icon(Symbol::Find)
                .text(&self.search)
                .items_source(self.suggestions.iter().map(String::as_str))
                .on_text_changed(context.callback(|text: std::rc::Rc<str>| Msg::Typed(text.to_string())))
                .on_suggestion_chosen(context.callback(|text: std::rc::Rc<str>| Msg::Suggestion(text.to_string())));
            bar = bar.content(
                Border::new()
                    .on_got_focus({
                        let sender = sender.clone();
                        // Not when the window starts with the focus here.
                        move |info: FocusEventInfo| {
                            if matches!(info.state, ElementFocusState::Pointer | ElementFocusState::Keyboard) {
                                sender.send(Msg::SearchFocus(true));
                            }
                        }
                    })
                    .on_preview_key_down(RoutedCallback::new(move |info: KeyEventInfo| {
                        sender.send(Msg::SearchKey(info.key.0));
                        false
                    }))
                    .content(search),
            );
        }
        bar.into()
    }

    fn navigation(&self, context: &ViewContext<Self>) -> View {
        let chosen = match self.visit.route {
            Route::Home => "home",
            Route::Library => "library",
            Route::Calendar => "calendar",
            Route::YouTube | Route::YouTubeList(_) => "youtube",
            Route::Downloads => "downloads",
            Route::Addons => "addons",
            Route::Account => "account",
            Route::Settings => "settings",
            _ => "",
        };
        let item = |tag: &'static str, name: &str, icon: Icon| -> KeyedView {
            keyed(tag, NavigationViewItem::new().icon(icon).tag(tag).is_selected(chosen == tag).automation_name(name).content(name))
        };
        let downloads = if self.active_downloads > 0 {
            let name = Grid::new().columns([GridLength::Star(1.0), GridLength::Auto]).children((
                TextBlock::new().text("Downloads"),
                InfoBadge::new().value(self.active_downloads as i32).grid_column(1).vertical_alignment(VerticalAlignment::Center),
            ));
            keyed(
                "downloads",
                NavigationViewItem::new().icon(Symbol::Download).tag("downloads").is_selected(chosen == "downloads").automation_name("Downloads").content(name),
            )
        } else {
            item("downloads", "Downloads", Symbol::Download.into())
        };
        let mut content = Parts::new();
        content
            .with(self.update.as_ref(), "update", |update| {
                InfoBar::new()
                    .title("A new version is ready")
                    .message(format!("Fernlight {} can be downloaded.", update.version))
                    .is_open(true)
                    .on_closed(context.callback(|()| Msg::UpdateClosed))
                    .action_button(button("Open the download page", {
                        let page = update.page.clone();
                        move || native::browse(&page)
                    }))
                    .into()
            })
            .add(
                "page",
                Grid::new().grid_row(1).element_ref(&self.page_host).keyed_children([keyed(self.visit.id, pages::view(&self.visit))]),
            )
            .with(self.notice.as_ref(), "notice", |text| {
                Border::new()
                    .grid_row(1)
                    .max_width(560.0)
                    .margin(24.0)
                    .corner_radius(4.0)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .background(ThemeBrush::SolidBackground)
                    .content(InfoBar::new().message(text).is_open(true).automation_live_setting(AutomationLiveSetting::Polite).on_closed(context.callback(|()| Msg::Untell)))
                    .into()
            });
        let mut menu = NavigationView::new()
            .grid_row(1)
            .is_back_button_visible(NavigationViewBackButtonVisible::Collapsed)
            .is_pane_toggle_button_visible(false)
            .is_settings_visible(false)
            .open_pane_length(220.0)
            .on_selection_changed(context.callback(|tag: Option<std::rc::Rc<str>>| Msg::Menu(tag.map(|t| t.to_string()))))
            .on_is_pane_open_changed(context.callback(Msg::PaneOpen))
            .keyed_menu_items([
                item("home", "Home", Symbol::Home.into()),
                item("library", "Library", Symbol::Library.into()),
                item("calendar", "Calendar", Symbol::Calendar.into()),
                item("youtube", "YouTube", Icon::font("\u{E714}")),
                downloads,
                item("addons", "Add-ons", Icon::font("\u{EA86}")),
            ])
            .keyed_footer_menu_items([
                item("open", "Open media", Symbol::OpenFile.into()),
                item("account", "Account", Symbol::Contact.into()),
                item("settings", "Settings", Symbol::Setting.into()),
            ]);
        if self.pane_chosen {
            menu = menu.is_pane_open(self.pane_open);
        }
        menu.content(content.grid().rows([GridLength::Auto, GridLength::Star(1.0)])).into()
    }

    fn keys(&self, sender: LocalSender<Msg>) -> RoutedCallback<KeyEventInfo> {
        RoutedCallback::new(move |info: KeyEventInfo| {
            const BROWSER_BACK: u32 = 0xA6;
            const BROWSER_FORWARD: u32 = 0xA7;
            const GAMEPAD: std::ops::RangeInclusive<u32> = 195..=218;
            let (alt, control) = (info.status.is_menu_down, info.modifiers.contains(InputModifiers::CONTROL));
            let message = match info.key.0 {
                0x25 if alt => Msg::Back,
                0x27 if alt => Msg::Forward,
                BROWSER_BACK => Msg::Back,
                BROWSER_FORWARD => Msg::Forward,
                0x46 if control && !alt => Msg::Find,
                0x74 => Msg::Refresh,
                // WinUI may turn the same press into a key, which would count twice.
                key => return GAMEPAD.contains(&key),
            };
            sender.send(message);
            true
        })
    }

    // Game controller

    fn pad(&mut self, button: GamepadButtons) {
        let (window, flyout) = (self.window, roots::has_flyout(self.window));
        let go = |direction, key| {
            // Menus and lists know what to do with the arrow keys themselves.
            if flyout { native::press(key) } else { roots::move_focus(window, direction) }
        };
        match button {
            GamepadButtons::DPadUp => go(FocusNavigationDirection::Up, VK_UP),
            GamepadButtons::DPadDown => go(FocusNavigationDirection::Down, VK_DOWN),
            GamepadButtons::DPadLeft => go(FocusNavigationDirection::Left, VK_LEFT),
            GamepadButtons::DPadRight => go(FocusNavigationDirection::Right, VK_RIGHT),
            GamepadButtons::A => native::press(if flyout || !roots::is_on_button(window) { VK_RETURN } else { VK_SPACE }),
            GamepadButtons::X | GamepadButtons::Menu if !flyout => native::press(VK_APPS),
            GamepadButtons::B if flyout => native::press(VK_ESCAPE),
            GamepadButtons::B => tell(Msg::Back),
            GamepadButtons::Y if !flyout && self.started => tell(Msg::Find),
            _ => {}
        }
    }

    // The window

    fn ready(&mut self, window: HWND) {
        self.window = window;
        WINDOW.set(window);
        native::watch_messages(window, move |_, message, w, _| {
            if message == WM_CLOSE {
                tell(Msg::CloseAsked);
                return Some(LRESULT(0));
            }
            if message == WM_ACTIVATE {
                tell(Msg::Activated(w.0 & 0xFFFF != 0));
            }
            if message == native::button_created_message() {
                tell(Msg::DownloadsChanged);
            }
            None
        });
        roots::attach(window, |happened| match happened {
            Happened::Known => {}
            Happened::SideBack => tell(Msg::Back),
            Happened::SideForward => tell(Msg::Forward),
        });
        pad::attach(window, |button| tell(Msg::Pad(button.0)));
        self.taskbar = Some(Taskbar::new(window));
        self.show_downloads();
        services().downloads.start();
        native::start_notifications(|choice| tell(Msg::Notified(choice)));
        if native::is_in_front(window) {
            tell(Msg::Activated(true));
        }
    }

    /// Remembers the ordinary place also while the window is maximised.
    fn placed(&mut self, at: WindowPlacement) {
        if at.width < 200 || at.height < 200 || self.hidden {
            return;
        }
        self.place = Some(WindowPlace { x: at.x, y: at.y, width: at.width, height: at.height, maximized: at.maximized });
        player::dock();
    }

    fn save_place(&self) {
        if let Some(place) = self.place {
            services().settings.update(|s| s.window = Some(place));
        }
    }

    fn close_asked(&mut self) {
        if self.quitting {
            return;
        }
        if settings().close_to_tray {
            self.hide();
        } else if services().downloads.has_active() {
            self.ask(Dialog::KeepSaving);
        } else {
            tell(Msg::Quit);
        }
    }

    fn hide(&mut self) {
        player::close();
        self.save_place();
        self.hidden = true;
        crate::set_tray(true);
        native::show(self.window, SW_HIDE);
    }

    fn come_forward(&mut self) {
        self.hidden = false;
        crate::set_tray(false);
        native::come_forward(self.window);
    }

    fn quit(&mut self, context: &ComponentContext<Self>) {
        self.quitting = true;
        self.save_place();
        native::stop_notifications();
        player::close();
        // They go on at the next start. Without this they would have to check more of what they have.
        fernlight_core::util::runtime().block_on(within(Duration::from_secs(4), async {
            let services = services();
            futures::join!(services.downloads.stop(), services.trakt.flush())
        }));
        crate::set_tray(false);
        context.close_window();
        crate::exit();
    }

    fn show_downloads(&mut self) {
        let running: Vec<Download> = services().downloads.all().into_iter().filter(Download::is_active).collect();
        self.active_downloads = running.len();
        if let Some(taskbar) = &self.taskbar {
            taskbar.set_progress((!running.is_empty()).then(|| running.iter().map(Download::fraction).sum::<f64>() / running.len() as f64));
        }
        native::set_saving(!running.is_empty());
    }

    fn start(&mut self) {
        self.started = true;
        native::update_jump_list();
        spawn(look_for_news());
        if let Some(request) = self.request.take() {
            self.open(request);
        }
    }

    // Going from page to page

    fn go(&mut self, route: Route) {
        if !self.started || self.visit.route == route {
            return;
        }
        for visit in self.forward.drain(..) {
            forget(visit.id);
        }
        let visit = Visit { id: self.next_visit, route };
        self.next_visit += 1;
        self.back.push(std::mem::replace(&mut self.visit, visit));
    }

    fn menu(&mut self, tag: Option<&str>) {
        let route = match tag {
            Some("home") => Route::Home,
            Some("library") => Route::Library,
            Some("calendar") => Route::Calendar,
            Some("youtube") if !matches!(self.visit.route, Route::YouTubeList(_)) => Route::YouTube,
            Some("downloads") => Route::Downloads,
            Some("addons") => Route::Addons,
            Some("account") => Route::Account,
            Some("settings") => Route::Settings,
            Some("open") => return self.ask(Dialog::OpenMedia),
            _ => return,
        };
        self.go(route);
    }

    // The search box

    /// Earlier searches that contain what has been typed so far.
    fn suggest(&mut self) {
        let typed = self.search.trim();
        self.suggestions =
            settings().searches.iter().filter(|q| contains_ignoring_case(q, typed) && !q.eq_ignore_ascii_case(typed)).cloned().collect();
    }

    fn submit(&mut self) {
        let query = self.search.trim().to_owned();
        self.suggestions.clear();
        if query.is_empty() {
            return;
        }
        if settings().unify_youtube && is_address(&query) {
            actions::open_youtube(query);
            return;
        }
        services().settings.add_search(&query);
        self.go(Route::Search(query));
    }

    // Dialogs. Only one can be open.

    fn ask(&mut self, dialog: Dialog) {
        if self.dialog.is_some() {
            self.waiting_dialogs.push(dialog);
        } else {
            self.dialog = Some(dialog);
        }
    }

    fn dialog_closed(&mut self, result: ContentDialogResult) {
        let closed = self.dialog.take();
        if let (Some(Dialog::KeepSaving), result) = (&closed, result) {
            match result {
                ContentDialogResult::Primary => self.hide(),
                ContentDialogResult::Secondary => tell(Msg::Quit),
                _ => {}
            }
        }
        if let (Some(Dialog::Torrents(what)), ContentDialogResult::Primary) = (closed, result) {
            let (request, source, save) = *what;
            tell(Msg::TorrentsAllowed(request, source, save));
        }
        self.next_dialog();
    }

    fn next_dialog(&mut self) {
        if self.dialog.is_none() && !self.waiting_dialogs.is_empty() {
            self.dialog = Some(self.waiting_dialogs.remove(0));
        }
    }

    // Playing

    /// Asks which source to use, then plays it.
    fn sources(&mut self, request: SourcesRequest) {
        if matches!(self.dialog, Some(Dialog::Sources(_))) {
            return;
        }
        let services = services();
        if !request.ask && !request.save {
            if let Some(saved) = services.downloads.find(&request.target, &services.owner()) {
                tell(Msg::Play(PlayerRequest::from_source(request.target, saved.local(), request.episodes)));
                return;
            }
            if let Some(last) = services.remembered(&request.target).filter(|s| !services.resolver.needs_consent(s) || settings().allow_torrents) {
                tell(Msg::Play(PlayerRequest { is_reused: true, ..PlayerRequest::from_source(request.target, last, request.episodes) }));
                return;
            }
        }
        self.come_forward(); // The player's own window may cover this one.
        self.ask(Dialog::Sources(Box::new(request)));
    }

    fn use_source(&mut self, request: SourcesRequest, source: StreamSource, save: bool, context: &ComponentContext<Self>) {
        if !save {
            return self.play(PlayerRequest::from_source(request.target, source, request.episodes), context);
        }
        let services = services();
        if let Err(error) = services.downloads.add(&request.target, &source, &services.owner(), now()) {
            self.ask(Dialog::Message("This source cannot be saved".into(), error.message));
        }
    }

    /// Opens the video in a window of its own, in place of the one that is playing.
    fn play(&mut self, request: PlayerRequest, context: &ComponentContext<Self>) {
        player::remember(&request);
        let request = if request.stays {
            match player::swap(request) {
                Some(request) => request,
                None => return,
            }
        } else {
            request
        };
        player::close();
        if player::other::play(&request) {
            return;
        }
        player::open(request, context);
    }

    // Opening from outside the app

    fn open(&mut self, request: OpenRequest) {
        match request {
            OpenRequest::File(file) => open_file(&file),
            OpenRequest::Resume(key) => match services().continue_watching().into_iter().find(|p| p.key() == key) {
                Some(entry) => actions::resume(entry, false),
                None => say("That title is no longer in Continue watching."),
            },
        }
    }

    /// The user clicked a notification.
    fn notified(&mut self, choice: HashMap<String, String>) {
        let of = |name: &str| choice.get(name).cloned().unwrap_or_default();
        let services = services();
        match of("do").as_str() {
            "downloads" => self.go(Route::Downloads),
            "download" => match services.downloads.all().into_iter().find(|d| d.id == of("id") && d.is_playable()) {
                Some(download) => play_download(download),
                None => self.go(Route::Downloads),
            },
            action @ ("details" | "episode") => {
                let item = MediaItem::new(&of("id"), "series", &of("name"));
                let known = services.library.find(&item).map(|e| e.item).or_else(|| services.progress.of(&item).into_iter().next().map(|p| p.item));
                let item = known.unwrap_or(item);
                if action == "details" {
                    return self.go(Route::Details(Box::new(item)));
                }
                let wanted = of("episode");
                spawn(async move {
                    let details = actions::find(&item).await;
                    match details.as_ref().and_then(|d| d.episodes.iter().find(|e| e.id == wanted)) {
                        Some(episode) => {
                            let target = PlaybackTarget::episode(item, episode.clone());
                            show_sources(SourcesRequest::new(target, details.map(|d| d.episodes).unwrap_or_default(), false));
                        }
                        None => show_details(&item),
                    }
                });
            }
            _ => {}
        }
    }
}

/// Plays a saved video. This works without internet.
fn play_download(download: Download) {
    spawn(async move {
        let mut episodes = Vec::new();
        if download.episode.is_some() {
            // With internet, the add-ons know all episodes.
            if let Some(Ok(Some(details))) = within(Duration::from_secs(2), services().addons.details(&download.item)).await {
                episodes = details.episodes;
            }
            if !episodes.iter().any(|e| e.id == download.video_id) {
                episodes = services().downloads.following(&download);
            }
        }
        tell(Msg::Play(PlayerRequest::from_source(download.target(), download.local(), Arc::new(episodes))));
    });
}

pub fn open_file(path: &str) {
    let name = file_name(path).to_owned();
    if path.contains("://") {
        play_loose(path, &name);
    } else if !Path::new(path).is_file() {
        say(format!("There is no file {path}"));
    } else if !is_video(path) {
        say(format!("Fernlight does not open files like {name}"));
    } else {
        play_loose(&file_url(path), &name);
    }
}

/// Plays something that no add-on knows.
pub fn play_loose(url: &str, name: &str) {
    let item = MediaItem::new(url, "file", name);
    tell(Msg::Play(PlayerRequest::new(PlaybackTarget::movie(item, url), url.to_owned())));
}

/// Plays what an address points to.
pub fn play_address(address: &url::Url) {
    let name = address.path_segments().and_then(|mut s| s.next_back()).map(unescape).filter(|n| !n.is_empty());
    play_loose(address.as_str(), &name.unwrap_or_else(|| address.host_str().unwrap_or_default().to_owned()));
}

pub fn choose_file(window: HWND) {
    if let Some(file) = native::pick(window, &native::Pick::File("Videos", &VIDEO_TYPES)) {
        open_file(&file.to_string_lossy());
    }
}

async fn tell_finished(download: Download) {
    let text = join([Some(download.item.name.clone()), Some(download.target().subtitle())]);
    let picture = download.item.background.as_deref().or(download.item.poster.as_deref());
    native::notify(
        "Ready to watch offline",
        &text,
        picture,
        Choice { text: "", arguments: vec![("do", "downloads")] },
        vec![Choice { text: "Play", arguments: vec![("do", "download"), ("id", &download.id)] }],
    )
    .await;
}

// News

/// Looks for a new version once a day, and for new episodes every hour, as long as the app runs.
async fn look_for_news() {
    tokio::time::sleep(FIRST_NEWS).await;
    loop {
        look_for_version().await;
        look_for_episodes().await;
        tokio::time::sleep(NEWS_INTERVAL).await;
    }
}

async fn look_for_version() {
    let store = &services().settings;
    let settings = store.get();
    if !settings.check_updates || (now() - settings.update_checked_at).to_std().is_ok_and(|age| age < updates::INTERVAL) {
        return;
    }
    store.update(|s| s.update_checked_at = now());
    if let Some(Ok(Some(update))) = within(Duration::from_secs(20), updates::find(&services().service_http, VERSION)).await
        && update.version != settings.update_ignored
    {
        tell(Msg::Update(update));
    }
}

async fn look_for_episodes() {
    let services = services();
    let settings = services.settings.get();
    if !settings.notify_episodes {
        return;
    }
    let (told, now) = (settings.episodes_told_at, now());
    if told <= Time::UNIX_EPOCH {
        // From now on. What came out before is no news.
        return services.settings.update(|s| s.episodes_told_at = now);
    }
    services.addons.ensure_loaded().await;
    let library: Vec<_> = services.library.entries().into_iter().filter(|e| !matches!(e.list(), WatchStatus::Dropped | WatchStatus::OnHold)).collect();
    let series = calendar::followed(&library, &services.progress.all(), now);
    let Some((episodes, _)) = within(Duration::from_secs(120), services.calendar.get(series)).await else {
        return log("The search for new episodes took too long");
    };
    services.settings.update(|s| s.episodes_told_at = now);
    // One for each series, because a whole season can come out at once.
    let mut news: Vec<Vec<calendar::Airing>> = Vec::new();
    for airing in calendar::news(&episodes, told, &services.progress.all(), now) {
        match news.iter_mut().find(|group| group[0].series.id == airing.series.id) {
            Some(group) => group.push(airing),
            None => news.push(vec![airing]),
        }
    }
    for group in news.iter().take(MOST_NEWS) {
        let (series, episode) = (&group[0].series, &group[0].episode);
        let text = if group.len() == 1 { join([Some(episode.label()), Some(episode.title.clone())]) } else { format!("{} new episodes", group.len()) };
        let about = |action| vec![("do", action), ("id", series.id.as_str()), ("name", series.name.as_str()), ("episode", episode.id.as_str())];
        let picture = episode.thumbnail.as_deref().or(series.background.as_deref()).or(series.poster.as_deref());
        native::notify(
            &series.name,
            &text,
            picture,
            Choice { text: "", arguments: about("details") },
            vec![Choice { text: "Play", arguments: about("episode") }, Choice { text: "Show details", arguments: about("details") }],
        )
        .await;
    }
    if news.len() > MOST_NEWS {
        let names: Vec<&str> = news.iter().skip(MOST_NEWS).map(|g| g[0].series.name.as_str()).collect();
        native::notify("More new episodes", &names.join(", "), None, Choice { text: "", arguments: vec![("do", "")] }, vec![]).await;
    }
}

/// Asks for a source of something in Continue watching, or plays it from YouTube.
pub fn resume(entry: &ProgressEntry) {
    actions::resume(entry.clone(), false);
}

pub fn play_youtube(video: &YouTubeVideo) {
    tell(Msg::Play(PlayerRequest::youtube(video.clone())));
}
