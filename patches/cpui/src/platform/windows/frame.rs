//! The sizing frame of a window without decorations: the system's, at its left, right and bottom,
//! outside what the window shows, so that content reaches those edges and takes presses there.
//!
//! winit gives all of such a window to its content and takes the size of the content for the
//! window's, so this puts the frame back and adds it to the sizes winit sets. The size winit sets
//! for a new scale takes it in `rescale`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{BOOL, FARPROC, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
    DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
    MonitorFromWindow,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, ABM_GETSTATE,
    ABM_GETTASKBARPOS, ABS_AUTOHIDE, APPBARDATA, DefSubclassProc, RemoveWindowSubclass,
    SHAppBarMessage, SetWindowSubclass,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, FindWindowExW, GWL_STYLE, GetWindowLongW, GetWindowRect, IsIconic, IsZoomed,
    MINMAXINFO, MONITORINFOF_PRIMARY, NCCALCSIZE_PARAMS, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WM_GETMINMAXINFO, WM_NCCALCSIZE,
    WM_NCDESTROY, WS_THICKFRAME,
};
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::window::Window;

use super::hwnd;

/// Tells this subclass of a window from others.
const SUBCLASS: usize = 0x6370_7566;

#[derive(Default)]
struct Frame {
    /// Physical pixels, recalculated on each non-client resize.
    border: i32,
    /// DWM accepted the rounding preference for this window.
    rounded: bool,
}

thread_local! {
    static FRAMES: RefCell<HashMap<usize, Frame>> = RefCell::new(HashMap::new());
}

/// What the frame adds to the size of a window's content, unless maximized: nothing for a window
/// that keeps none, or fills the screen.
fn added(hwnd: HWND) -> (i32, i32) {
    let border = FRAMES.with_borrow(|frames| frames.get(&(hwnd as usize)).map(|f| f.border));
    // SAFETY: reads the style of a live window.
    let framed = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32 & WS_THICKFRAME != 0;
    border
        .filter(|_| framed)
        .map_or((0, 0), |border| (2 * border, border))
}

/// What the frame adds to the size of a window's content at the scale the window has now, which
/// the system has not laid it out at yet: nothing for a window that keeps none.
pub(super) fn added_now(hwnd: HWND) -> (i32, i32) {
    if added(hwnd) == (0, 0) {
        return (0, 0);
    }
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: a valid out parameter for a live window.
    unsafe { GetWindowRect(hwnd, &mut r) };
    let left = r.left;
    // SAFETY: without `wparam`, `lparam` is the rectangle of the window, which the system makes
    // that of its client area; nothing of the window changes.
    unsafe { DefWindowProcW(hwnd, WM_NCCALCSIZE, 0, (&raw mut r) as LPARAM) };
    let border = r.left - left;
    (2 * border, border)
}

/// The size of the window, frame included.
fn size(hwnd: HWND) -> (i32, i32) {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: a valid out parameter for a live window.
    unsafe { GetWindowRect(hwnd, &mut r) };
    (r.right - r.left, r.bottom - r.top)
}

pub(super) fn set_pos(hwnd: HWND, r: RECT, flags: u32) {
    let (width, height) = (r.right - r.left, r.bottom - r.top);
    let flags = flags | SWP_NOZORDER | SWP_NOACTIVATE;
    // SAFETY: moves or sizes a live window of this thread.
    unsafe {
        SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            r.left,
            r.top,
            width,
            height,
            flags,
        )
    };
}

/// Grows a window that winit sized as if it had no frame, so that its content is as large as
/// winit meant.
fn grow(hwnd: HWND) {
    let ((width, height), (w, h)) = (size(hwnd), added(hwnd));
    let r = RECT {
        left: 0,
        top: 0,
        right: width + w,
        bottom: height + h,
    };
    set_pos(hwnd, r, SWP_NOMOVE);
}

