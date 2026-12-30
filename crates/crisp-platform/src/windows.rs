#[cfg(feature = "system-audio")]
pub(super) mod audio;
mod capture;
mod clipboard;
pub(super) mod elements;
pub(super) mod preview;
pub use clipboard::{clipboard_exclusion_flags, clipboard_sequence_number};
pub(crate) mod events;
pub(crate) mod tray;
mod window;
use super::*;
pub(super) use capture::source;
use crisp_core::{PointI32, SizeU32};
use std::{
    os::windows::io::{AsRawHandle, OwnedHandle},
    sync::Mutex,
};
use windows_sys::Win32::{
    Foundation::{CompareObjectHandles, HWND, LPARAM, RECT},
    Graphics::Gdi::*,
    UI::{
        HiDpi::*,
        Input::KeyboardAndMouse::*,
        WindowsAndMessaging::{
            GetForegroundWindow, IsIconic, IsWindow, MONITORINFOF_PRIMARY, SW_RESTORE,
            SetForegroundWindow, ShowWindow,
        },
    },
};

struct CapturedFocus {
    hwnd: usize, // Opaque window identifier, never dereferenced.
    pid: u32,
    exe: Vec<u16>,
    // Distinguish a later launch of the same executable even if IDs are reused.
    process: OwnedHandle,
}

static TARGET: Mutex<Option<CapturedFocus>> = Mutex::new(None);

pub(super) fn capture_focus_target() -> io::Result<Option<FrontmostApp>> {
    let mut saved = TARGET.lock().map_err(|_| io::ErrorKind::NotFound)?;
    *saved = None;
    // SAFETY: This query takes no arguments and transfers no ownership.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return Ok(None);
    }
    let pid = window::owner(hwnd).ok_or(io::ErrorKind::NotFound)?;
    let mut buffer = [0; 1024];
    let (process, path) = window::process_image(pid, &mut buffer).ok_or(io::ErrorKind::NotFound)?;
    let app = FrontmostApp {
        pid,
        bundle_id_or_exe: window::executable_name(path),
        title: window::title(hwnd, pid),
    };
    // SAFETY: Recheck the current foreground after resolving the executable and title.
    if window::owner(hwnd) != Some(pid) || unsafe { GetForegroundWindow() } != hwnd {
        return Ok(None);
    }
    *saved = Some(CapturedFocus {
        hwnd: hwnd as usize,
        pid,
        exe: path.to_vec(),
        process,
    });
    Ok(Some(app))
}

impl CapturedFocus {
    fn verify(&self, pid: u32) -> io::Result<HWND> {
        let hwnd = self.hwnd as HWND;
        // SAFETY: IsWindow accepts a potentially stale window identifier.
        if pid != self.pid || unsafe { IsWindow(hwnd) } == 0 {
            return Err(io::ErrorKind::NotFound.into());
        }
        let mut buffer = [0; 1024];
        let (current, path) =
            window::process_image(pid, &mut buffer).ok_or(io::ErrorKind::NotFound)?;
        // SAFETY: Both process handles are owned and live throughout the comparison.
        let same_launch =
            unsafe { CompareObjectHandles(self.process.as_raw_handle(), current.as_raw_handle()) };
        if same_launch == 0 || path != self.exe || window::owner(hwnd) != Some(pid) {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(hwnd)
    }
}

pub(super) fn restore_focus(pid: u32) -> io::Result<()> {
    let saved = TARGET.lock().map_err(|_| io::ErrorKind::NotFound)?;
    let target = saved.as_ref().ok_or(io::ErrorKind::NotFound)?;
    let hwnd = target.verify(pid)?;
    // SAFETY: Only the explicitly captured window is eligible for activation.
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
            target.verify(pid)?;
        }
        if SetForegroundWindow(hwnd) == 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

pub(super) fn send_paste_keystroke(pid: u32) -> Result<(), CaptureError> {
    let key = |code, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: code,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let events = [
        key(VK_CONTROL, 0),
        key(VK_V, 0),
        key(VK_V, KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    let denied = CaptureError::Unavailable(Availability::NeedsPermission);
    let Ok(saved) = TARGET.lock() else {
        return Err(denied);
    };
    let Some(hwnd) = saved.as_ref().and_then(|target| target.verify(pid).ok()) else {
        return Err(denied);
    };
    // SAFETY: Check foreground last, then submit the initialized keyboard
    // records in one batch. Never retry even if only part of the batch ran.
    unsafe {
        if GetForegroundWindow() != hwnd
            || SendInput(
                events.len() as u32,
                events.as_ptr(),
                size_of::<INPUT>() as i32,
            ) != 4
        {
            return Err(denied);
        }
    }
    Ok(())
}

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

#[test]
fn focus_verification_rejects_changed_or_destroyed_targets() {
    use std::ptr::{null, null_mut};
    use windows_sys::{
        Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE},
        w,
    };
    // SAFETY: Use the built-in class with a message-only parent, no optional
    // pointers and no visible surface. This test never activates a window.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            null_mut(),
            null(),
        )
    };
    assert!(!hwnd.is_null());
    let pid = std::process::id();
    let mut buffer = [0; 1024];
    let (process, path) = window::process_image(pid, &mut buffer).unwrap();
    let mut target = CapturedFocus {
        hwnd: hwnd as usize,
        pid,
        exe: path.to_vec(),
        process,
    };
    assert_eq!(target.verify(pid).unwrap(), hwnd);
    assert_eq!(
        target.verify(0).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    target.exe[0] ^= 1;
    assert_eq!(
        target.verify(pid).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    target.exe[0] ^= 1;
    // SAFETY: This thread owns the live message-only window.
    assert_ne!(unsafe { DestroyWindow(hwnd) }, 0);
    assert_eq!(
        target.verify(pid).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}
