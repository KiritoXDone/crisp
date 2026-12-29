mod capture;
pub(super) mod events;
pub(super) mod hotkey;
pub(super) mod scroll;
pub(super) mod window;
pub(super) mod xdnd;
use super::*;
pub(super) use capture::source;
use crisp_core::{PointI32, SizeU32};
use smithay_client_toolkit::{
    delegate_output, delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
};
use std::sync::{Mutex, OnceLock};
use wayland_client::{
    Connection, EventQueue, QueueHandle,
    globals::registry_queue_init,
    protocol::wl_output::{Transform, WlOutput},
};
use x11rb::rust_connection::RustConnection;
use x11rb::{connection::Connection as _, protocol::randr::ConnectionExt};

struct Outputs {
    registry: RegistryState,
    outputs: OutputState,
}

impl OutputHandler for Outputs {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlOutput) {}
}

impl ProvidesRegistryState for Outputs {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_registry!(Outputs);
delegate_output!(Outputs);

struct WaylandProbe {
    // The queue retains the Connection, RegistryState holds the wl_registry.
    queue: EventQueue<Outputs>,
    state: Outputs,
}

impl WaylandProbe {
    fn connect() -> io::Result<Self> {
        let conn = Connection::connect_to_env().map_err(io::Error::other)?;
        let (globals, queue) = registry_queue_init::<Outputs>(&conn).map_err(io::Error::other)?;
        let state = Outputs {
            registry: RegistryState::new(&globals),
            outputs: OutputState::new(&globals, &queue.handle()),
        };
        Ok(Self { queue, state })
    }

    fn refresh(&mut self) -> io::Result<(Vec<DisplayInfo>, bool)> {
        self.queue
            .roundtrip(&mut self.state)
            .map_err(io::Error::other)?;
        // A hot-plug event can bind a new output during dispatch. Collect its
        // initial mode and scale before reporting the refreshed topology.
        if self
            .state
            .outputs
            .outputs()
            .any(|o| self.state.outputs.info(&o).is_none())
        {
            self.queue
                .roundtrip(&mut self.state)
                .map_err(io::Error::other)?;
        }
        let layer = self
            .state
            .registry
            .globals()
            .any(|g| g.interface == "zwlr_layer_shell_v1");
        Ok((wayland_displays(&self.state)?, layer))
    }
}

fn wayland() -> io::Result<(Vec<DisplayInfo>, bool)> {
    if !inherited_socket() {
        return WaylandProbe::connect()?.refresh();
    }
    // WAYLAND_SOCKET is consumed once. Never allocate another registry on
    // this long-lived connection or let concurrent probes dispatch its queue.
    static INHERITED: OnceLock<io::Result<Mutex<WaylandProbe>>> = OnceLock::new();
    INHERITED
        .get_or_init(|| WaylandProbe::connect().map(Mutex::new))
        .as_ref()
        .map_err(|e| io::Error::from(e.kind()))?
        .lock()
        .map_err(|_| io::Error::other("Wayland probe lock poisoned"))?
        .refresh()
}

fn wayland_displays(state: &Outputs) -> io::Result<Vec<DisplayInfo>> {
    let mut displays = Vec::new();
    for output in state.outputs.outputs() {
        let Some(info) = state.outputs.info(&output) else {
            continue;
        };
        let Some(mode) = info.modes.iter().find(|m| m.current) else {
            continue;
        };
        let (mut w, mut h) = mode.dimensions;
        if matches!(
            info.transform,
            Transform::_90 | Transform::_270 | Transform::Flipped90 | Transform::Flipped270
        ) {
            std::mem::swap(&mut w, &mut h);
        }
        if w <= 0 || h <= 0 {
            continue;
        }
        let (x, y) = info.logical_position.unwrap_or(info.location);
        let scale = info
            .logical_size
            .and_then(|(lw, _)| Rational::new(w as u32, lw.try_into().ok()?))
            .unwrap_or_else(|| Rational::new(info.scale_factor.max(1) as u32, 1).unwrap());
        let point = |v| {
            scale
                .scale_floor(v)
                .ok_or_else(|| io::Error::other("Wayland origin overflow"))
        };
        displays.push(DisplayInfo {
            id: info.id.into(),
            bounds: RectI32 {
                origin: PointI32 {
                    x: point(x)?,
                    y: point(y)?,
                },
                size: SizeU32 {
                    width: w as u32,
                    height: h as u32,
                },
            },
            scale,
            refresh_hz: (mode.refresh_rate > 0).then_some(f64::from(mode.refresh_rate) / 1000.),
            color_space: ColorSpaceRef::Srgb,
            is_primary: false, // wl_output has no primary flag.
        });
    }
    Ok(displays)
}

fn connect_x11() -> io::Result<(RustConnection, usize)> {
    if is_wayland() || std::env::var_os("DISPLAY").is_none_or(|s| s.is_empty()) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    x11rb::connect(None).map_err(io::Error::other)
}

fn x11() -> io::Result<(RustConnection, usize, Vec<DisplayInfo>)> {
    let (conn, screen) = connect_x11()?;
    let root = conn.setup().roots[screen].root;
    let resources = conn
        .randr_get_screen_resources_current(root)
        .map_err(io::Error::other)?
        .reply()
        .map_err(io::Error::other)?;
    let primary = conn
        .randr_get_output_primary(root)
        .map_err(io::Error::other)?
        .reply()
        .map_err(io::Error::other)?
        .output;
    let mut displays = Vec::new();
    for crtc in resources.crtcs {
        let info = conn
            .randr_get_crtc_info(crtc, resources.config_timestamp)
            .map_err(io::Error::other)?
            .reply()
            .map_err(io::Error::other)?;
        if info.mode == 0 {
            continue;
        }
        let refresh_hz = resources
            .modes
            .iter()
            .find(|m| m.id == info.mode)
            .and_then(|m| {
                let total = u32::from(m.htotal) * u32::from(m.vtotal);
                (total > 0 && m.dot_clock > 0).then(|| f64::from(m.dot_clock) / f64::from(total))
            });
        displays.push(DisplayInfo {
            id: crtc.into(),
            bounds: RectI32 {
                origin: PointI32 {
                    x: info.x.into(),
                    y: info.y.into(),
                },
                size: SizeU32 {
                    width: info.width.into(),
                    height: info.height.into(),
                },
            },
            scale: Rational::ONE, // XRandR exposes root pixels, not toolkit scaling.
            refresh_hz,
            color_space: ColorSpaceRef::Srgb,
            is_primary: primary != x11rb::NONE && info.outputs.contains(&primary),
        });
    }
    crate::linux_session::ensure_x11_primary(&mut displays);
    Ok((conn, screen, displays))
}

fn inherited_socket() -> bool {
    static PRESENT: OnceLock<bool> = OnceLock::new();
    *PRESENT.get_or_init(|| std::env::var_os("WAYLAND_SOCKET").is_some_and(|s| !s.is_empty()))
}

pub(super) fn is_wayland() -> bool {
    inherited_socket() || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|s| !s.is_empty())
}