/// Keeps the system's sizing frame around the content of `window`, which has no decorations,
/// leaving the content its size. Not while the window fills the screen.
pub(crate) fn keep_sizing_frame(window: &Window, integrated: bool) {
    let Some(hwnd) = hwnd(window) else { return };
    keep(hwnd);
    if integrated {
        // winit's setter discards the HRESULT. Windows 10 rejects the
        // preference, but still supports the native frame and its shadow.
        let corners = DWMWCP_ROUND;
        // SAFETY: DWM reads this 32-bit preference synchronously for a live window.
        let rounded = unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&raw const corners).cast(),
                size_of_val(&corners) as u32,
            ) >= 0
        };
        FRAMES.with_borrow_mut(|frames| {
            if let Some(frame) = frames.get_mut(&(hwnd as usize)) {
                frame.rounded = rounded;
            }
        });
        // Preserve the native shadow without moving the client origin. This
        // margin is one physical pixel regardless of the current monitor DPI.
        let margins = MARGINS {
            cxLeftWidth: 0,
            cxRightWidth: 0,
            cyTopHeight: 1,
            cyBottomHeight: 0,
        };
        // SAFETY: This window is live on its owner thread. DWM reads the
        // stack-allocated margins synchronously and does not retain them.
        unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) };
    }
}

/// System logical pixels for content next to the frame. DWM controls the
/// actual clipping and may suppress it in a VM or remote desktop session.
pub(crate) fn window_corner_radii(window: &Window) -> [f32; 4] {
    let Some(hwnd) = hwnd(window) else {
        return [0.; 4];
    };
    let rounded =
        FRAMES.with_borrow(|frames| frames.get(&(hwnd as usize)).is_some_and(|f| f.rounded));
    if rounded && !window.is_maximized() && window.fullscreen().is_none() && !snapped(hwnd) {
        [8.; 4]
    } else {
        [0.; 4]
    }
}

// Resolve on demand so older Windows 10 systems can still load the program.
fn snapped(hwnd: HWND) -> bool {
    type Query = unsafe extern "system" fn(HWND) -> BOOL;
    static ARRANGED: OnceLock<Option<Query>> = OnceLock::new();
    let query = ARRANGED.get_or_init(|| {
        // SAFETY: user32 stays loaded for the lifetime of the window system.
        // The documented signature of IsWindowArranged is BOOL WINAPI(HWND).
        unsafe {
            let user = GetModuleHandleW(windows_sys::w!("user32.dll"));
            if user.is_null() {
                return None;
            }
            let address = GetProcAddress(user, windows_sys::s!("IsWindowArranged"));
            std::mem::transmute::<FARPROC, Option<Query>>(address)
        }
    });
    // SAFETY: the query is the resolved system function and hwnd is live.
    query.is_some_and(|check| unsafe { check(hwnd) } != 0)
}

/// winit recalculates the frame as it switches decorations. Install or remove our handler
/// first, without growing the window on every switch.
pub(crate) fn set_sizing_frame(window: &Window, keep: bool) {
    if let Some(hwnd) = hwnd(window) {
        if keep {
            install(hwnd);
        } else {
            remove(hwnd);
        }
    }
}

fn remove(hwnd: HWND) {
    FRAMES.with(|f| f.borrow_mut().remove(&(hwnd as usize)));
    // SAFETY: removes this subclass from a live window on its thread.
    unsafe { RemoveWindowSubclass(hwnd, Some(subclass), SUBCLASS) };
}

fn install(hwnd: HWND) -> bool {
    // SAFETY: `hwnd` is a live window of this thread; the subclass keeps no data of its own.
    if unsafe { SetWindowSubclass(hwnd, Some(subclass), SUBCLASS, 0) } == 0 {
        return false;
    }
    FRAMES.with_borrow_mut(|frames| frames.insert(hwnd as usize, Frame::default()));
    true
}

pub(super) fn keep(hwnd: HWND) {
    if !install(hwnd) {
        return;
    }
    // The system measures the frame as it lays it out.
    let r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    set_pos(hwnd, r, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE);
    grow(hwnd);
}

/// [`Window::request_inner_size`], with the frame winit leaves out.
pub(crate) fn request_inner_size(window: &Window, size: LogicalSize<f32>) -> bool {
    let (w, h) = hwnd(window).map_or((0, 0), added);
    let size: PhysicalSize<u32> = size.to_physical(window.scale_factor());
    let size = PhysicalSize::new(size.width + w as u32, size.height + h as u32);
    window.request_inner_size(size).is_some()
}

