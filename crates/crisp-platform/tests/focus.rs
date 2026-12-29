use crisp_core::Availability;
use crisp_platform::{
    CaptureError, accessibility_availability, restore_focus, send_paste_keystroke,
};

#[cfg(target_os = "macos")]
#[test]
fn probe_and_reject_unrelated_targets_without_posting_events() {
    use crisp_platform::{Native, Platform};
    assert!(matches!(
        accessibility_availability(),
        Availability::Available | Availability::NeedsPermission
    ));
    // A passive foreground poll cannot authorize activation or paste.
    if let Some(app) = Native.frontmost().unwrap() {
        assert!(restore_focus(app.pid).is_err());
    }
    let _prior = crisp_platform::capture_focus_target().unwrap();
    // No unrelated app may be activated, even when it is a live process.
    assert!(restore_focus(std::process::id()).is_err());
    for wrong in [0, i32::MAX as u32, u32::MAX] {
        assert!(restore_focus(wrong).is_err());
        assert!(matches!(
            send_paste_keystroke(wrong),
            Err(CaptureError::Unavailable(Availability::NeedsPermission))
        ));
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn privacy_panes_are_macos_only() {
    use crisp_platform::{PermissionPane, open_permission_settings};
    for pane in [
        PermissionPane::Accessibility,
        PermissionPane::ScreenRecording,
    ] {
        assert_eq!(
            open_permission_settings(pane).unwrap_err().kind(),
            std::io::ErrorKind::Unsupported
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_requires_explicit_capture_and_exact_pid() {
    use crisp_platform::{Native, Platform, capture_focus_target};
    assert_eq!(accessibility_availability(), Availability::Available);
    let reject = |pid| {
        assert_eq!(
            restore_focus(pid).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        assert!(matches!(
            send_paste_keystroke(pid),
            Err(CaptureError::Unavailable(Availability::NeedsPermission))
        ));
    };
    if let Some(app) = Native.frontmost().unwrap() {
        reject(app.pid);
    }
    if let Ok(Some(target)) = capture_focus_target() {
        assert_ne!(target.pid, 0);
        assert!(!target.bundle_id_or_exe.is_empty());
    }
    reject(0);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_only_restores_explicit_x11_targets_and_never_pastes() {
    use crisp_platform::capture_focus_target;
    use std::io::ErrorKind;
    assert_eq!(accessibility_availability(), Availability::Unsupported);
    assert!(matches!(
        send_paste_keystroke(0),
        Err(CaptureError::Unavailable(Availability::Unsupported))
    ));
    if ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
        || std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty())
    {
        assert_eq!(
            capture_focus_target().unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(restore_focus(0).unwrap_err().kind(), ErrorKind::Unsupported);
    } else if let Ok(target) = capture_focus_target() {
        if let Some(app) = target {
            assert_ne!(app.pid, 0);
            assert!(!app.bundle_id_or_exe.is_empty());
        }
        assert_eq!(restore_focus(0).unwrap_err().kind(), ErrorKind::NotFound);
    }
}
