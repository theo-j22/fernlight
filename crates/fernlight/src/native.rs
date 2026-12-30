//! What the app asks of Windows itself, beside its windows.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use fernlight_core::progress::ProgressEntry;
use fernlight_core::requests::{RESUME, quote};
use fernlight_core::storage::log;
use fernlight_core::util::file_url;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::EnhancedStorage::PKEY_Title;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::Common::{COMDLG_FILTERSPEC, IObjectArray, IObjectCollection};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{HSTRING, Interface, PCWSTR, Result};

use crate::services::{services, settings, test_folder};

// Folders, addresses and files

fn known_folder(id: &windows_core::GUID) -> Option<PathBuf> {
    // SAFETY: Windows makes the text, and it is freed once it was read.
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0.cast()));
        text.map(PathBuf::from)
    }
}

pub fn videos_folder() -> PathBuf {
    known_folder(&FOLDERID_Videos).unwrap_or_default()
}

/// The folder with the program, where its other files are.
pub fn program_folder() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

pub fn asset(name: &str) -> PathBuf {
    program_folder().join("Assets").join(name)
}

/// Opens an address or a file with what the user has chosen for it.
pub fn open(address: &str) {
    let address = HSTRING::from(address);
    // SAFETY: both texts outlive the call.
    unsafe { ShellExecuteW(None, windows_core::w!("open"), &address, None, None, SW_SHOWNORMAL) };
}

/// Opens an address from the web in the browser. Others could start programs.
pub fn browse(address: &str) {
    if fernlight_core::util::web(address).is_some() {
        open(address);
    }
}

/// Shows a file in its folder.
pub fn reveal(file: &Path) {
    let file = HSTRING::from(file.as_os_str());
    // SAFETY: the list of ids is freed after its use.
    unsafe {
        let ids = ILCreateFromPathW(&file);
        if !ids.is_null() {
            SHOpenFolderAndSelectItems(ids, None, 0).ok();
            ILFree(Some(ids));
        }
    }
}

pub fn copy(text: &str) {
    let words: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: the memory is as large as the text, and belongs to the clipboard once that has taken it.
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        EmptyClipboard().ok();
        if let Ok(memory) = GlobalAlloc(GMEM_MOVEABLE, words.len() * 2) {
            let to = GlobalLock(memory).cast::<u16>();
            std::ptr::copy_nonoverlapping(words.as_ptr(), to, words.len());
            GlobalUnlock(memory).ok();
            if SetClipboardData(13, Some(HANDLE(memory.0))).is_err() {
                GlobalFree(Some(memory)).ok();
            }
        }
        CloseClipboard().ok();
    }
}

/// What the user can choose in a dialog of Windows.
pub enum Pick<'a> {
    Folder,
    /// Files with one of these endings, and what they are called together.
    File(&'a str, &'a [&'a str]),
    /// Where to save, with the suggested name.
    Save(&'a str),
}

/// Asks for a file or a folder. The dialog keeps the windows of the app going while it is open.
pub fn pick(owner: HWND, what: &Pick) -> Option<PathBuf> {
    // SAFETY: every text outlives the dialog.
    let chosen = unsafe {
        (|| -> Result<PathBuf> {
            let dialog: IFileDialog = if matches!(what, Pick::Save(_)) {
                CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?
            } else {
                CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?
            };
            let (mut names, mut endings) = (HSTRING::new(), HSTRING::new());
            match what {
                Pick::Folder => dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS)?,
                Pick::File(name, types) => {
                    names = HSTRING::from(*name);
                    endings = HSTRING::from(types.iter().map(|t| format!("*{t}")).collect::<Vec<_>>().join(";"));
                    dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(names.as_ptr()), pszSpec: PCWSTR(endings.as_ptr()) }])?;
                }
                Pick::Save(name) => dialog.SetFileName(&HSTRING::from(*name))?,
            }
            dialog.Show(Some(owner))?;
            drop((names, endings));
            let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let text = path.to_string().unwrap_or_default();
            CoTaskMemFree(Some(path.0.cast()));
            Ok(PathBuf::from(text))
        })()
    };
    chosen.ok()
}