/// Leaves a taskbar that hides itself an edge of `area`, the content of a maximized window. The
/// system takes a window whose content covers the whole screen for full screen and does not bring
/// the taskbar up over it.
pub(super) fn spare_hidden_taskbar(area: &mut RECT) {
    /// Physical pixels.
    const GAP: i32 = 2;
    // SAFETY: all zeros is a valid `MONITORINFO` and `APPBARDATA`. Both are sized for their calls,
    // which take valid pointers and keep none.
    unsafe {
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        let monitor = MonitorFromRect(area, MONITOR_DEFAULTTONEAREST);
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let screen = info.rcMonitor;
        let sides = [ABE_LEFT, ABE_TOP, ABE_RIGHT, ABE_BOTTOM];
        let mut hidden = sides.map(|edge| {
            let mut bar: APPBARDATA = std::mem::zeroed();
            bar.cbSize = size_of::<APPBARDATA>() as u32;
            bar.uEdge = edge;
            bar.rc = screen;
            SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut bar) != 0
        });
        if info.dwFlags & MONITORINFOF_PRIMARY == 0
            && !hidden.contains(&true)
            && let Some(edge) = secondary_taskbar(monitor, screen)
        {
            hidden = sides.map(|side| side == edge);
        }
        let [left, top, right, bottom] = hidden;
        if left && area.left <= screen.left {
            area.left = screen.left + GAP;
        }
        if top && area.top <= screen.top {
            area.top = screen.top + GAP;
        }
        if right && area.right >= screen.right {
            area.right = screen.right - GAP;
        }
        if bottom && area.bottom >= screen.bottom {
            area.bottom = screen.bottom - GAP;
        }
    }
}

// Explorer can omit a secondary tray from the appbar list. Only reserve
// space when auto-hide is enabled and the destination display has a tray.
fn secondary_taskbar(monitor: HMONITOR, screen: RECT) -> Option<u32> {
    // SAFETY: the sized structures live through each call. FindWindowExW
    // borrows a static class name and returns handles owned by the shell.
    unsafe {
        let mut bar: APPBARDATA = std::mem::zeroed();
        bar.cbSize = size_of::<APPBARDATA>() as u32;
        if SHAppBarMessage(ABM_GETSTATE, &mut bar) as u32 & ABS_AUTOHIDE == 0 {
            return None;
        }
        let mut tray = std::ptr::null_mut();
        loop {
            tray = FindWindowExW(
                std::ptr::null_mut(),
                tray,
                windows_sys::w!("Shell_SecondaryTrayWnd"),
                std::ptr::null(),
            );
            if tray.is_null() {
                return None;
            }
            if MonitorFromWindow(tray, MONITOR_DEFAULTTONEAREST) == monitor {
                let mut bounds = screen;
                if GetWindowRect(tray, &mut bounds) != 0
                    && let Some(edge) = tray_edge(bounds, screen)
                {
                    return Some(edge);
                }
                return (SHAppBarMessage(ABM_GETTASKBARPOS, &mut bar) != 0).then_some(bar.uEdge);
            }
        }
    }
}

