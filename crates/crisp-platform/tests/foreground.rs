use crisp_core::Availability;
use crisp_platform::{Native, Platform, watch_foreground};

#[cfg(any(target_os = "macos", windows))]
#[test]
fn observer_releases_callback_on_drop() {
    use std::sync::Arc;
    assert_eq!(
        Native.capabilities().smart_terminal_paste,
        Availability::Available
    );
    let marker = Arc::new(());
    for _ in 0..16 {
        let owned = marker.clone();
        let observer = watch_foreground(move |_| {
            let _ = &owned;
        })
        .unwrap();
        drop(observer);
        assert_eq!(Arc::strong_count(&marker), 1);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn foreground_requires_a_native_integration() {
    let wayland = ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|s| !s.is_empty()));
    let expected = if wayland {
        Availability::NeedsCompositorIntegration
    } else {
        Availability::Unsupported
    };
    assert_eq!(Native.capabilities().smart_terminal_paste, expected);
    assert!(
        matches!(watch_foreground(|_| {}), Err(e) if e.kind() == std::io::ErrorKind::Unsupported)
    );
}
