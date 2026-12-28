//! One XDND copy gesture on a private connection. Keep the UI's existing
//! pointer grab intact and never claim PRIMARY or CLIPBOARD.
use super::{RustConnection, is_wayland};
use crate::{Availability, CaptureError};
use std::io;
use std::time::{Duration, Instant};
use x11rb::{
    CURRENT_TIME, NONE,
    connection::Connection as _,
    errors::ReplyError,
    protocol::{Event, xproto::*},
    wrapper::ConnectionExt as _,
};

x11rb::atom_manager! {
    Atoms: Cookies {
        XdndAware, XdndEnter, XdndPosition, XdndStatus, XdndLeave,
        XdndDrop, XdndFinished, XdndSelection, XdndActionCopy, XdndActionPrivate,
        TARGETS, UriList: b"text/uri-list",
    }
}

fn connect() -> Result<(RustConnection, usize), Availability> {
    if is_wayland() {
        return Err(Availability::NeedsCompositorIntegration);
    }
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return Err(Availability::Unsupported);
    }
    x11rb::connect(None).map_err(|_| Availability::Unsupported)
}

pub(crate) fn availability() -> Availability {
    connect().map_or_else(|reason| reason, |_| Availability::Available)
}

pub(crate) fn start(uri: &str) -> Result<(), CaptureError> {
    let (conn, screen) = connect().map_err(CaptureError::Unavailable)?;
    let root = conn.setup().roots[screen].root;
    let pointer = conn
        .query_pointer(root)
        .map_err(io::Error::other)?
        .reply()
        .map_err(io::Error::other)?;
    if !pointer.mask.contains(KeyButMask::BUTTON1) {
        return Err(CaptureError::Unavailable(Availability::NeedsUserGesture));
    }
    let source = conn.generate_id().map_err(io::Error::other)?;
    exchange(&conn, root, source, uri.as_bytes()).map_err(io::Error::other)?;
    Ok(())
}

// Walk through window-manager decorations until reaching the XDND client.
fn target(
    conn: &RustConnection,
    a: &Atoms,
    mut child: Window,
) -> Result<(Window, u32), ReplyError> {
    for _ in 0..16 {
        if child == NONE {
            break;
        }
        let prop = conn
            .get_property(false, child, a.XdndAware, AtomEnum::ATOM, 0, 1)?
            .reply()?;
        if let Some(version) = prop.value32().and_then(|mut words| words.next())
            && version >= 3
        {
            return Ok((child, version.min(5)));
        }
        child = conn.query_pointer(child)?.reply()?.child;
    }
    Ok((NONE, 0))
}

fn selection(
    conn: &RustConnection,
    a: &Atoms,
    target: Window,
    req: SelectionRequestEvent,
    uri: &[u8],
) -> Result<(), ReplyError> {
    let property = if req.property == NONE {
        req.target
    } else {
        req.property
    };
    // Toolkits may use a different request window belonging to the same X
    // client. Never offer the path to unrelated selection requestors.
    let same_client = (req.requestor ^ target) & !conn.setup().resource_id_mask == 0;
    let mut notify = SelectionNotifyEvent {
        response_type: SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: req.time,
        requestor: req.requestor,
        selection: req.selection,
        target: req.target,
        property: NONE,
    };
    if target != NONE && same_client && req.selection == a.XdndSelection {
        if req.target == a.UriList {
            conn.change_property8(PropMode::REPLACE, req.requestor, property, a.UriList, uri)?
                .check()?;
            notify.property = property;
        } else if req.target == a.TARGETS {
            conn.change_property32(
                PropMode::REPLACE,
                req.requestor,
                property,
                AtomEnum::ATOM,
                &[a.TARGETS, a.UriList],
            )?
            .check()?;
            notify.property = property;
        }
    }
    conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify)?;
    Ok(())
}