// Windows

type Handler = Box<dyn Fn(HWND, u32, WPARAM, LPARAM) -> Option<LRESULT>>;

/// Sees every message to a window before the window does. An answer keeps it from the window.
pub fn watch_messages(window: HWND, handler: impl Fn(HWND, u32, WPARAM, LPARAM) -> Option<LRESULT> + 'static) {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(100);
    let handler: Box<Handler> = Box::new(Box::new(handler));
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // SAFETY: the handler lives until the window is destroyed, which is the last message.
    unsafe {
        let data = Box::into_raw(handler);
        if !SetWindowSubclass(window, Some(message), id, data as usize).as_bool() {
            drop(Box::from_raw(data));
        }
    }
}

unsafe extern "system" fn message(window: HWND, message: u32, w: WPARAM, l: LPARAM, id: usize, data: usize) -> LRESULT {
    // SAFETY: the data is the handler from above.
    unsafe {
        if message == WM_NCDESTROY {
            RemoveWindowSubclass(window, Some(self::message), id).ok().ok();
            drop(Box::from_raw(data as *mut Handler));
            return DefSubclassProc(window, message, w, l);
        }
        let handler = data as *const Handler;
        (*handler)(window, message, w, l).unwrap_or_else(|| DefSubclassProc(window, message, w, l))
    }
}

pub fn hwnd(raw: *mut core::ffi::c_void) -> HWND {
    HWND(raw)
}

pub fn show(window: HWND, how: SHOW_WINDOW_CMD) {
    // SAFETY: a window that is gone is only refused.
    unsafe { ShowWindow(window, how) }.ok().ok();
}

/// Brings a window to the front, also if it was minimised or hidden.
pub fn come_forward(window: HWND) {
    // SAFETY: as above.
    unsafe {
        if IsIconic(window).as_bool() {
            ShowWindow(window, SW_RESTORE).ok().ok();
        } else {
            ShowWindow(window, SW_SHOW).ok().ok();
        }
        SetForegroundWindow(window).ok().ok();
    }
}

pub fn is_in_front(window: HWND) -> bool {
    // SAFETY: this only asks.
    unsafe { GetForegroundWindow() == window }
}

/// The part of a window's screen that the taskbar leaves free.
pub fn work_area(window: HWND) -> RECT {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: the structure says how large it is.
    unsafe { GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut info) }.ok().ok();
    info.rcWork
}

pub fn work_area_of(place: RECT) -> RECT {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect};
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: as above.
    unsafe { GetMonitorInfoW(MonitorFromRect(&place, MONITOR_DEFAULTTONEAREST), &mut info) }.ok().ok();
    info.rcWork
}

/// Presses a key for the window in front, for menus and other controls that know what to do with it.
pub fn press(key: VIRTUAL_KEY) {
    let input = |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: key, dwFlags: flags, ..Default::default() } } };
    // SAFETY: the inputs are complete.
    unsafe { SendInput(&[input(KEYBD_EVENT_FLAGS(0)), input(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32) };
}

// Staying awake

thread_local! {
    static AWAKE: Cell<(bool, bool)> = const { Cell::new((false, false)) };
}

fn stay_awake(playing: bool, saving: bool) {
    if AWAKE.replace((playing, saving)) == (playing, saving) {
        return;
    }
    let wish = match (playing, saving) {
        (true, _) => ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED,
        (_, true) => ES_SYSTEM_REQUIRED,
        _ => Default::default(),
    };
    // SAFETY: Windows keeps the wish for this thread, which is always the one of the windows.
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | wish) };
}

/// Stops the screen from turning off during playback.
pub fn set_playing(playing: bool) {
    stay_awake(playing, AWAKE.get().1);
}

/// Stops the PC from sleeping while it saves videos.
pub fn set_saving(saving: bool) {
    stay_awake(AWAKE.get().0, saving);
}

