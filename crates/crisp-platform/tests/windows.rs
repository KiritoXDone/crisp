use crisp_platform::{Native, Platform};

#[cfg(any(target_os = "macos", windows))]
#[test]
fn visible_window_bounds_fit_the_physical_desktop() {
    let Ok(displays) = Native.displays() else {
        // Headless runners have no desktop to enumerate.
        return;
    };
    let windows = Native.windows().unwrap();
    for window in windows {
        assert_ne!(window.id, 0);
        assert_ne!(window.pid, 0);
        assert!(window.is_on_screen);
        assert_eq!(window.layer, 0);
        assert!(window.bounds.size.width > 0 && window.bounds.size.height > 0);
        assert!(window.bounds.end().is_some());
        assert!(displays.iter().any(|d| d.bounds.overlaps(window.bounds)));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn unsupported_enumeration_is_explicit() {
    assert_eq!(
        Native.windows().unwrap_err().kind(),
        std::io::ErrorKind::Unsupported
    );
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