fn exchange(
    conn: &RustConnection,
    root: Window,
    source: Window,
    uri: &[u8],
) -> Result<(), ReplyError> {
    let a = Atoms::new(conn)?.reply()?;
    conn.create_window(
        0,
        source,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::new(),
    )?
    .check()?;
    conn.set_selection_owner(source, a.XdndSelection, CURRENT_TIME)?
        .check()?;
    if conn.get_selection_owner(a.XdndSelection)?.reply()?.owner != source {
        return Err(io::Error::other("could not own XdndSelection").into());
    }
    let send = |win: Window, kind, data: [u32; 4]| -> Result<(), ReplyError> {
        let [b, c, d, e] = data;
        let msg = ClientMessageEvent::new(32, win, kind, [source, b, c, d, e]);
        conn.send_event(false, win, EventMask::NO_EVENT, msg)?;
        Ok(())
    };
    let mut current = NONE;
    let mut version = 0;
    let mut sent_position = None;
    let mut accepted = None;
    let mut released = false;
    let mut xy = 0;
    let mut dropped = false;
    let mut deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        // Drain a bounded number of events per sample, including selection
        // conversions requested by toolkits during hover.
        for _ in 0..64 {
            let Some(event) = conn.poll_for_event()? else {
                break;
            };
            match event {
                Event::SelectionClear(_) => {
                    return Err(io::Error::from(io::ErrorKind::Interrupted).into());
                }
                Event::SelectionRequest(req)
                    if req.response_type == SELECTION_REQUEST_EVENT && req.owner == source =>
                {
                    selection(conn, &a, current, req, uri)?;
                }
                Event::ClientMessage(msg) if msg.window == source && msg.format == 32 => {
                    let data = msg.data.as_data32();
                    if current == NONE || data[0] != current {
                        continue;
                    }
                    if msg.type_ == a.XdndStatus && !dropped {
                        accepted = Some(
                            data[1] & 1 != 0
                                && (data[4] == a.XdndActionCopy || data[4] == a.XdndActionPrivate),
                        );
                    } else if msg.type_ == a.XdndFinished && dropped {
                        if version < 5 || data[1] & 1 != 0 {
                            return Ok(());
                        }
                        return Err(io::Error::other("XDND target refused the drop").into());
                    }
                }
                Event::Error(e) => return Err(e.into()),
                _ => {}
            }
        }
        if !released {
            let p = conn.query_pointer(root)?.reply()?;
            let (next, v) = target(conn, &a, p.child)?;
            if current != next {
                if current != NONE {
                    send(current, a.XdndLeave, [0; 4])?;
                }
                current = next;
                version = v;
                sent_position = None;
                accepted = None;
                if current != NONE {
                    send(current, a.XdndEnter, [version << 24, a.UriList, NONE, NONE])?;
                }
            }
            xy = (u32::from(p.root_x as u16) << 16) | u32::from(p.root_y as u16);
            if !p.mask.contains(KeyButMask::BUTTON1) {
                released = true;
                deadline = Instant::now() + Duration::from_secs(2);
            }
        }
        // Keep at most one position outstanding. In particular, wait for
        // acceptance of the *release* position before offering the drop.
        if current == NONE && released {
            return Err(io::Error::other("no XDND target under the pointer").into());
        }
        if current != NONE
            && sent_position != Some(xy)
            && (sent_position.is_none() || accepted.is_some())
        {
            send(
                current,
                a.XdndPosition,
                [0, xy, CURRENT_TIME, a.XdndActionCopy],
            )?;
            sent_position = Some(xy);
            accepted = None;
        } else if released
            && !dropped
            && let Some(ok) = accepted
        {
            if !ok {
                send(current, a.XdndLeave, [0; 4])?;
                conn.flush()?;
                return Err(io::Error::other("XDND target rejected file URIs").into());
            }
            send(current, a.XdndDrop, [0, CURRENT_TIME, 0, 0])?;
            dropped = true;
        }
        conn.flush()?;
        std::thread::sleep(Duration::from_millis(16));
    }
    if current != NONE && !dropped {
        send(current, a.XdndLeave, [0; 4])?;
        conn.flush()?;
    }
    Err(io::Error::new(io::ErrorKind::TimedOut, "XDND gesture timed out").into())
}