/// Whether Windows is saving energy, which is a reason to leave out what is only nice to have.
pub fn saves_energy() -> bool {
    use windows::System::Power::{EnergySaverStatus, PowerManager};
    PowerManager::EnergySaverStatus().is_ok_and(|s| s == EnergySaverStatus::On)
}

// The taskbar

/// A button below the small picture of a window in the taskbar.
#[derive(Clone, PartialEq)]
pub struct TaskButton {
    /// The name of a file in Assets.
    pub icon: &'static str,
    pub tip: String,
    pub enabled: bool,
}

/// Progress on a window's icon in the taskbar, and buttons below its small picture.
pub struct Taskbar {
    window: HWND,
    list: RefCell<Option<ITaskbarList3>>,
    percent: Cell<Option<u64>>,
    buttons: RefCell<Vec<TaskButton>>,
    has_buttons: Cell<bool>,
}

pub fn button_created_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: the text is a constant.
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(windows_core::w!("TaskbarButtonCreated")) })
}

/// Which of its buttons a message to the window is about.
pub fn clicked_button(message: u32, w: WPARAM) -> Option<usize> {
    (message == WM_COMMAND && (w.0 >> 16) & 0xFFFF == THBN_CLICKED as usize).then_some(w.0 & 0xFFFF)
}

impl Taskbar {
    pub fn new(window: HWND) -> Self {
        button_created_message();
        let bar = Self { window, list: RefCell::default(), percent: Cell::default(), buttons: RefCell::default(), has_buttons: Cell::default() };
        // The window may have had its icon for a while.
        bar.created();
        bar
    }

    /// Windows has made the icon. It does so again when Explorer restarts.
    pub fn created(&self) {
        // SAFETY: COM runs on this thread.
        let list = unsafe { CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER).and_then(|list| list.HrInit().map(|()| list)) };
        *self.list.borrow_mut() = list.map_err(|e| log(e.message())).ok();
        self.has_buttons.set(false);
        self.show_progress();
        self.show_buttons();
    }

    /// Shows how far the downloads are, or nothing.
    pub fn set_progress(&self, fraction: Option<f64>) {
        let percent = fraction.map(|f| (f * 100.0).round() as u64);
        if self.percent.replace(percent) != percent {
            self.show_progress();
        }
    }

    /// The buttons, which can change but not in number.
    pub fn set_buttons(&self, buttons: Vec<TaskButton>) {
        if *self.buttons.borrow() != buttons {
            *self.buttons.borrow_mut() = buttons;
            self.show_buttons();
        }
    }

    fn show_progress(&self) {
        let Some(list) = &*self.list.borrow() else { return };
        // SAFETY: a window that is gone is only refused.
        unsafe {
            list.SetProgressState(self.window, if self.percent.get().is_some() { TBPF_NORMAL } else { TBPF_NOPROGRESS }).ok();
            if let Some(percent) = self.percent.get() {
                list.SetProgressValue(self.window, percent, 100).ok();
            }
        }
    }

    fn show_buttons(&self) {
        let (list, buttons) = (self.list.borrow(), self.buttons.borrow());
        let Some(list) = list.as_ref().filter(|_| !buttons.is_empty()) else { return };
        let data: Vec<THUMBBUTTON> = buttons
            .iter()
            .enumerate()
            .map(|(id, button)| {
                let mut tip = [0; 260];
                for (to, from) in tip.iter_mut().take(259).zip(button.tip.encode_utf16()) {
                    *to = from;
                }
                THUMBBUTTON {
                    dwMask: THB_ICON | THB_TOOLTIP | THB_FLAGS,
                    iId: id as u32,
                    hIcon: icon(button.icon),
                    szTip: tip,
                    dwFlags: if button.enabled { THBF_ENABLED } else { THBF_DISABLED },
                    ..Default::default()
                }
            })
            .collect();
        // SAFETY: as above.
        unsafe {
            if self.has_buttons.get() {
                list.ThumbBarUpdateButtons(self.window, &data).ok();
            } else {
                self.has_buttons.set(list.ThumbBarAddButtons(self.window, &data).is_ok());
            }
        }
    }
}

