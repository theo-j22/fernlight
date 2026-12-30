//! Knows whether the screen a window is on shows HDR.

use fernlight_core::player::HdrScreen;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::{ERROR_SUCCESS, HWND};
use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows_core::Interface;

/// None while the screen does not show HDR.
pub fn screen_of(window: HWND) -> Option<HdrScreen> {
    if window.is_invalid() {
        return None;
    }
    // SAFETY: these only ask, and every answer goes where it fits.
    unsafe {
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let adapters = (0..).map_while(|at| factory.EnumAdapters1(at).ok());
        let mut outputs = adapters.flat_map(|adapter| (0..).map_while(move |at| adapter.EnumOutputs(at).ok()));
        let screen = outputs.find_map(|output| output.cast::<IDXGIOutput6>().ok()?.GetDesc1().ok().filter(|d| d.Monitor == monitor))?;
        (screen.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020)
            .then(|| HdrScreen { peak: f64::from(screen.MaxLuminance), white: white_of(&screen.DeviceName).unwrap_or(200.0) })
    }
}

/// How bright the white of ordinary windows is on a screen, which the user sets in Windows.
unsafe fn white_of(name: &[u16; 32]) -> Option<f64> {
    unsafe {
        let (mut paths, mut modes) = (0, 0);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes) != ERROR_SUCCESS {
            return None;
        }
        let (mut path, mut mode) = (vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize], vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize]);
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut paths, path.as_mut_ptr(), &mut modes, mode.as_mut_ptr(), None) != ERROR_SUCCESS {
            return None;
        }
        path.iter().take(paths as usize).find_map(|path| {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            source.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of_val(&source) as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0 || source.viewGdiDeviceName != *name {
                return None;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            white.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size: size_of_val(&white) as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            };
            // A thousand stands for 80 nits.
            (DisplayConfigGetDeviceInfo(&mut white.header) == 0).then(|| f64::from(white.SDRWhiteLevel) * 80.0 / 1000.0)
        })
    }
}
