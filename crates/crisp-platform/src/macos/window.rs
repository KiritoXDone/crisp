use super::*;
use block2::{Block, StackBlock};
use std::{cell::RefCell, ffi::c_char};

type Visit<'a> = Block<dyn Fn(u32, u32, *const c_char, *const c_char, f64, f64, f64, f64) + 'a>;

unsafe extern "C" {
    fn crisp_windows(visit: &Visit<'_>) -> bool;
}

pub(super) fn enumerate(displays: &[Display]) -> io::Result<Vec<WindowInfo>> {
    let origins = pixel_origins(displays)?;
    let windows = RefCell::new(Vec::new());
    let visit = StackBlock::new(|id: u32, pid, owner, title, x, y, w, h| {
        let Some(bounds) = physical_bounds(displays, &origins, x, y, w, h) else {
            return;
        };
        // SAFETY: Quartz's visitor supplies non-null UTF-8 strings for this call.
        let copy = |s| unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned();
        windows.borrow_mut().push(WindowInfo {
            id: id.into(),
            pid,
            owner_name: copy(owner),
            title: copy(title),
            bounds,
            layer: 0,
            is_on_screen: true,
        });
    });
    // SAFETY: The Objective-C visitor is synchronous and never escapes this scope.
    if !unsafe { crisp_windows(&visit) } {
        return Err(io::Error::other("Quartz window enumeration failed"));
    }
    Ok(windows.into_inner())
}

// A spanning window has one bounding box. Use the screen with the greatest
// logical overlap, retaining the full window and the descriptor's signed origin.
fn physical_bounds(
    displays: &[Display],
    origins: &[PointI32],
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Option<RectI32> {
    let (right, bottom) = (x + w, y + h);
    if w <= 0. || h <= 0. || ![x, y, right, bottom].into_iter().all(f64::is_finite) {
        return None;
    }
    let mut best = None;
    let mut area = 0.;
    for (d, origin) in displays.iter().zip(origins) {
        let (left, top) = (f64::from(d.x), f64::from(d.y));
        let dx = right.min(left + f64::from(d.points)) - x.max(left);
        let dy = bottom.min(top + f64::from(d.height_points)) - y.max(top);
        if dx > 0. && dy > 0. && dx * dy > area {
            area = dx * dy;
            best = Some((d, origin));
        }
    }
    let (d, origin) = best?;
    let px = |v: f64| {
        f64::from(origin.x) + (v - f64::from(d.x)) * f64::from(d.width) / f64::from(d.points)
    };
    let py = |v: f64| {
        f64::from(origin.y)
            + (v - f64::from(d.y)) * f64::from(d.height) / f64::from(d.height_points)
    };
    let edge = |v: f64| {
        (i32::MIN as f64..=i32::MAX as f64)
            .contains(&v)
            .then_some(v as i32)
    };
    let x = edge(px(x).floor())?;
    let y = edge(py(y).floor())?;
    let right = edge(px(right).ceil())?;
    let bottom = edge(py(bottom).ceil())?;
    (x < right && y < bottom).then(|| RectI32 {
        origin: PointI32 { x, y },
        size: SizeU32 {
            width: right.abs_diff(x),
            height: bottom.abs_diff(y),
        },
    })
}

#[test]
fn mixed_dpi_matches_by_area_and_rounds_outward() {
    let screens = [
        Display {
            x: 0,
            points: 100,
            height_points: 100,
            width: 100,
            height: 100,
            ..Display::default()
        },
        Display {
            x: -100,
            y: -25,
            points: 100,
            height_points: 100,
            width: 200,
            height: 200,
            ..Display::default()
        },
    ];
    let origins = pixel_origins(&screens).unwrap();
    let bounds = physical_bounds(&screens, &origins, -75.25, -20., 80., 50.).unwrap();
    assert_eq!(bounds.origin, PointI32 { x: -151, y: -40 });
    assert_eq!(bounds.end().unwrap(), PointI32 { x: 10, y: 60 });
    let bounds = physical_bounds(&screens, &origins, -5., 0., 80., 50.).unwrap();
    assert_eq!(bounds.origin.x, -5);
    assert_eq!(bounds.size.width, 80);
    for width in [0., -1., f64::NAN, f64::INFINITY, 1e20] {
        assert!(physical_bounds(&screens, &origins, 1., 1., width, 20.).is_none());
    }
    assert!(physical_bounds(&screens, &origins, -200., 0., 10., 10.).is_none());
}

unsafe extern "C" {
    fn crisp_ax_elements(
        x: f64,
        y: f64,
        seconds: f64,
        window: u32,
        matches: &Block<dyn Fn(f64, f64, f64, f64) -> i32 + '_>,
        visit: &Block<dyn Fn(f64, f64, f64, f64) + '_>,
    );
}

pub(crate) fn elements(
    point: PointI32,
    timeout: std::time::Duration,
    target: Option<(u64, RectI32)>,
) -> Vec<RectI32> {
    let Ok(window) = u32::try_from(target.map_or(0, |t| t.0)) else {
        return Vec::new();
    };
    let start = std::time::Instant::now();
    let Ok(displays) = quartz_displays() else {
        return Vec::new();
    };
    let Ok((display, origin, x, y)) = quartz_hit(&displays, point) else {
        return Vec::new();
    };
    let Ok(origins) = pixel_origins(&displays) else {
        return Vec::new();
    };
    // Compare with the same largest-overlap conversion as WindowInfo.
    let matches = StackBlock::new(|left, top, width, height| {
        i32::from(target.is_none_or(|(_, frozen)| {
            physical_bounds(&displays, &origins, left, top, width, height) == Some(frozen)
        }))
    });
    // Use the cursor's display in both directions. A spanning ancestor
    // can have most of its area on a screen with a different scale.
    let display = std::slice::from_ref(display);
    let rects = RefCell::new(Vec::new());
    let visit = StackBlock::new(|left, top, width, height| {
        if let Some(rect) = physical_bounds(display, &[origin], left, top, width, height) {
            rects.borrow_mut().push(rect);
        }
    });
    let remaining = timeout.saturating_sub(start.elapsed()).as_secs_f64();
    // SAFETY: The native walk calls the borrowed block synchronously with scalar coordinates only.
    unsafe { crisp_ax_elements(x, y, remaining, window, &matches, &visit) };
    rects.into_inner()
}

#[test]
fn ax_ancestors_crossing_a_seam_keep_the_hit_displays_scale() {
    let normal = Display {
        points: 100,
        height_points: 100,
        width: 100,
        height: 100,
        ..Default::default()
    };
    let screens = [
        normal,
        Display {
            x: -100,
            width: 200,
            height: 200,
            ..normal
        },
    ];
    let cursor = PointI32 { x: -7, y: 15 };
    let (hit, origin, x, y) = quartz_hit(&screens, cursor).unwrap();
    assert_eq!((x, y), (-3.5, 7.5));
    let ancestor =
        physical_bounds(std::slice::from_ref(hit), &[origin], -5., 0., 85., 10.).unwrap();
    assert!(ancestor.contains(cursor));
}
