#[cfg(crisp_has_pulse)]
pub(super) mod audio;
mod capture;
pub(super) mod events;
pub(super) mod hotkey;
pub(crate) mod portal;
pub(super) mod preview;
pub(super) mod scroll;
mod socket;
mod wayland_capture;
pub(super) mod window;
pub(super) mod xdnd;
use super::*;
pub(super) use capture::source;
use crisp_core::{PointI32, SizeU32};
use std::{
    os::fd::AsFd,
    path::Path,
    sync::{Mutex, MutexGuard, OnceLock},
};
use wayland_capture::Client;
use x11rb::rust_connection::RustConnection;
use x11rb::{connection::Connection as _, protocol::randr::ConnectionExt};

pub(crate) enum Wayland {
    Private(Box<Client>),
    Inherited(MutexGuard<'static, Client>),
}

impl Wayland {
    fn client(&mut self) -> &mut Client {
        match self {
            Self::Private(c) => c,
            Self::Inherited(c) => c,
        }
    }

    fn open() -> io::Result<Self> {
        let mut link = if inherited_socket() {
            // Let wayland-client consume WAYLAND_SOCKET exactly once. Take
            // over the still-idle stream before creating any protocol objects.
            static INHERITED: OnceLock<io::Result<Mutex<Client>>> = OnceLock::new();
            let client = INHERITED
                .get_or_init(|| {
                    use std::os::unix::fs::FileTypeExt;
                    let fd = std::env::var("WAYLAND_SOCKET")
                        .ok()
                        .and_then(|s| s.parse::<i32>().ok())
                        .filter(|fd| *fd >= 3)
                        .ok_or(io::ErrorKind::InvalidInput)?;
                    if !std::fs::metadata(format!("/proc/self/fd/{fd}"))?
                        .file_type()
                        .is_socket()
                    {
                        return Err(io::ErrorKind::InvalidInput.into());
                    }
                    let conn =
                        wayland_client::Connection::connect_to_env().map_err(io::Error::other)?;
                    let stream = conn.as_fd().try_clone_to_owned()?.into();
                    Client::new(stream).map(Mutex::new)
                })
                .as_ref()
                .map_err(|e| io::Error::from(e.kind()))?;
            Self::Inherited(
                client
                    .lock()
                    .map_err(|_| io::Error::other("Wayland lock poisoned"))?,
            )
        } else {
            let display = std::env::var_os("WAYLAND_DISPLAY").ok_or(io::ErrorKind::NotFound)?;
            let runtime = std::env::var_os("XDG_RUNTIME_DIR");
            let path = wayland_capture::socket_path(
                Path::new(&display),
                runtime.as_deref().map(Path::new),
            )?;
            let stream = socket::connect(rustix::net::SocketAddrUnix::new(&path)?)?;
            Self::Private(Box::new(Client::new(stream)?))
        };
        link.client().refresh()?;
        Ok(link)
    }
}

fn connect_x11() -> io::Result<(RustConnection, usize)> {
    if is_wayland() || std::env::var_os("DISPLAY").is_none_or(|s| s.is_empty()) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    x11rb::connect(None).map_err(io::Error::other)
}

/// A click-through X11 window can still paint an opaque rectangle into the
/// recording. Probe the compositor selection before mapping the viewfinder.
pub fn can_composite_viewfinder() -> bool {
    use x11rb::protocol::xproto::ConnectionExt as _;
    if is_wayland() {
        return true;
    }
    let Ok((conn, screen)) = connect_x11() else {
        return false;
    };
    let selection = format!("_NET_WM_CM_S{screen}");
    conn.intern_atom(true, selection.as_bytes())
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .filter(|reply| reply.atom != x11rb::NONE)
        .and_then(|reply| conn.get_selection_owner(reply.atom).ok())
        .and_then(|cookie| cookie.reply().ok())
        .is_some_and(|reply| reply.owner != x11rb::NONE)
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
    crate::linux_session::ensure_primary(&mut displays);
    Ok((conn, screen, displays))
}

fn inherited_socket() -> bool {
    static PRESENT: OnceLock<bool> = OnceLock::new();
    *PRESENT.get_or_init(|| std::env::var_os("WAYLAND_SOCKET").is_some_and(|s| !s.is_empty()))
}

pub fn is_wayland() -> bool {
    inherited_socket() || std::env::var_os("WAYLAND_DISPLAY").is_some_and(|s| !s.is_empty())
}

fn wayland_capabilities(features: Option<(bool, bool)>) -> PlatformCapabilities {
    let (layer_shell, screencopy) = features.unwrap_or_default();
    LinuxSession {
        wayland: true,
        desktop: &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
        layer_shell,
        screencopy,
        screenshot_portal: features.is_some() && !screencopy && portal::available(),
        ..Default::default()
    }
    .capabilities()
}

impl Platform for Native {
    fn capabilities(&self) -> PlatformCapabilities {
        if is_wayland() {
            return wayland_capabilities(Wayland::open().map(|mut w| w.client().features()).ok());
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
            Wayland::open()?.client().displays()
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