fn icon(name: &'static str) -> HICON {
    thread_local! {
        static ICONS: RefCell<Vec<(&'static str, HICON)>> = const { RefCell::new(Vec::new()) };
    }
    if let Some(icon) = ICONS.with_borrow(|all| all.iter().find(|(n, _)| *n == name).map(|(_, i)| *i)) {
        return icon;
    }
    // SAFETY: the path outlives the call.
    let icon = unsafe {
        let size = GetSystemMetrics(SM_CXSMICON);
        LoadImageW(None, &HSTRING::from(asset(name).as_os_str()), IMAGE_ICON, size, size, LR_LOADFROMFILE).map(|h| HICON(h.0)).unwrap_or_default()
    };
    ICONS.with_borrow_mut(|all| all.push((name, icon)));
    icon
}

/// Titles to go on with, in the menu that Windows shows for the icon on the taskbar.
pub fn update_jump_list() {
    const MOST: usize = 6;
    thread_local! {
        static SHOWN: RefCell<Option<Vec<(String, String)>>> = const { RefCell::new(None) };
    }
    // Nothing from a test may end up in the user's taskbar.
    if test_folder().is_some() {
        return;
    }
    let name = |entry: &ProgressEntry| match entry.number {
        Some(number) => format!("{}, S{} E{number}", entry.item.name, entry.season.unwrap_or(1)),
        None => entry.item.name.clone(),
    };
    let entries: Vec<(String, String)> = if settings().jump_list {
        services().continue_watching().iter().take(MOST).map(|e| (name(e), format!("{RESUME} {}", quote(&e.key())))).collect()
    } else {
        Vec::new()
    };
    if SHOWN.with_borrow(|shown| shown.as_ref() == Some(&entries)) {
        return;
    }
    // SAFETY: COM runs on this thread, and every text outlives its call.
    match unsafe { write_jump_list(&entries) } {
        Ok(()) => SHOWN.set(Some(entries)),
        Err(error) => log(error.message()),
    }
}

unsafe fn write_jump_list(entries: &[(String, String)]) -> Result<()> {
    unsafe {
        let list: ICustomDestinationList = CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
        let mut slots = 0;
        let removed: IObjectArray = list.BeginList(&mut slots)?;
        // Windows refuses a list with something that the user has just taken out of it.
        let unwanted: HashSet<String> = (0..removed.GetCount()?)
            .filter_map(|at| {
                let link: IShellLinkW = removed.GetAt(at).ok()?;
                let mut text = [0; 1024];
                link.GetArguments(&mut text).ok()?;
                Some(String::from_utf16_lossy(&text[..text.iter().position(|c| *c == 0).unwrap_or(text.len())]))
            })
            .collect();
        let links: IObjectCollection = CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
        let program = HSTRING::from(std::env::current_exe().unwrap_or_default().as_os_str());
        for (name, arguments) in entries.iter().filter(|(_, arguments)| !unwanted.contains(arguments)) {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&program)?;
            link.SetArguments(&HSTRING::from(arguments))?;
            link.SetIconLocation(&program, 0)?;
            let store: IPropertyStore = link.cast()?;
            // The list copies the text, so nothing has to be freed here.
            let text = HSTRING::from(name);
            let mut title = PROPVARIANT::default();
            (*title.Anonymous.Anonymous).vt = VT_LPWSTR;
            (*title.Anonymous.Anonymous).Anonymous.pwszVal = windows_core::PWSTR(text.as_ptr().cast_mut());
            store.SetValue(&PKEY_Title, &title)?;
            store.Commit()?;
            links.AddObject(&link)?;
        }
        if links.GetCount()? > 0 {
            list.AppendCategory(windows_core::w!("Continue watching"), &links)?;
        }
        list.CommitList()
    }
}

