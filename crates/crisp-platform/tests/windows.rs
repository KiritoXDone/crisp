use crisp_platform::{Native, Platform};

#[test]
fn visible_window_bounds_fit_the_physical_desktop() {
    #[cfg(target_os = "linux")]
    if ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
        || std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty())
    {
        assert_eq!(
            Native.windows().unwrap_err().kind(),
            std::io::ErrorKind::Unsupported
        );
        return;
    }
    let Ok(displays) = Native.displays() else {
        // Headless runners have no desktop to enumerate.
        return;
    };
    let windows = Native.windows().unwrap();
    for window in windows {
        assert_ne!(window.id, 0);
        // EWMH clients may omit _NET_WM_PID.
        #[cfg(not(target_os = "linux"))]
        assert_ne!(window.pid, 0);
        assert!(window.is_on_screen);
        assert_eq!(window.layer, 0);
        assert!(window.bounds.size.width > 0 && window.bounds.size.height > 0);
        assert!(window.bounds.end().is_some());
        assert!(displays.iter().any(|d| d.bounds.overlaps(window.bounds)));
    }
}

#[cfg(windows)]
#[test]
fn clipboard_generations_are_queryable_without_reading_contents() {
    use crisp_platform::{clipboard_exclusion_flags, clipboard_sequence_number};
    let _sequence: u32 = clipboard_sequence_number();
    assert_eq!(
        clipboard_exclusion_flags(0).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
}
