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
fn unsupported_focus_services_are_explicit() {
    assert_eq!(accessibility_availability(), Availability::Unsupported);
    assert_eq!(
        restore_focus(0).unwrap_err().kind(),
        std::io::ErrorKind::Unsupported
    );
    assert!(matches!(
        send_paste_keystroke(0),
        Err(CaptureError::Unavailable(Availability::Unsupported))
    ));
}
