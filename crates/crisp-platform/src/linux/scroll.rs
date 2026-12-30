//! XTEST wheel gestures on the same connection used to validate live outputs.
use super::{RustConnection, x11};
use crate::{Availability, CaptureError, scroll::x11_point};
use crisp_core::PointI32;
use std::io;
use x11rb::{
    CURRENT_TIME, NONE,
    connection::Connection as _,
    errors::ReplyError,
    protocol::{xproto::*, xtest},
};

pub(crate) fn send(point: PointI32, wheel: Option<(u8, u32)>) -> Result<(), CaptureError> {
    let unsupported = || CaptureError::Unavailable(Availability::Unsupported);
    let (conn, screen, outputs) = x11().map_err(|_| unsupported())?;
    if !xtest::get_version(&conn, 2, 2)
        .is_ok_and(|query| query.reply().is_ok_and(|v| v.major_version >= 2))
    {
        return Err(unsupported());
    }
    // Probe XTEST even for a zero delta. Do not warp the pointer on a probe.
    let Some((button, detents)) = wheel else {
        return Ok(());
    };
    let root = conn.setup().roots[screen].root;
    let (x, y) = x11_point(point, outputs.iter().map(|d| d.bounds))?;
    inject(&conn, root, x, y, button, detents).map_err(io::Error::other)?;
    Ok(())
}

fn warp(conn: &RustConnection, root: Window, x: i16, y: i16) -> Result<(), ReplyError> {
    let moved = conn.warp_pointer(NONE, root, 0, 0, 0, 0, x, y)?;
    // Confinement can silently clip a warp. Never scroll at a different point.
    let actual = conn.query_pointer(root)?.reply()?;
    moved.check()?;
    if !actual.same_screen || (actual.root_x, actual.root_y) != (x, y) {
        return Err(io::Error::other("X11 pointer did not reach requested position").into());
    }
    Ok(())
}

fn inject(
    conn: &RustConnection,
    root: Window,
    x: i16,
    y: i16,
    button: u8,
    detents: u32,
) -> Result<(), ReplyError> {
    let prior = conn.query_pointer(root)?.reply()?;
    let mut events = Vec::with_capacity(2 * detents as usize);
    let queued = (|| -> Result<(), ReplyError> {
        warp(conn, root, x, y)?;
        for _ in 0..detents {
            for kind in [BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT] {
                events.push(xtest::fake_input(
                    conn,
                    kind,
                    button,
                    CURRENT_TIME,
                    NONE,
                    0,
                    0,
                    0,
                )?);
            }
        }
        Ok(())
    })();
    // Always attempt restoration, including on a failed warp or send. Queue it
    // before checking the pairs so no round trip holds a wheel button down.
    let restored = warp(conn, prior.root, prior.root_x, prior.root_y);
    queued?;
    restored?;
    for event in events {
        event.check()?;
    }
    Ok(())
}

#[test]
fn x11_wheel_delivers_pairs_and_restores_the_pointer() -> Result<(), Box<dyn std::error::Error>> {
    use crate::scroll_wheel;
    use x11rb::protocol::Event;

    let Ok((conn, screen, outputs)) = x11() else {
        return Ok(());
    };
    let Some(output) = outputs.first() else {
        return Ok(());
    };
    if !xtest::get_version(&conn, 2, 2).is_ok_and(|query| query.reply().is_ok()) {
        for delta in [0, 120] {
            assert!(matches!(
                scroll_wheel(output.bounds.origin, delta),
                Err(CaptureError::Unavailable(Availability::Unsupported))
            ));
        }
        return Ok(());
    }
    let root = conn.setup().roots[screen].root;
    // Only inject while this test exclusively receives pointer events. The
    // private connection also releases the grab on early return or panic.
    let grab = conn
        .grab_pointer(
            false,
            root,
            EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
            NONE,
            NONE,
            CURRENT_TIME,
        )?
        .reply()?;
    if grab.status != GrabStatus::SUCCESS {
        return Ok(());
    }
    let position = || -> Result<_, ReplyError> {
        let p = conn.query_pointer(root)?.reply()?;
        Ok((p.root, p.root_x, p.root_y))
    };
    let original = position()?;
    let point = output.bounds.origin;
    scroll_wheel(point, 0).unwrap();
    assert_eq!(position()?, original);
    scroll_wheel(point, 1).unwrap();
    scroll_wheel(point, -240).unwrap();
    let restored = position()?;
    conn.ungrab_pointer(CURRENT_TIME)?.check()?;
    assert_eq!(restored, original);
    let mut buttons = Vec::new();
    while let Some(event) = conn.poll_for_event()? {
        let e = match event {
            Event::ButtonPress(e) | Event::ButtonRelease(e) => e,
            _ => continue,
        };
        assert_eq!(
            (i32::from(e.root_x), i32::from(e.root_y)),
            (point.x, point.y)
        );
        buttons.push((e.response_type, e.detail));
    }
    let expected: Vec<_> = [4, 5, 5]
        .into_iter()
        .flat_map(|button| [(BUTTON_PRESS_EVENT, button), (BUTTON_RELEASE_EVENT, button)])
        .collect();
    assert_eq!(buttons, expected);
    Ok(())
}