// Notifications

/// What a click on a notification, or on one of its buttons, does.
pub struct Choice<'a> {
    pub text: &'a str,
    pub arguments: Vec<(&'a str, &'a str)>,
}

static NOTIFIES: OnceLock<bool> = OnceLock::new();

/// Starts to listen for clicks on notifications, which come on another thread.
pub fn start_notifications(chosen: impl Fn(std::collections::HashMap<String, String>) + Send + Sync + 'static) {
    use crate::winui::*;
    // Windows would remember a test copy as the app to open.
    if test_folder().is_some() {
        return;
    }
    let started = (|| -> Result<()> {
        if !AppNotificationManager::IsSupported()? {
            return Ok(());
        }
        let manager = AppNotificationManager::Default()?;
        // Windows wants to know who listens before it registers.
        std::mem::forget(manager.NotificationInvoked(move |_, args| {
            if let Some(argument) = args.as_ref().and_then(|a| a.Argument().ok()) {
                chosen(read_arguments(&argument));
            }
        })?);
        manager.Register()?;
        NOTIFIES.set(true).ok();
        Ok(())
    })();
    // Without them the app works as before.
    if let Err(error) = started {
        log(error.message());
    }
}

pub fn stop_notifications() {
    if NOTIFIES.get().is_some() {
        crate::winui::AppNotificationManager::Default().and_then(|m| m.Unregister()).ok();
    }
}

fn read_arguments(text: &str) -> std::collections::HashMap<String, String> {
    text.split(';').filter_map(|part| part.split_once('=')).map(|(name, value)| (fernlight_core::util::unescape(name), fernlight_core::util::unescape(value))).collect()
}

