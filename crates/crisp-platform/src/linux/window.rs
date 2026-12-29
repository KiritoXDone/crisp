//! EWMH queries and explicit activation. Only the watcher selects events.
use super::{RustConnection, connect_x11, events::EventThread, x11};
use crate::{FrontmostApp, WindowInfo};
use crisp_core::{PointI32, RectI32, SizeU32};
use std::{io, path::PathBuf, sync::Mutex};
use x11rb::{
    NONE,
    connection::Connection as _,
    errors::ReplyError,
    properties::WmClass,
    protocol::{ErrorKind, Event, xproto::*},
};

x11rb::atom_manager! {
    Atoms: Cookies {
        _NET_ACTIVE_WINDOW, _NET_CLIENT_LIST_STACKING, _NET_WM_NAME, UTF8_STRING,
        _NET_WM_PID, _NET_WM_STATE, _NET_WM_STATE_HIDDEN,
    }
}

struct Desktop {
    conn: RustConnection,
    root: Window,
    atoms: Atoms,
}

struct Details {
    pid: u32,
    title: String,
    class: String,
}

struct CapturedX11Focus {
    window: Window,
    pid: u32,
    exe: PathBuf,
    started: u64,
}

static TARGET: Mutex<Option<CapturedX11Focus>> = Mutex::new(None);

fn executable(pid: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok()
}

fn start_time(pid: u32) -> Option<u64> {
    // A PID and path can be reused by another launch. Field 22 is the start
    // time in ticks. Skip the entire parenthesized comm (including any ')').
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let fields = std::str::from_utf8(stat.rsplit(|&b| b == b')').next()?).ok()?;
    fields.split_ascii_whitespace().nth(19)?.parse().ok()
}

fn scalar(property: GetPropertyReply) -> u32 {
    if property.bytes_after != 0 || property.value_len != 1 {
        return NONE;
    }
    property
        .value32()
        .and_then(|mut words| words.next())
        .unwrap_or(NONE)
}

fn text(property: GetPropertyReply) -> String {
    if property.format != 8 {
        return String::new();
    }
    let bytes = property.value.split(|&b| b == 0).next().unwrap_or_default();
    // Older WM_NAME strings may be encoded as Latin-1.
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) if property.type_ == AtomEnum::STRING.into() => {
            bytes.iter().copied().map(char::from).collect()
        }
        Err(_) => String::new(),
    }
}

fn identity(pid: u32, class: String) -> String {
    // Prefer the process over a customizable WM_CLASS. Never derive the
    // application from window titles or a partial match on a class name.
    if pid != 0
        && let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm"))
    {
        let name = comm.trim_end_matches('\n');
        if !name.is_empty() {
            return name.to_owned();
        }
    }
    match class.to_ascii_lowercase().as_str() {
        "com.mitchellh.ghostty" => "ghostty".into(),
        "org.alacritty" | "org.alacritty.alacritty" => "alacritty".into(),
        "net.kovidgoyal.kitty" => "kitty".into(),
        "org.wezfurlong.wezterm" | "com.github.wez.wezterm" => "wezterm".into(),
        _ if class.contains(['/', '\\']) => String::new(),
        _ => class,
    }
}

// A client can vanish between the stacking/active query and any reply.
fn live<T>(result: Result<Option<T>, ReplyError>) -> Result<Option<T>, ReplyError> {
    match result {
        Err(ReplyError::X11Error(e))
            if matches!(e.error_kind, ErrorKind::Window | ErrorKind::Drawable) =>
        {
            Ok(None)
        }
        other => other,
    }
}

impl Desktop {
    fn new(conn: RustConnection, screen: usize) -> io::Result<Self> {
        let root = conn.setup().roots[screen].root;
        let atoms = Atoms::new(&conn)
            .map_err(io::Error::other)?
            .reply()
            .map_err(io::Error::other)?;
        Ok(Self { conn, root, atoms })
    }

