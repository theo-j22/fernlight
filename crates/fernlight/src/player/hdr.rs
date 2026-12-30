//! Knows whether the screen a window is on shows HDR.

use fernlight_core::player::HdrScreen;
use fernlight_core::storage::log;
use windows::Win32::Foundation::HWND;
use windows_core::Result;

use crate::winui::{DisplayAdvancedColorKind, DisplayInformation, WindowId};

/// None while the screen does not show HDR.
pub fn screen_of(window: HWND) -> Option<HdrScreen> {
    if window.is_invalid() {
        return None;
    }
    let read = || -> Result<Option<HdrScreen>> {
        let info = DisplayInformation::CreateForWindowId(WindowId { value: window.0 as u64 })?.GetAdvancedColorInfo()?;
        if info.CurrentAdvancedColorKind()? != DisplayAdvancedColorKind::HighDynamicRange {
            return Ok(None);
        }
        Ok(Some(HdrScreen { peak: info.MaxLuminanceInNits()?, white: info.SdrWhiteLevelInNits()? }))
    };
    read().unwrap_or_else(|error| {
        log(error);
        None
    })
}
