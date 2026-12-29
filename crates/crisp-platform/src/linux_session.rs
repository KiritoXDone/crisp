use crisp_core::{Availability::*, PlatformCapabilities};

/// Wayland has no primary flag. RandR can report NONE or an inactive output.
#[cfg(any(target_os = "linux", test))]
pub(super) fn ensure_primary(displays: &mut [crate::DisplayInfo]) {
    if displays.is_empty() || displays.iter().any(|d| d.is_primary) {
        return;
    }
    let index = displays
        .iter()
        .position(|d| d.bounds.contains(Default::default()))
        .unwrap_or(0);
    displays[index].is_primary = true;
}

#[test]
fn missing_x11_primary_prefers_origin_then_first_active_crtc() {
    use crisp_core::{ColorSpaceRef, PointI32, Rational, RectI32, SizeU32};
    let display = |x| crate::DisplayInfo {
        id: 1,
        bounds: RectI32 {
            origin: PointI32 { x, y: -10 },
            size: SizeU32 {
                width: 100,
                height: 100,
            },
        },
        scale: Rational::ONE,
        color_space: ColorSpaceRef::Srgb,
        refresh_hz: None,
        is_primary: false,
    };
    ensure_primary(&mut []);
    let mut screens = [display(-100), display(0)];
    ensure_primary(&mut screens);
    assert_eq!(screens.map(|d| d.is_primary), [false, true]);
    let mut screens = [display(200), display(100)];
    ensure_primary(&mut screens);
    assert_eq!(screens.map(|d| d.is_primary), [true, false]);
    screens[1] = display(-50);
    ensure_primary(&mut screens);
    assert_eq!(screens.map(|d| d.is_primary), [true, false]);
}

/// Probe results for one Linux session. Kept independent of process-global
/// environment variables and display-server connections for deterministic use.
#[derive(Debug, Clone, Copy, Default)]
pub struct LinuxSession<'a> {
    /// XRandR found at least one active output on DISPLAY.
    pub x11: bool,
    /// The root visual and MIT-SHM version support BGRA frame acquisition.
    pub x11_shm: bool,
    /// WAYLAND_DISPLAY or an inherited WAYLAND_SOCKET is present.
    pub wayland: bool,
    /// A Wayland output and zwlr_layer_shell_v1 were both observed.
    pub layer_shell: bool,
    /// Active output, wl_shm and a usable screen copy protocol.
    pub screencopy: bool,
    /// org.freedesktop.portal.Screenshot answered a passive version query.
    pub screenshot_portal: bool,
    /// XDG_CURRENT_DESKTOP, possibly a colon-separated list.
    pub desktop: &'a str,
}

impl LinuxSession<'_> {
    pub fn capabilities(self) -> PlatformCapabilities {
        // XWayland cannot expose a complete Wayland desktop. Never fall back
        // to an X root capture, even when compositor discovery fails.
        if self.wayland {
            let portal = self.desktop.split(':').any(|name| {
                ["gnome", "kde", "plasma", "gnome-classic"]
                    .iter()
                    .any(|id| name.trim().eq_ignore_ascii_case(id))
            });
            let portal_access = if portal {
                NeedsUserGesture
            } else {
                NeedsCompositorIntegration
            };
            return PlatformCapabilities {
                screen_capture: if self.screencopy {
                    Available
                } else if self.screenshot_portal {
                    NeedsUserGesture
                } else {
                    NeedsCompositorIntegration
                },
                fullscreen_overlay: if self.layer_shell {
                    Available
                } else {
                    NeedsCompositorIntegration
                },
                clipboard_monitor: NeedsCompositorIntegration,
                global_hotkeys: portal_access,
                smart_terminal_paste: NeedsCompositorIntegration,
                offline_ocr: Unsupported,
            };
        }
        if self.x11 {
            return PlatformCapabilities {
                screen_capture: if self.x11_shm { Available } else { Unsupported },
                fullscreen_overlay: Available,
                clipboard_monitor: Available,
                global_hotkeys: Available,
                smart_terminal_paste: Available,
                ..Default::default()
            };
        }
        PlatformCapabilities::default()
    }
}