    fn details(&self, window: Window) -> Result<Details, ReplyError> {
        // Pipeline bounded property reads so a client cannot force allocation
        // of an unbounded title and each property needn't take a round trip.
        let c = &self.conn;
        let a = &self.atoms;
        let pid = c.get_property(false, window, a._NET_WM_PID, AtomEnum::CARDINAL, 0, 1)?;
        let class = c.get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)?;
        let name = c.get_property(false, window, a._NET_WM_NAME, a.UTF8_STRING, 0, 1024)?;
        let legacy = c.get_property(false, window, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 1024)?;
        let pid = scalar(pid.reply()?);
        let class = class.reply()?;
        let class = if class.bytes_after == 0
            && let Ok(Some(wm)) = WmClass::from_reply(class)
        {
            let name = if wm.class().is_empty() {
                wm.instance()
            } else {
                wm.class()
            };
            String::from_utf8_lossy(name).into_owned()
        } else {
            String::new()
        };
        let mut title = text(name.reply()?);
        if title.is_empty() {
            title = text(legacy.reply()?);
        }
        Ok(Details { pid, title, class })
    }

    fn candidate(
        &self,
        window: Window,
        screens: &[RectI32],
    ) -> Result<Option<WindowInfo>, ReplyError> {
        let c = &self.conn;
        let a = &self.atoms;
        let attrs = c.get_window_attributes(window)?;
        let state = c.get_property(false, window, a._NET_WM_STATE, AtomEnum::ATOM, 0, 256)?;
        let geometry = c.get_geometry(window)?;
        // Geometry origins are relative to the WM's reparenting frame.
        let origin = c.translate_coordinates(window, self.root, 0, 0)?;
        let attrs = attrs.reply()?;
        if attrs.map_state != MapState::VIEWABLE || attrs.class == WindowClass::INPUT_ONLY {
            return Ok(None);
        }
        let state = state.reply()?;
        if state.bytes_after != 0
            || state
                .value32()
                .is_some_and(|mut atoms| atoms.any(|atom| atom == a._NET_WM_STATE_HIDDEN))
        {
            return Ok(None);
        }
        let g = geometry.reply()?;
        let p = origin.reply()?;
        let bounds = RectI32 {
            origin: PointI32 {
                x: p.dst_x.into(),
                y: p.dst_y.into(),
            },
            size: SizeU32 {
                width: g.width.into(),
                height: g.height.into(),
            },
        };
        if !p.same_screen || !screens.iter().any(|s| s.overlaps(bounds)) {
            return Ok(None);
        }
        let details = self.details(window)?;
        Ok(Some(WindowInfo {
            id: window.into(),
            pid: details.pid,
            owner_name: details.class,
            title: details.title,
            bounds,
            layer: 0,
            is_on_screen: true,
        }))
    }

    fn windows(&self, screens: &[RectI32]) -> Result<Vec<WindowInfo>, ReplyError> {
        let stacking = self
            .conn
            .get_property(
                false,
                self.root,
                self.atoms._NET_CLIENT_LIST_STACKING,
                AtomEnum::WINDOW,
                0,
                16384,
            )?
            .reply()?;
        if stacking.bytes_after != 0 {
            return Err(
                io::Error::new(io::ErrorKind::InvalidData, "invalid X11 stacking list").into(),
            );
        }
        let ids: Vec<_> = stacking.value32().into_iter().flatten().collect();
        let mut windows = Vec::new();
        for id in ids.into_iter().rev() {
            if id != NONE
                && id != self.root
                && let Some(info) = live(self.candidate(id, screens))?
            {
                windows.push(info);
            }
        }
        Ok(windows)
    }

    fn active(&self) -> Result<Window, ReplyError> {
        let property = self.conn.get_property(
            false,
            self.root,
            self.atoms._NET_ACTIVE_WINDOW,
            AtomEnum::WINDOW,
            0,
            1,
        )?;
        Ok(scalar(property.reply()?))
    }

    fn owner(&self, window: Window) -> Result<u32, ReplyError> {
        let owner = self.conn.get_property(
            false,
            window,
            self.atoms._NET_WM_PID,
            AtomEnum::CARDINAL,
            0,
            1,
        )?;
        Ok(scalar(owner.reply()?))
    }

    fn read_foreground<T>(
        &self,
        read: impl FnOnce(Window, Details) -> Option<T>,
    ) -> Result<Option<T>, ReplyError> {
        let window = self.active()?;
        if window == NONE || window == self.root {
            return Ok(None);
        }
        let details = self.details(window)?;
        let pid = details.pid;
        let result = read(window, details);
        // Recheck both the owner and activation after the process query.
        // A stale terminal must never authorize projection into a new app.
        if self.owner(window)? != pid || self.active()? != window {
            return Ok(None);
        }
        Ok(result)
    }

    fn frontmost(&self) -> Result<Option<FrontmostApp>, ReplyError> {
        self.read_foreground(|_, info| {
            Some(FrontmostApp {
                pid: info.pid,
                title: info.title,
                bundle_id_or_exe: identity(info.pid, info.class),
            })
        })
    }

    fn capture(&self) -> Result<Option<(FrontmostApp, CapturedX11Focus)>, ReplyError> {
        self.read_foreground(|window, info| {
            let pid = info.pid;
            // A WM_CLASS or comm fallback is never sufficient for activation.
            let started = start_time(pid)?;
            let exe = executable(pid)?;
            let app = FrontmostApp {
                pid,
                title: info.title,
                bundle_id_or_exe: exe.file_name()?.to_string_lossy().into_owned(),
            };
            Some((
                app,
                CapturedX11Focus {
                    window,
                    pid,
                    exe,
                    started,
                },
            ))
        })
    }

    fn restore(&self, target: &CapturedX11Focus, pid: u32) -> io::Result<()> {
        // GetProperty also checks that the window still exists (BadWindow).
        if pid != target.pid
            || executable(pid).as_ref() != Some(&target.exe)
            || start_time(pid) != Some(target.started)
            || live(self.owner(target.window).map(Some)).map_err(io::Error::other)? != Some(pid)
        {
            return Err(io::ErrorKind::NotFound.into());
        }
        let request = ClientMessageEvent::new(
            32,
            target.window,
            self.atoms._NET_ACTIVE_WINDOW,
            [2, x11rb::CURRENT_TIME, NONE, 0, 0], // Pager request, no user timestamp.
        );
        // check() flushes the request and synchronizes with the server. The
        // window manager decides whether and when to grant activation.
        self.conn
            .send_event(
                false,
                self.root,
                EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                request,
            )
            .map_err(io::Error::other)?
            .check()
            .map_err(io::Error::other)
    }

    fn watch(self, notify: impl Fn(FrontmostApp) + Send + 'static) -> io::Result<EventThread> {
        self.conn
            .change_window_attributes(
                self.root,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .map_err(io::Error::other)?
            .check()
            .map_err(io::Error::other)?;
        EventThread::start("foreground", move |listener| {
            let unknown = || FrontmostApp {
                pid: 0,
                bundle_id_or_exe: String::new(),
                title: String::new(),
            };
            let result = listener.listen(&self.conn, |event| {
                if let Event::PropertyNotify(change) = event
                    && change.window == self.root
                    && change.atom == self.atoms._NET_ACTIVE_WINDOW
                {
                    notify(self.frontmost().ok().flatten().unwrap_or_else(unknown));
                }
            });
            if result.is_err() {
                notify(unknown());
            }
        })
    }
}

