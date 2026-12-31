//! On a disposable 100% DPI Windows desktop run
//! cargo test -p crisp-platform --test windows_snap -- --ignored --nocapture
#![cfg(windows)]

use crisp_core::{PointI32, RectI32, SizeU32};
use crisp_platform::{Native, Platform, ui_elements_at_point, ui_elements_in_window};
use std::{
    process::{Child, Command},
    ptr::null_mut,
    thread::sleep,
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, POINT},
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

fn rect(x: i32, y: i32, width: u32, height: u32) -> RectI32 {
    RectI32 {
        origin: PointI32 { x, y },
        size: SizeU32 { width, height },
    }
}

fn surface(parent: HWND, bounds: RectI32, overlay: bool, button: bool) -> HWND {
    let style = if parent.is_null() { WS_POPUP } else { WS_CHILD };
    let ex = if overlay {
        WS_EX_NOACTIVATE | WS_EX_TOPMOST
    } else {
        0
    };
    // SAFETY: Built-in window classes, static strings and a live parent or null.
    let hwnd = unsafe {
        CreateWindowExW(
            ex,
            if button { w!("BUTTON") } else { w!("STATIC") },
            w!("Snap fixture"),
            style | WS_VISIBLE,
            bounds.origin.x,
            bounds.origin.y,
            bounds.size.width as i32,
            bounds.size.height as i32,
            parent,
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    assert!(!hwnd.is_null(), "{}", std::io::Error::last_os_error());
    hwnd
}

struct Fixture(Child);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
#[ignore = "creates overlapping windows on an isolated desktop"]
fn covered_button() {
    let frame = rect(100, 100, 550, 400);
    if std::env::var_os("CRISP_TEST_SNAP_CHILD").is_some() {
        let root = surface(null_mut(), frame, false, false);
        let panel = surface(root, rect(50, 60, 400, 260), false, false);
        surface(panel, rect(30, 40, 150, 60), false, true);
        surface(panel, rect(30, 120, 150, 60), false, true);
        // SAFETY: Publish readiness only after both children exist on this thread.
        assert_ne!(unsafe { SetWindowTextW(root, w!("Snap fixture ready")) }, 0);
        // Bound the lifetime even if the parent test runner is terminated.
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            let mut msg = MSG::default();
            // SAFETY: Drain only the calling thread's queue into a live MSG.
            unsafe {
                while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            sleep(Duration::from_millis(5));
        }
        return;
    }
    let fixture = Fixture(
        Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "covered_button"])
            .env("CRISP_TEST_SNAP_CHILD", "1")
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    let target = loop {
        if let Some(window) = Native
            .windows()
            .unwrap()
            .into_iter()
            .find(|w| w.pid == fixture.0.id() && w.title == "Snap fixture ready")
        {
            assert_eq!(window.bounds, frame);
            break (window.id, window.bounds);
        }
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "fixture not visible"
        );
        sleep(Duration::from_millis(30));
    };
    // A plain STATIC can return HTTRANSPARENT. A top-level BUTTON
    // intercepts the physical hit without making this process foreground.
    let overlay = surface(null_mut(), frame, true, true);
    let p = PointI32 { x: 225, y: 230 };
    // SAFETY: Hit testing a physical desktop point transfers no ownership.
    assert_eq!(
        unsafe { WindowFromPoint(POINT { x: p.x, y: p.y }) },
        overlay
    );
    let budget = Duration::from_secs(1);
    assert!(ui_elements_at_point(p, budget).is_empty());
    assert!(ui_elements_in_window(p, budget, None).is_empty());
    let mut moved = frame;
    moved.origin.x += 1;
    assert!(ui_elements_in_window(p, budget, Some((target.0, moved))).is_empty());
    let path = ui_elements_in_window(p, budget, Some(target));
    println!("covered HWND {target:?}, hit path {path:?}");
    assert_eq!(path.first(), Some(&rect(180, 200, 150, 60)));
    assert!(path.contains(&rect(150, 160, 400, 260)));
    assert!(path.iter().all(|r| r.contains(p)));
    // SAFETY: The calling thread created the overlay and still owns it.
    unsafe { DestroyWindow(overlay) };
}
