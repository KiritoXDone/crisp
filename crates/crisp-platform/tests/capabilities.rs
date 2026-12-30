use crisp_core::{Availability::*, PlatformCapabilities};
use crisp_platform::{Native, Platform};

#[test]
fn advertised_services_match_the_native_backends() {
    #[cfg(target_os = "linux")]
    let wayland = ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|s| !s.is_empty()));
    let caps = Native.capabilities();
    let has_display = Native.displays().is_ok_and(|d| !d.is_empty());
    #[cfg(not(target_os = "linux"))]
    let mut expected = PlatformCapabilities {
        screen_capture: Unsupported,
        fullscreen_overlay: if has_display { Available } else { Unsupported },
        clipboard_monitor: Unsupported,
        global_hotkeys: Available,
        smart_terminal_paste: Available,
        offline_ocr: Unsupported,
    };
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
        expected.clipboard_monitor = Available;
        expected.offline_ocr = Available;
    }
    #[cfg(target_os = "linux")]
    let expected = {
        if wayland {
            assert!(matches!(
                caps.screen_capture,
                Available | NeedsCompositorIntegration | NeedsUserGesture
            ));
            assert!(matches!(
                caps.fullscreen_overlay,
                NeedsCompositorIntegration | Available
            ));
            if caps.fullscreen_overlay == Available || caps.screen_capture == Available {
                assert!(has_display);
            }
            crisp_platform::LinuxSession {
                wayland,
                screencopy: caps.screen_capture == Available,
                screenshot_portal: caps.screen_capture == NeedsUserGesture,
                desktop: &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
                layer_shell: caps.fullscreen_overlay == Available,
                ..Default::default()
            }
            .capabilities()
        } else {
            use x11rb::connection::RequestConnection as _;
            assert!(matches!(caps.screen_capture, Unsupported | Available));
            let mut expected = crisp_platform::LinuxSession {
                x11: has_display,
                x11_shm: caps.screen_capture == Available,
                ..Default::default()
            }
            .capabilities();
            if has_display {
                let (conn, _) = x11rb::connect(None).unwrap();
                if conn.extension_information("XFIXES").unwrap().is_none() {
                    expected.clipboard_monitor = Unsupported;
                }
            }
            expected
        }
    };
    assert_eq!(caps, expected);
}

#[cfg(target_os = "linux")]
#[test]
fn hotkeys_require_x11_and_roll_back_conflicting_sets() {
    use crisp_platform::{HotkeyAction, HotkeyKey, Modifiers, register_hotkeys};
    use std::sync::Arc;
    let modifiers = Modifiers {
        cmd_or_ctrl: true,
        shift: true,
        alt: true,
        super_key: true,
    };
    let a = HotkeyAction::CaptureRegion.spec(modifiers, HotkeyKey::Letter('A'));
    let b = HotkeyAction::ClipboardHistory.spec(modifiers, HotkeyKey::Letter('V'));
    if ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
        || std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty())
    {
        assert!(
            matches!(register_hotkeys(&[a], |_| {}), Err(e) if e.kind() == std::io::ErrorKind::Unsupported)
        );
        return;
    }
    if Native.capabilities().global_hotkeys != Available {
        return;
    }
    let marker = Arc::new(());
    let owned = marker.clone();
    let first = register_hotkeys(&[b], move |_| {
        let _ = &owned;
    })
    .unwrap();
    assert!(register_hotkeys(&[a, b], |_| {}).is_err());
    drop(register_hotkeys(&[a], |_| {}).unwrap());
    assert!(register_hotkeys(&[b], |_| {}).is_err());
    drop(first);
    assert_eq!(Arc::strong_count(&marker), 1);
    drop(register_hotkeys(&[a, b], |_| {}).unwrap());
}

#[test]
fn x11_requires_live_outputs_and_shm_for_native_capture() {
    use crisp_platform::LinuxSession;
    let mut session = LinuxSession::default();
    assert_eq!(session.capabilities(), PlatformCapabilities::default());
    session.x11 = true;
    let mut expected = PlatformCapabilities {
        fullscreen_overlay: Available,
        clipboard_monitor: Available,
        global_hotkeys: Available,
        smart_terminal_paste: Available,
        ..Default::default()
    };
    assert_eq!(session.capabilities(), expected);
    session.x11_shm = true;
    expected.screen_capture = Available;
    assert_eq!(session.capabilities(), expected);
}

#[test]
fn wayland_sessions_never_offer_xwayland_root_capture() {
    use crisp_platform::LinuxSession;
    for (desktop, gated) in [
        ("Sway", NeedsCompositorIntegration),
        ("Hyprland", NeedsCompositorIntegration),
        ("", NeedsCompositorIntegration),
        ("GNOME", NeedsUserGesture),
        ("ubuntu:GNOME", NeedsUserGesture),
        ("Kde", NeedsUserGesture),
        ("KDE:Plasma", NeedsUserGesture),
    ] {
        for layer_shell in [true, false] {
            let session = LinuxSession {
                x11: true,
                x11_shm: true,
                wayland: true,
                desktop,
                layer_shell,
                screencopy: false,
                screenshot_portal: false,
            };
            assert_eq!(
                session.capabilities(),
                PlatformCapabilities {
                    screen_capture: NeedsCompositorIntegration,
                    fullscreen_overlay: if layer_shell {
                        Available
                    } else {
                        NeedsCompositorIntegration
                    },
                    global_hotkeys: gated,
                    smart_terminal_paste: NeedsCompositorIntegration,
                    clipboard_monitor: NeedsCompositorIntegration,
                    offline_ocr: Unsupported,
                },
                "{desktop}"
            );
        }
    }
}

#[test]
fn wayland_screen_access_depends_on_live_protocols_and_portal_not_desktop_name() {
    for desktop in ["GNOME", "KDE:Plasma", "sway", ""] {
        for (screencopy, screenshot_portal, expected) in [
            (false, false, NeedsCompositorIntegration),
            (false, true, NeedsUserGesture),
            (true, false, Available),
            (true, true, Available),
        ] {
            let s = crisp_platform::LinuxSession {
                wayland: true,
                screencopy,
                screenshot_portal,
                desktop,
                x11: true,
                x11_shm: true,
                ..Default::default()
            };
            assert_eq!(s.capabilities().screen_capture, expected);
        }
    }
}