pub(super) fn enumerate() -> io::Result<Vec<WindowInfo>> {
    let (conn, screen, displays) = x11()?;
    let screens: Vec<_> = displays.iter().map(|d| d.bounds).collect();
    Desktop::new(conn, screen)?
        .windows(&screens)
        .map_err(io::Error::other)
}

pub(super) fn frontmost() -> io::Result<Option<FrontmostApp>> {
    let (conn, screen) = connect_x11()?;
    live(Desktop::new(conn, screen)?.frontmost()).map_err(io::Error::other)
}

pub(crate) fn capture_focus_target() -> io::Result<Option<FrontmostApp>> {
    let mut saved = TARGET.lock().map_err(|_| io::ErrorKind::NotFound)?;
    *saved = None;
    let (conn, screen) = connect_x11()?;
    let result = live(Desktop::new(conn, screen)?.capture()).map_err(io::Error::other)?;
    Ok(result.map(|(app, target)| {
        *saved = Some(target);
        app
    }))
}

pub(crate) fn restore_focus(pid: u32) -> io::Result<()> {
    let (conn, screen) = connect_x11()?;
    let saved = TARGET.lock().map_err(|_| io::ErrorKind::NotFound)?;
    let target = saved.as_ref().ok_or(io::ErrorKind::NotFound)?;
    Desktop::new(conn, screen)?.restore(target, pid)
}

pub(crate) fn watch(notify: impl Fn(FrontmostApp) + Send + 'static) -> io::Result<EventThread> {
    let (conn, screen) = connect_x11()?;
    Desktop::new(conn, screen)?.watch(notify)
}

#[cfg(test)]
mod tests;
