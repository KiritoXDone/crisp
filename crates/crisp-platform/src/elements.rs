//! Bounded, best-effort hit testing. A provider may be another, hung process.
use crisp_core::{PointI32, RectI32};
use std::time::Duration;

#[cfg(any(target_os = "macos", windows, test))]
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
/// request accessibility permission. Linux uses window and pixel detection.
#[cfg(target_os = "linux")]
pub fn ui_elements_at_point(_: PointI32, _: Duration) -> Vec<RectI32> {
    Vec::new()
}

#[cfg(any(target_os = "macos", windows))]
pub fn ui_elements_at_point(point: PointI32, timeout: Duration) -> Vec<RectI32> {
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            mpsc,
        },
        time::Instant,
    };
    static BUSY: AtomicBool = AtomicBool::new(false);
    let start = Instant::now();
    if timeout.is_zero() {
        return Vec::new();
    }
    #[cfg(target_os = "macos")]
    if crate::accessibility_availability() != crate::Availability::Available {
        return Vec::new();
    }
    #[cfg(windows)]
    let fallback = || crate::windows::elements::windows_at(point, start, timeout);
    #[cfg(target_os = "macos")]
    let fallback = Vec::new;

    // Limit timed-out calls to one outstanding provider thread, even when
    // the caller probes continuously during a drag.
    if !BUSY.swap(true, Ordering::AcqRel) {
        let (send, receive) = mpsc::sync_channel(1);
        let worker = std::thread::Builder::new()
            .name("element-probe".into())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                let rects =
                    crate::macos::window::elements(point, timeout.saturating_sub(start.elapsed()));
                #[cfg(windows)]
                let rects = crate::windows::elements::automation(point, start, timeout);
                BUSY.store(false, Ordering::Release);
                let _ = send.send(normalize(point, rects));
            });
        if worker.is_err() {
            BUSY.store(false, Ordering::Release);
        } else if let Ok(rects) = receive.recv_timeout(timeout.saturating_sub(start.elapsed()))
            && !rects.is_empty()
        {
            return rects;
        }
    }
    normalize(point, fallback())
}

#[cfg(test)]
mod tests {
    use super::*;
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
