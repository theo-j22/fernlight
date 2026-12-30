//! Changes the refresh rate of a screen for as long as a video fills it. Windows undoes it if the app ends.

use std::cell::RefCell;

use fernlight_core::player::choose_refresh_rate;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::*;
use windows_core::PCWSTR;

thread_local! {
    static CHANGED: RefCell<Option<[u16; 32]>> = const { RefCell::new(None) };
}

/// Does nothing if the present rate suits the video, or the screen has no better one.
pub fn suit(window: HWND, frames_per_second: f64) {
    if CHANGED.with_borrow(Option::is_some) {
        return;
    }
    let mut screen = MONITORINFOEXW::default();
    screen.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: the structures say how large they are, and the name ends with a zero.
    unsafe {
        if !GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut screen.monitorInfo).as_bool() {
            return;
        }
        let name = PCWSTR(screen.szDevice.as_ptr());
        let read = |index| {
            let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
            EnumDisplaySettingsW(name, index, &mut mode).as_bool().then_some(mode)
        };
        let Some(mut present) = read(ENUM_CURRENT_SETTINGS) else { return };
        let same = |m: &DEVMODEW| (m.dmPelsWidth, m.dmPelsHeight, m.dmBitsPerPel) == (present.dmPelsWidth, present.dmPelsHeight, present.dmBitsPerPel);
        let rates: Vec<u32> = (0..)
            .map_while(|index| read(ENUM_DISPLAY_SETTINGS_MODE(index)))
            .filter(|m| same(m) && m.Anonymous2.dmDisplayFlags & DM_INTERLACED.0 == 0)
            .map(|m| m.dmDisplayFrequency)
            .collect();
        let Some(best) = choose_refresh_rate(frames_per_second, present.dmDisplayFrequency, &rates) else { return };
        present.dmDisplayFrequency = best;
        present.dmFields = DM_DISPLAYFREQUENCY | DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL;
        if ChangeDisplaySettingsExW(name, Some(&present), None, CDS_FULLSCREEN, None) == DISP_CHANGE_SUCCESSFUL {
            CHANGED.set(Some(screen.szDevice));
        }
    }
}

pub fn restore() {
    if let Some(name) = CHANGED.take() {
        // SAFETY: the name ends with a zero.
        unsafe { ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), None, None, CDS_TYPE(0), None) };
    }
}
