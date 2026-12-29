mod capture;
mod clipboard;
pub use clipboard::{clipboard_exclusion_flags, clipboard_sequence_number};
pub(crate) mod events;
pub(crate) mod tray;
mod window;
use super::*;
pub(super) use capture::source;
use crisp_core::{PointI32, SizeU32};
use windows_sys::Win32::{
    Foundation::{LPARAM, RECT},
    Graphics::Gdi::*,
    UI::{HiDpi::*, WindowsAndMessaging::MONITORINFOF_PRIMARY},
};

unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let (mut x, mut y) = (0, 0);
    let mut mode = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: EnumDisplayMonitors supplies a live monitor and the exclusive
    // vector passed below. Win32 fills the sized records during the calls.
    unsafe {
        if GetMonitorInfoW(monitor, &mut info.monitorInfo) == 0
            || GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) < 0
        {
            return 0;
        }
        let Some(scale) = Rational::new(x, 96) else {
            return 0;
        };
        let rect = info.monitorInfo.rcMonitor;
        let refresh_hz =
            (EnumDisplaySettingsW(info.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) != 0
                && mode.dmDisplayFrequency > 1)
                .then_some(f64::from(mode.dmDisplayFrequency));
        (&mut *(data as *mut Vec<DisplayInfo>)).push(DisplayInfo {
            id: monitor as u64,
            bounds: RectI32 {
                origin: PointI32 {
                    x: rect.left,
                    y: rect.top,
                },
                size: SizeU32 {
                    width: rect.right.abs_diff(rect.left),
                    height: rect.bottom.abs_diff(rect.top),
                },
            },
            scale,
            refresh_hz,
            color_space: ColorSpaceRef::Srgb,
            is_primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
        });
    }
    1
}

impl Platform for Native {
    fn capabilities(&self) -> PlatformCapabilities {
        let mut caps = PlatformCapabilities {
            clipboard_monitor: Availability::Available,
            global_hotkeys: Availability::Available,
            smart_terminal_paste: Availability::Available,
            ..Default::default()
        };
        if self.displays().is_ok_and(|d| !d.is_empty()) {
            caps.fullscreen_overlay = Availability::Available;
            caps.screen_capture = Availability::Available;
        }
        caps
    }
    fn displays(&self) -> io::Result<Vec<DisplayInfo>> {
        with_physical_pixels(|| {
            let mut displays = Vec::new();
            // SAFETY: The callback borrows displays only during this synchronous enumeration.
            let ok = unsafe {
                EnumDisplayMonitors(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    Some(collect),
                    std::ptr::from_mut(&mut displays) as LPARAM,
                )
            };
            if ok == 0 {
                return Err(io::Error::other("monitor enumeration failed"));
            }
            Ok(displays)
        })
    }
    fn capture(
        &self,
        display: &DisplayInfo,
        generation: Generation,
    ) -> Result<Snapshot, CaptureError> {
        frame::snapshot(display, generation)
    }
    fn windows(&self) -> io::Result<Vec<WindowInfo>> {
        with_physical_pixels(window::enumerate)
    }
    fn frontmost(&self) -> io::Result<Option<FrontmostApp>> {
        Ok(window::frontmost())
    }
}

// Both GetWindowRect and GDI virtualize coordinates for DPI-unaware callers.
pub(super) fn with_physical_pixels<T>(query: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    // SAFETY: Change only this thread's context and restore its previous value
    // after the synchronous query, including when the query returns an error.
    unsafe {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if previous.is_null() {
            return Err(io::Error::last_os_error());
        }
        let result = query();
        SetThreadDpiAwarenessContext(previous);
        result
    }
}