fn write_arguments(arguments: &[(&str, &str)]) -> String {
    use fernlight_core::util::escape;
    arguments.iter().map(|(name, value)| format!("{}={}", escape(name), escape(value))).collect::<Vec<_>>().join(";")
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Shows a notification with a picture and buttons. Returns false if Windows does not show it.
pub async fn notify(title: &str, text: &str, picture: Option<&str>, click: Choice<'_>, buttons: Vec<Choice<'_>>) -> bool {
    if NOTIFIES.get().is_none() {
        return false;
    }
    let hero = notification_picture(picture).await.map(|file| format!(r#"<image placement="hero" src="{}"/>"#, xml(&file_url(file)))).unwrap_or_default();
    let actions: String =
        buttons.iter().map(|b| format!(r#"<action content="{}" arguments="{}"/>"#, xml(b.text), xml(&write_arguments(&b.arguments)))).collect();
    let made = format!(
        r#"<toast launch="{}"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text>{hero}</binding></visual><actions>{actions}</actions></toast>"#,
        xml(&write_arguments(&click.arguments)),
        xml(title),
        xml(text)
    );
    let shown = crate::winui::AppNotification::CreateInstance(&made)
        .and_then(|n| crate::winui::AppNotificationManager::Default()?.Show(&n));
    shown.map_err(|e| log(e.message())).is_ok()
}

/// Windows only takes pictures from this PC.
async fn notification_picture(url: Option<&str>) -> Option<PathBuf> {
    let bytes = tokio::time::timeout(std::time::Duration::from_secs(10), services().images.get(url?)).await.ok()??;
    let kind = match &bytes[..] {
        [0xFF, 0xD8, ..] => "jpg",
        [0x89, 0x50, ..] => "png",
        _ => return None,
    };
    let folder = crate::services::DATA_FOLDER.join("notifications");
    std::fs::create_dir_all(&folder).ok()?;
    let week = std::time::Duration::from_secs(7 * 24 * 60 * 60);
    for old in std::fs::read_dir(&folder).ok()?.flatten() {
        if old.metadata().and_then(|m| m.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > week)) {
            std::fs::remove_file(old.path()).ok();
        }
    }
    let mut hash = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(url?, &mut hash);
    let file = folder.join(format!("{:016x}.{kind}", std::hash::Hasher::finish(&hash)));
    std::fs::write(&file, &bytes).ok()?;
    Some(file)
}


// Dates and times the way Windows writes them

fn system_time(day: chrono::NaiveDate, at: chrono::NaiveTime) -> windows::Win32::Foundation::SYSTEMTIME {
    use chrono::{Datelike, Timelike};
    windows::Win32::Foundation::SYSTEMTIME {
        wYear: day.year() as u16,
        wMonth: day.month() as u16,
        wDayOfWeek: day.weekday().num_days_from_sunday() as u16,
        wDay: day.day() as u16,
        wHour: at.hour() as u16,
        wMinute: at.minute() as u16,
        wSecond: at.second() as u16,
        wMilliseconds: 0,
    }
}

fn written(buffer: &[u16], length: i32) -> String {
    String::from_utf16_lossy(&buffer[..(length.max(1) as usize - 1).min(buffer.len())])
}

/// A date with a pattern of Windows, such as `MMMM yyyy`.
pub fn date(day: chrono::NaiveDate, pattern: &str) -> String {
    use windows::Win32::Globalization::GetDateFormatEx;
    let (mut buffer, time) = ([0; 128], system_time(day, chrono::NaiveTime::MIN));
    // SAFETY: every pointer outlives the call.
    let length = unsafe { GetDateFormatEx(PCWSTR::null(), Default::default(), Some(&time), &HSTRING::from(pattern), Some(&mut buffer), PCWSTR::null()) };
    written(&buffer, length)
}

pub fn short_date(day: chrono::NaiveDate) -> String {
    use windows::Win32::Globalization::{DATE_SHORTDATE, GetDateFormatEx};
    let (mut buffer, time) = ([0; 128], system_time(day, chrono::NaiveTime::MIN));
    // SAFETY: as above.
    let length = unsafe { GetDateFormatEx(PCWSTR::null(), DATE_SHORTDATE, Some(&time), PCWSTR::null(), Some(&mut buffer), PCWSTR::null()) };
    written(&buffer, length)
}

/// A time of day without seconds.
pub fn time(at: chrono::DateTime<chrono::Local>) -> String {
    use windows::Win32::Globalization::{GetTimeFormatEx, TIME_NOSECONDS};
    let (mut buffer, time) = ([0; 64], system_time(at.date_naive(), at.time()));
    // SAFETY: as above.
    let length = unsafe { GetTimeFormatEx(PCWSTR::null(), TIME_NOSECONDS, Some(&time), PCWSTR::null(), Some(&mut buffer)) };
    written(&buffer, length)
}

pub fn first_day_of_week() -> chrono::Weekday {
    use windows::Win32::Globalization::{GetLocaleInfoEx, LOCALE_IFIRSTDAYOFWEEK};
    let mut buffer = [0; 4];
    // SAFETY: as above.
    unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_IFIRSTDAYOFWEEK, Some(&mut buffer)) };
    chrono::Weekday::try_from((buffer[0].wrapping_sub(u16::from(b'0')) % 7) as u8).unwrap_or(chrono::Weekday::Mon)
}
/// How much fits on the disk of a folder that may not exist yet.
pub fn free_space(folder: &Path) -> Option<i64> {
    let existing = folder.ancestors().find(|f| f.is_dir())?;
    let mut free = 0;
    // SAFETY: Windows writes one number.
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(existing), Some(&raw mut free), None, None) }.ok()?;
    i64::try_from(free).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_come_back_as_they_were() {
        let written = write_arguments(&[("do", "episode"), ("name", "A; B = C & <D>")]);
        let read = read_arguments(&written);
        assert_eq!((read["do"].as_str(), read["name"].as_str()), ("episode", "A; B = C & <D>"));
    }
}

/// How much larger than usual things are on the main screen.
pub fn scale() -> f64 {
    // SAFETY: this only asks.
    f64::from(unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() }.max(96)) / 96.0
}
