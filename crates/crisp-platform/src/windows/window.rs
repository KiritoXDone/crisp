use super::*;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use windows_sys::Win32::{
    Foundation::HWND,
    Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
    System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    },
    UI::WindowsAndMessaging::*,
};

pub(super) fn process_image(pid: u32, path: &mut [u16; 1024]) -> Option<(OwnedHandle, &[u16])> {
    let mut length = path.len() as u32;
    // SAFETY: Take ownership only on success. The handle and writable buffer
    // remain live for QueryFullProcessImageNameW, which reports a UTF-16 count.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let owner = OwnedHandle::from_raw_handle(process);
        if QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length) == 0
            || length == 0
        {
            return None;
        }
        Some((owner, &path[..length as usize]))
    }
}

pub(super) fn executable_name(path: &[u16]) -> String {
    let mut parts = path.rsplit(|&unit| unit == b'\\' as u16);
    String::from_utf16_lossy(parts.next().unwrap_or_default())
}

pub(super) fn owner(hwnd: HWND) -> Option<u32> {
    let mut pid = 0;
    // SAFETY: Windows validates the HWND and writes to a live PID slot.
    let thread = unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    (thread != 0 && pid != 0).then_some(pid)
}

pub(super) fn title(hwnd: HWND, pid: u32) -> String {
    // Avoid a synchronous WM_GETTEXT to an agent thread joining our watcher.
    if pid == std::process::id() {
        return String::new();
    }
    let mut title = [0u16; 1024];
    // SAFETY: Windows validates the HWND and writes at most title.len() units.
    let length = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32) };
    String::from_utf16_lossy(&title[..length as usize])
}

fn app(hwnd: HWND) -> Option<FrontmostApp> {
    let pid = owner(hwnd)?;
    Some(FrontmostApp {
        pid,
        bundle_id_or_exe: process_image(pid, &mut [0; 1024])
            .map(|(_, path)| executable_name(path))
            .unwrap_or_default(),
        title: title(hwnd, pid),
    })
}

pub(super) fn frontmost() -> Option<FrontmostApp> {
    // SAFETY: Neither foreground query takes arguments or transfers ownership.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }
    let current = app(hwnd)?;
    // SAFETY: GetForegroundWindow has no preconditions. Recheck after the process query.
    let still_current =
        owner(hwnd) == Some(current.pid) && unsafe { GetForegroundWindow() } == hwnd;
    still_current.then_some(current)
}

pub(super) fn frame(hwnd: HWND) -> Option<RectI32> {
    let mut rect = RECT::default();
    let mut cloaked = 0u32;
    // SAFETY: Win32 validates the HWND. Each DWM attribute is
    // paired with its specified output type and byte count.
    unsafe {
        if IsWindowVisible(hwnd) == 0
            || IsIconic(hwnd) != 0
            || hwnd == GetShellWindow()
            || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0
        {
            return None;
        }
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        ) >= 0
            && cloaked != 0
        {
            return None;
        }
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        ) < 0
            && GetWindowRect(hwnd, &mut rect) == 0
        {
            return None;
        }
    }
    if rect.left >= rect.right || rect.top >= rect.bottom {
        return None;
    }
    // SAFETY: The normalized RECT is in physical desktop coordinates.
    if unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) }.is_null() {
        return None;
    }
    Some(RectI32 {
        origin: PointI32 {
            x: rect.left,
            y: rect.top,
        },
        size: SizeU32 {
            width: rect.right.abs_diff(rect.left),
            height: rect.bottom.abs_diff(rect.top),
        },
    })
}

unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> i32 {
    let Some(bounds) = frame(hwnd) else {
        return 1;
    };
    if let Some(app) = app(hwnd) {
        // SAFETY: Synchronous EnumWindows passes the exclusive vector below.
        let windows = unsafe { &mut *(data as *mut Vec<WindowInfo>) };
        windows.push(WindowInfo {
            id: hwnd as u64,
            pid: app.pid,
            owner_name: app.bundle_id_or_exe,
            title: app.title,
            bounds,
            layer: 0,
            is_on_screen: true,
        });
    }
    1
}

pub(super) fn enumerate() -> io::Result<Vec<WindowInfo>> {
    let mut windows = Vec::new();
    // SAFETY: The callback and its vector live until EnumWindows returns.
    if unsafe { EnumWindows(Some(collect), (&raw mut windows) as LPARAM) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(windows)
}
