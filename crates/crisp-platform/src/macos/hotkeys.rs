//! Carbon registrations and their destructors must stay on the AppKit thread.
use crate::{HotkeyHandle, HotkeyKey, HotkeySpec};
use dispatch2::DispatchQueue;
use std::{cell::RefCell, io, sync::mpsc, time::Duration};

thread_local! {
    static KEYS: RefCell<Option<HotkeyHandle>> = const { RefCell::new(None) };
}

/// Called by the coordinator while the tray or standalone event loop runs.
pub fn on_hotkey_thread<T: Send + 'static>(
    change: impl FnOnce(&mut Option<HotkeyHandle>) -> T + Send + 'static,
) -> io::Result<T> {
    let (send, receive) = mpsc::sync_channel(1);
    DispatchQueue::main().exec_async(move || {
        KEYS.with_borrow_mut(|keys| {
            let _ = send.send(change(keys));
        })
    });
    receive
        .recv_timeout(Duration::from_secs(2))
        .map_err(|_| io::ErrorKind::TimedOut.into())
}

unsafe extern "C" {
    fn crisp_tray_key(generation: u64, tag: i32, key: u16, flags: u32);
    fn crisp_hotkey_prepare() -> bool;
    fn crisp_tray_run();
    fn crisp_hotkey_stop();
}

/// Supply an event pump for --hotkeys without adding a menu bar item.
pub fn run_hotkey_loop(serve: impl FnOnce() -> io::Result<()> + Send + 'static) -> io::Result<()> {
    // SAFETY: The adapter checks main-thread affinity and application state.
    if !unsafe { crisp_hotkey_prepare() } {
        return Err(io::Error::other("hotkey event loop unavailable"));
    }
    let coordinator = std::thread::Builder::new()
        .name("coordinator".into())
        .spawn(move || {
            let result = serve();
            // SAFETY: Stop is enqueued on the main queue, even if run has not begun yet.
            unsafe { crisp_hotkey_stop() };
            result
        })?;
    // SAFETY: The successful prepare reserved this main-thread event loop.
    unsafe { crisp_tray_run() };
    KEYS.with_borrow_mut(|keys| *keys = None);
    coordinator
        .join()
        .map_err(|_| io::Error::other("coordinator stopped"))?
}

pub(crate) fn clear() {
    KEYS.with_borrow_mut(|keys| *keys = None);
}

pub(crate) fn update_menu(generation: u64, specs: &[HotkeySpec]) {
    use HotkeyKey::*;
    for (id, tag) in [
        (1, 1),
        (2, 2),
        (3, 6),
        (4, 12),
        (5, 13),
        (6, 4),
        (7, 3),
        (8, 7),
        (9, 8),
        (10, 5),
        (11, 10),
    ] {
        let (key, flags) = specs.iter().find(|s| s.id == id).map_or((0, 0), |spec| {
            let key = match spec.key {
                Letter(c) => c.to_ascii_lowercase() as u16,
                Digit(n) => u16::from(b'0') + u16::from(n),
                Function(n) => 0xf703 + u16::from(n), // NSF1FunctionKey starts at 0xf704
                Space => 32,
                Tab => 9,
                Enter => 13,
                Escape => 27,
            };
            let m = spec.modifiers;
            let flags = u32::from(m.cmd_or_ctrl || m.super_key)
                | (u32::from(m.alt) << 1)
                | (u32::from(m.shift) << 2)
                | (u32::from(m.mac_control) << 3);
            (key, flags)
        });
        // SAFETY: Only copied scalars cross the queue. AppKit checks the tray generation.
        unsafe { crisp_tray_key(generation, tag, key, flags) };
    }
}
