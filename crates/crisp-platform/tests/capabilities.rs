use crisp_core::{Availability::*, PlatformCapabilities};
use crisp_platform::{Native, Platform};

#[test]
fn advertised_services_match_the_native_backends() {
    let caps = Native.capabilities();
    let has_display = Native.displays().is_ok_and(|d| !d.is_empty());
    let expected = PlatformCapabilities {
        screen_capture: Unsupported,
        fullscreen_overlay: if has_display { Available } else { Unsupported },
        clipboard_monitor: Unsupported,
        global_hotkeys: Available,
        smart_terminal_paste: Available,
        offline_ocr: Unsupported,
    };
    let mut expected = expected;
    #[cfg(windows)]
    {
        expected.screen_capture = expected.fullscreen_overlay;
        expected.clipboard_monitor = Available;
    }
    #[cfg(target_os = "macos")]
    {
        // The unit test also compares this against the native TCC preflight.
        assert!(matches!(
            caps.screen_capture,
            Available | NeedsPermission | Unsupported
        ));
        expected.screen_capture = caps.screen_capture;
    }
    #[cfg(target_os = "linux")]
    {
        let wayland = ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
            .iter()
            .any(|key| std::env::var_os(key).is_some_and(|s| !s.is_empty()));
        if wayland {
            expected.global_hotkeys = NeedsCompositorIntegration;
            expected.smart_terminal_paste = NeedsCompositorIntegration;
            if Native.displays().is_ok() {
                expected.screen_capture = NeedsUserGesture;
                expected.clipboard_monitor = NeedsCompositorIntegration;
                if caps.fullscreen_overlay != Available {
                    expected.fullscreen_overlay = NeedsCompositorIntegration;
                }
            }
        } else {
            expected.global_hotkeys = Unsupported;
            expected.smart_terminal_paste = Unsupported;
        }
    }
    assert_eq!(caps, expected);
}

#[cfg(target_os = "linux")]
#[test]
fn hotkey_fallback_never_claims_registration() {
    use crisp_platform::{HotkeyAction, HotkeyKey, Modifiers, register_hotkeys};
    let spec = HotkeyAction::CaptureRegion.spec(Modifiers::default(), HotkeyKey::Function(19));
    assert!(
        matches!(register_hotkeys(&[spec], |_| {}), Err(e) if e.kind() == std::io::ErrorKind::Unsupported)
    );
}