// The tray can be mostly offscreen while hidden. Compare centers along
// its short axis so a reveal strip at a negative coordinate works too.
fn tray_edge(tray: RECT, screen: RECT) -> Option<u32> {
    let width = tray.left.abs_diff(tray.right);
    let height = tray.top.abs_diff(tray.bottom);
    if width == 0 && height == 0 {
        return None;
    }
    let (lo, hi, center, start, end) = if width > height {
        (
            screen.top,
            screen.bottom,
            tray.top.midpoint(tray.bottom),
            ABE_TOP,
            ABE_BOTTOM,
        )
    } else {
        (
            screen.left,
            screen.right,
            tray.left.midpoint(tray.right),
            ABE_LEFT,
            ABE_RIGHT,
        )
    };
    Some(if center <= lo.midpoint(hi) {
        start
    } else {
        end
    })
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    // SAFETY: passes a message on down the subclass chain of `hwnd`, to winit's window procedure.
    let next = || unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    // SAFETY: reads the style of the window the message is for.
    let style = unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32;
    match message {
        WM_NCCALCSIZE if wparam != 0 && style & WS_THICKFRAME != 0 => {
            // SAFETY: with `wparam` set, `lparam` is the parameters of this call.
            let params = unsafe { &mut *(lparam as *mut NCCALCSIZE_PARAMS) };
            let outer = params.rgrc[0];
            // SAFETY: the system takes its frame and title bar off the rectangle in `params`,
            // and winit, which would take neither off, is passed over.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
            let border = params.rgrc[0].left - outer.left;
            // SAFETY: queries of a live window.
            let (zoomed, minimized) = unsafe { (IsZoomed(hwnd) != 0, IsIconic(hwnd) != 0) };
            // No title bar. A maximized window reaches past the screen's edges by the frame.
            params.rgrc[0].top = outer.top + if zoomed { border } else { 0 };
            if zoomed && !minimized {
                spare_hidden_taskbar(&mut params.rgrc[0]);
            }
            if !minimized {
                FRAMES.with_borrow_mut(|frames| {
                    if let Some(frame) = frames.get_mut(&(hwnd as usize)) {
                        frame.border = border;
                    }
                });
            }
            0
        }
        WM_GETMINMAXINFO => {
            let result = next();
            let (w, h) = added(hwnd);
            // SAFETY: `lparam` is the limits this message asks for.
            let limits = unsafe { &mut *(lparam as *mut MINMAXINFO) };
            for limit in [&mut limits.ptMinTrackSize, &mut limits.ptMaxTrackSize] {
                limit.x = limit.x.saturating_add(w);
                limit.y = limit.y.saturating_add(h);
            }
            result
        }
        WM_NCDESTROY => {
            remove(hwnd);
            next()
        }
        _ => next(),
    }
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetClientRect, WS_CAPTION,
    };
    use windows_sys::w;

    use super::*;

    #[test]
    fn finds_a_hidden_secondary_tray_on_a_display_above_and_left() {
        let rect = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let display = rect(-1600, -900, 0, 0);
        for (tray, edge) in [
            (rect(-1638, -900, -1598, 0), ABE_LEFT),
            (rect(-1600, -938, 0, -898), ABE_TOP),
            (rect(-2, -900, 38, 0), ABE_RIGHT),
            (rect(-1600, -2, 0, 38), ABE_BOTTOM),
        ] {
            assert_eq!(tray_edge(tray, display), Some(edge));
        }
        assert_eq!(tray_edge(rect(0, 0, 0, 0), display), None);
    }

    #[test]
    fn switching_the_frame_restores_the_caption_without_growing_the_window() {
        // SAFETY: a hidden top-level window of a system class, destroyed below.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                std::ptr::null(),
                WS_CAPTION | WS_THICKFRAME,
                0,
                0,
                640,
                480,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null());
        let outer = size(hwnd);
        let height = || {
            let mut r = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            set_pos(hwnd, r, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE);
            // SAFETY: a valid out parameter for a live window.
            unsafe { GetClientRect(hwnd, &mut r) };
            r.bottom
        };
        let decorated = height();
        for _ in 0..2 {
            assert!(install(hwnd));
            FRAMES.with_borrow_mut(|frames| {
                let frame = frames.get_mut(&(hwnd as usize)).unwrap();
                assert!(!frame.rounded);
                frame.rounded = true;
            });
            assert!(height() > decorated);
            assert_ne!(added(hwnd), (0, 0));
            assert!(FRAMES.with_borrow(|frames| frames[&(hwnd as usize)].rounded));
            remove(hwnd);
            assert_eq!(height(), decorated);
            assert_eq!(added(hwnd), (0, 0));
            assert_eq!(size(hwnd), outer);
        }
        // SAFETY: this thread created the window and no longer uses it.
        unsafe { DestroyWindow(hwnd) };
    }
}