fn wayland_capabilities(layer_shell: bool) -> PlatformCapabilities {
    LinuxSession {
        wayland: true,
        desktop: &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        layer_shell,
        ..Default::default()
    }
    .capabilities()
}

impl Platform for Native {
    fn capabilities(&self) -> PlatformCapabilities {
        if is_wayland() {
            let layer_shell = wayland().is_ok_and(|(d, layer)| layer && !d.is_empty());
            return wayland_capabilities(layer_shell);
        }
        let Ok((conn, screen, displays)) = x11() else {
            return PlatformCapabilities::default();
        };
        let mut caps = LinuxSession {
            x11: !displays.is_empty(),
            x11_shm: capture::supported(&conn, screen),
            ..Default::default()
        }
        .capabilities();
        // The clipboard backend subscribes to XFixes selection notifications.
        if !x11rb::protocol::xfixes::query_version(&conn, 2, 0).is_ok_and(|query| {
            query
                .reply()
                .is_ok_and(|version| version.major_version >= 1)
        }) {
            caps.clipboard_monitor = Availability::Unsupported;
        }
        caps
    }
    fn displays(&self) -> io::Result<Vec<DisplayInfo>> {
        if is_wayland() {
            wayland().map(|d| d.0)
        } else {
            x11().map(|(_, _, displays)| displays)
        }
    }
    fn capture(
        &self,
        display: &DisplayInfo,
        generation: Generation,
    ) -> Result<Snapshot, CaptureError> {
        frame::snapshot(display, generation)
    }
    fn frontmost(&self) -> io::Result<Option<FrontmostApp>> {
        window::frontmost()
    }
    fn windows(&self) -> io::Result<Vec<WindowInfo>> {
        window::enumerate()
    }
}
