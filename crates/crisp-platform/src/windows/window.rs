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

fn executable(pid: u32) -> String {
    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    // SAFETY: Take ownership only on success. The handle and writable buffer
    // remain live for QueryFullProcessImageNameW, which reports a UTF-16 count.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return String::new();
        }
        let _owner = OwnedHandle::from_raw_handle(process);
        if QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length) == 0 {
            return String::new();
        }
    }
    let mut parts = path[..length as usize].rsplit(|&unit| unit == b'\\' as u16);
    String::from_utf16_lossy(parts.next().unwrap_or_default())
}

fn app(hwnd: HWND) -> Option<FrontmostApp> {
    let mut pid = 0;
    let mut title = [0u16; 1024];
    // SAFETY: Both queries validate HWND. The buffers match the requested sizes.
    let length = unsafe {
        if GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid == 0 {
            return None;
        }
        // GetWindowText sends a synchronous WM_GETTEXT within this process.
        // Avoid waiting on an agent thread that could be joining our watcher.
        if pid == std::process::id() {
            0
        } else {
            GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32)
        }
    };
    Some(FrontmostApp {
        pid,
        bundle_id_or_exe: executable(pid),
        title: String::from_utf16_lossy(&title[..length as usize]),
    })
}

pub(super) fn frontmost() -> Option<FrontmostApp> {
    // SAFETY: Neither foreground query takes arguments or transfers ownership.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_null() {
        return None;
    }
    let current = app(hwnd)?;
    let mut pid = 0;
    // SAFETY: Revalidate both the HWND and owning PID after querying the
    // process. The foreground may have changed or recycled its window.
    let still_current = unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid) != 0
            && pid == current.pid
            && GetForegroundWindow() == hwnd
    };
    still_current.then_some(current)
}

unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> i32 {
    let mut rect = RECT::default();
    let mut cloaked = 0u32;
    // SAFETY: EnumWindows supplies a top-level HWND. Each DWM attribute is
    // paired with its specified output type and byte count.
    unsafe {
        if IsWindowVisible(hwnd) == 0
            || IsIconic(hwnd) != 0
            || hwnd == GetShellWindow()
            || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0
        {
            return 1;
        }
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        ) >= 0
            && cloaked != 0
        {
            return 1;
        }
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        ) < 0
            && GetWindowRect(hwnd, &mut rect) == 0
        {
            return 1;
        }
    }
    if rect.left >= rect.right || rect.top >= rect.bottom {
        return 1;
    }
    // SAFETY: The normalized RECT is in physical desktop coordinates.
    if unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) }.is_null() {
        return 1;
    }
    if let Some(app) = app(hwnd) {
        // SAFETY: Synchronous EnumWindows passes the exclusive vector below.
        let windows = unsafe { &mut *(data as *mut Vec<WindowInfo>) };
        windows.push(WindowInfo {
            id: hwnd as u64,
            pid: app.pid,
            owner_name: app.bundle_id_or_exe,
            title: app.title,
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
