//! Opt-in macOS smoke test. Shows the menu bar item briefly. No screen capture,
//! clipboard access, synthetic input, or foreground application activation.
#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    use crisp_platform::{
        HotkeyAction, HotkeyKey, Modifiers, Native, Platform, TrayController, TrayMenuState,
        TraySpec, host_status, register_hotkeys, watch_foreground,
    };
    use std::{sync::Arc, thread, time::Duration};

    let marker = Arc::new(());
    let owned = marker.clone();
    let controller = TrayController::new(TraySpec::default(), move |event| {
        let _ = &owned;
        println!(
            "action={:?} paused={}",
            event.action, event.state.history_paused
        );
    })?;
    let _watcher = watch_foreground(|_| {})?;
    let modifiers = Modifiers {
        cmd_or_ctrl: true,
        shift: true,
        alt: true,
        ..Default::default()
    };
    let spec = HotkeyAction::CaptureRegion.spec(modifiers, HotkeyKey::Function(19));
    let _keys = register_hotkeys(&[spec], |event| println!("hotkey={}", event.id))?;
    let handle = controller.handle();
    dispatch2::DispatchQueue::main().exec_async(|| {
        let host = host_status().unwrap();
        let focused = Native
            .frontmost()
            .unwrap()
            .is_some_and(|app| app.pid == std::process::id());
        println!(
            "accessory={} panel={} focused={focused}",
            host.accessory, host.panel
        );
        assert!(host.accessory && !host.panel && !focused);
    });
    thread::spawn(move || {
        handle.update(TrayMenuState {
            history_count: 42,
            capture_disabled: false,
            history_paused: false,
        });
        thread::sleep(Duration::from_secs(6));
        handle.stop();
    });
    controller.run()?;
    assert_eq!(Arc::strong_count(&marker), 1);
    println!("tray closed");
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("The tray probe requires macOS.");
}
