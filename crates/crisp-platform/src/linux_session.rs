use crisp_core::{Availability::*, PlatformCapabilities};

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
                screen_capture: portal_access,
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
                ..Default::default()
            };
        }
        PlatformCapabilities::default()
    }
}
