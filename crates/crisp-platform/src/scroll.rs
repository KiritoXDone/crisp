use crate::CaptureError;
use crisp_core::PointI32;

/// Scroll vertically at a physical desktop pixel. Positive is up.
/// The delta is in pixels on macOS (at most 4096) and wheel units on Windows
/// and X11 (120 per detent, at most ten detents). Zero never injects input.
pub fn scroll_wheel(point: PointI32, delta_y: i32) -> Result<(), CaptureError> {
    #[cfg(target_os = "macos")]
    {
        use crate::{Availability, accessibility_availability};
        let access = accessibility_availability();
        if access != Availability::Available {
            return Err(CaptureError::Unavailable(access));
        }
        if delta_y == 0 {
            return Ok(());
        }
        let (x, y) = crate::macos::quartz_point(point)?;
        unsafe extern "C" {
            fn crisp_scroll_wheel(x: f64, y: f64, delta: i32) -> i32;
        }
        // SAFETY: Only finite, on-display coordinates and a bounded delta
        // cross this synchronous call. The adapter rechecks AX before posting.
        match unsafe { crisp_scroll_wheel(x, y, delta_y.clamp(-4096, 4096)) } {
            1 => Ok(()),
            0 => Err(CaptureError::Unavailable(Availability::NeedsPermission)),
            _ => Err(std::io::Error::other("could not create scroll event").into()),
        }
    }
    #[cfg(windows)]
    {
        if delta_y == 0 {
            return Ok(());
        }
        crate::windows::with_physical_pixels(|| send_wheel(point, delta_y))?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        use crate::Availability;
        if crate::linux::is_wayland() {
            return Err(CaptureError::Unavailable(
                Availability::NeedsCompositorIntegration,
            ));
        }
        let Some((button, detents)) = x11_wheel(delta_y) else {
            return Ok(());
        };
        crate::linux::scroll::send(point, button, detents)
    }
}

#[cfg(any(target_os = "linux", test))]
fn x11_wheel(delta: i32) -> Option<(u8, u32)> {
    let button = match delta {
        0 => return None,
        1.. => 4,
        _ => 5,
    };
    Some((button, (delta.unsigned_abs() / 120).clamp(1, 10)))
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn x11_point(
    point: PointI32,
    mut outputs: impl Iterator<Item = crisp_core::RectI32>,
) -> std::io::Result<(i16, i16)> {
    let invalid = std::io::ErrorKind::InvalidInput;
    if !outputs.any(|bounds| bounds.contains(point)) {
        return Err(invalid.into());
    }
    Ok((
        point.x.try_into().map_err(|_| invalid)?,
        point.y.try_into().map_err(|_| invalid)?,
    ))
}

#[cfg(any(windows, test))]
fn absolute_pixel(pixel: i32, origin: i32, extent: i32) -> std::io::Result<i32> {
    let offset = i64::from(pixel) - i64::from(origin);
    if !(1..=65536).contains(&extent) || !(0..i64::from(extent)).contains(&offset) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    // Round up to the first 16-bit coordinate that maps back to this pixel.
    Ok((offset as u64 * 65536).div_ceil(extent as u64) as i32)
}

#[cfg(windows)]
fn send_wheel(point: PointI32, delta: i32) -> std::io::Result<()> {
    use std::io;
    use windows_sys::Win32::{
        Foundation::POINT,
        Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromPoint},
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    };
    let target = POINT {
        x: point.x,
        y: point.y,
    };
    let mut prior = POINT::default();
    // SAFETY: These desktop queries take values or a writable POINT. The
    // calling thread uses physical coordinates throughout this operation.
    let (left, top, width, height) = unsafe {
        if MonitorFromPoint(target, MONITOR_DEFAULTTONULL).is_null() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if GetCursorPos(&mut prior) == 0 {
            return Err(io::Error::last_os_error());
        }
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let mouse = |mi| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi },
    };
    let movement = |p: POINT| -> io::Result<INPUT> {
        Ok(mouse(MOUSEINPUT {
            dx: absolute_pixel(p.x, left, width)?,
            dy: absolute_pixel(p.y, top, height)?,
            dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            ..Default::default()
        }))
    };
    let limit = 10 * WHEEL_DELTA as i32;
    let wheel = mouse(MOUSEINPUT {
        mouseData: delta.clamp(-limit, limit) as u32,
        dwFlags: MOUSEEVENTF_WHEEL,
        ..Default::default()
    });
    // Submit move, wheel and restoration in one batch so they cannot interleave.
    let events = [movement(target)?, wheel, movement(prior)?];
    // SAFETY: Each INPUT has the mouse tag, initialized union member and exact ABI size.
    let sent = unsafe {
        SendInput(
            events.len() as u32,
            events.as_ptr(),
            size_of::<INPUT>() as i32,
        )
    };
    if sent != events.len() as u32 {
        return Err(io::Error::other(
            "SendInput did not deliver the full wheel sequence",
        ));
    }
    Ok(())
}

#[test]
fn virtual_desktop_coordinates_round_trip() {
    for width in [1, 1920, 5120, 60000, 65536] {
        for x in 0..width {
            let absolute = absolute_pixel(x - 5120, -5120, width).unwrap();
            assert_eq!(i64::from(absolute) * i64::from(width) / 65536, i64::from(x));
        }
    }
    assert!(absolute_pixel(i32::MAX, i32::MIN, 1920).is_err());
    assert!(absolute_pixel(0, 0, 0).is_err());
}

#[test]
fn x11_detents_are_directional_bounded_and_overflow_safe() {
    assert_eq!(x11_wheel(0), None);
    for (delta, count) in [
        (1, 1),
        (119, 1),
        (120, 1),
        (239, 1),
        (240, 2),
        (1199, 9),
        (1200, 10),
        (i32::MAX, 10),
    ] {
        assert_eq!(x11_wheel(delta), Some((4, count)));
        assert_eq!(x11_wheel(-delta), Some((5, count)));
    }
    assert_eq!(x11_wheel(i32::MIN), Some((5, 10)));
}

#[test]
fn x11_warp_rejects_gaps_edges_and_unrepresentable_coordinates() {
    use crisp_core::{RectI32, SizeU32};
    let screen = |x, y| RectI32 {
        origin: PointI32 { x, y },
        size: SizeU32 {
            width: 100,
            height: 60,
        },
    };
    let outputs = [screen(0, 0), screen(120, 20), screen(32767, 32767)];
    let check = |x, y| x11_point(PointI32 { x, y }, outputs.into_iter());
    assert_eq!(check(0, 0).unwrap(), (0, 0));
    assert_eq!(check(219, 79).unwrap(), (219, 79));
    assert_eq!(check(32767, 32767).unwrap(), (32767, 32767));
    for (x, y) in [
        (-1, 0),
        (0, 60),
        (100, 25),
        (120, 19),
        (220, 20),
        (32768, 32767),
        (32767, 32768),
    ] {
        assert_eq!(
            check(x, y).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
    }
    assert!(x11_point(PointI32::default(), std::iter::empty()).is_err());
}
