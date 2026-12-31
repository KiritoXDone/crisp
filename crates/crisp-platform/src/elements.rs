//! Bounded, best-effort hit testing. A provider may be another, hung process.
use crisp_core::{PointI32, RectI32};
use std::time::Duration;

fn normalize(point: PointI32, mut rects: Vec<RectI32>) -> Vec<RectI32> {
    rects.retain(|r| r.contains(point));
    rects.sort_unstable_by_key(|r| {
        (
            u64::from(r.size.width) * u64::from(r.size.height),
            r.origin.x,
            r.origin.y,
            r.size.width,
        )
    });
    rects.dedup();
    rects.truncate(16);
    rects
}

/// Physical desktop rectangles containing the cursor, smallest first. Never
/// request accessibility permission. Missing providers leave pixel and window
/// candidates intact.
pub fn ui_elements_at_point(point: PointI32, timeout: Duration) -> Vec<RectI32> {
    probe(point, timeout, None)
}

/// Probe the frozen top-level window in physical desktop coordinates.
/// Without a target, macOS and Windows must not hit-test the editor overlay.
pub fn ui_elements_in_window(
    point: PointI32,
    timeout: Duration,
    target: Option<(u64, RectI32)>,
) -> Vec<RectI32> {
    #[cfg(target_os = "linux")]
    {
        probe(point, timeout, target)
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        let Some((id, bounds)) = target else {
            return Vec::new();
        };
        if id == 0 || !bounds.contains(point) {
            return Vec::new();
        }
        let mut rects = probe(point, timeout, target);
        // The window itself is already a separate capture candidate.
        rects.retain(|&r| nested(bounds, r));
        rects
    }
}

#[cfg(any(target_os = "macos", windows))]
fn nested(window: RectI32, control: RectI32) -> bool {
    control != window && window.intersection(control) == Some(control)
}

fn probe(point: PointI32, timeout: Duration, target: Option<(u64, RectI32)>) -> Vec<RectI32> {
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Instant,
    };
    // Limit timed-out calls to one outstanding provider thread, even when
    // the caller probes continuously during a drag.
    static BUSY: AtomicBool = AtomicBool::new(false);
    let start = Instant::now();
    if timeout.is_zero() || BUSY.swap(true, Ordering::AcqRel) {
        return Vec::new();
    }
    let (send, receive) = mpsc::sync_channel(2);
    let worker = std::thread::Builder::new()
        .name("element-probe".into())
        .spawn(move || {
            #[cfg(target_os = "macos")]
            let rects = crate::macos::window::elements(
                point,
                timeout.saturating_sub(start.elapsed()),
                target,
            );
            #[cfg(windows)]
            let rects = crate::windows::elements::elements(point, start, timeout, target, &send);
            #[cfg(target_os = "linux")]
            let rects = crate::linux::atspi::elements(point, start, timeout, target);
            BUSY.store(false, Ordering::Release);
            let _ = send.send(rects);
        });
    if worker.is_err() {
        BUSY.store(false, Ordering::Release);
        return Vec::new();
    }
    // Windows can publish a validated child HWND path before entering COM.
    let mut result = Vec::new();
    while let Ok(rects) = receive.recv_timeout(timeout.saturating_sub(start.elapsed())) {
        result = rects;
    }
    normalize(point, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn frozen_window_rejects_missing_targets_and_unrelated_frames() {
        let rect = |x, width| RectI32 {
            origin: PointI32 { x, y: -5 },
            size: crisp_core::SizeU32 { width, height: 10 },
        };
        let window = rect(-10, 20);
        for target in [None, Some((0, window)), Some((1, rect(-10, 10)))] {
            assert!(
                ui_elements_in_window(PointI32::default(), Duration::from_millis(50), target)
                    .is_empty()
            );
        }
        assert!(nested(window, rect(-2, 12)));
        for invalid in [window, rect(-11, 13), rect(0, 11), rect(1, u32::MAX)] {
            assert!(!nested(window, invalid));
        }
    }

    #[test]
    fn rejects_empty_off_point_and_overflowing_rectangles_and_bounds_ancestors() {
        let point = PointI32 { x: 2, y: 2 };
        let rect = |width| RectI32 {
            origin: PointI32 { x: 1, y: 1 },
            size: crisp_core::SizeU32 { width, height: 2 },
        };
        let input = (0..30)
            .rev()
            .chain([0, 1, 3, 5, u32::MAX])
            .map(rect)
            .collect();
        assert_eq!(
            normalize(point, input),
            (2..18).map(rect).collect::<Vec<_>>()
        );
    }

    #[test]
    fn zero_budget_never_calls_a_provider() {
        assert!(
            ui_elements_at_point(
                PointI32 {
                    x: i32::MIN,
                    y: i32::MAX
                },
                Duration::ZERO
            )
            .is_empty()
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn untrusted_process_skips_ax_without_prompting() {
        if crate::accessibility_availability() == crate::Availability::NeedsPermission {
            assert!(ui_elements_at_point(PointI32::default(), Duration::from_millis(5)).is_empty());
        }
        assert!(!include_str!("macos/elements.m").contains("AXIsProcessTrustedWithOptions"));
    }
}
