#![forbid(unsafe_code)]

use crisp_capture::{
    BgraFrame, Candidate, CaptureSession, Detection, Direction, Monitor, detect_edge_box,
};
use crisp_core::{ColorSpaceRef, PointI32, Rational, RectI32, SizeU32};
use std::time::{Duration, Instant};

fn point(x: i32, y: i32) -> PointI32 {
    PointI32 { x, y }
}

fn rect(x: i32, y: i32, width: u32, height: u32) -> RectI32 {
    RectI32 {
        origin: point(x, y),
        size: SizeU32 { width, height },
    }
}

fn candidate(source: Detection, bounds: RectI32) -> Candidate {
    Candidate { source, bounds }
}

const TIMEOUT: Duration = Duration::from_millis(50);

fn session() -> CaptureSession {
    CaptureSession::new(
        vec![
            Monitor {
                bounds: rect(-1920, -300, 1920, 1080),
                scale: Rational::ONE,
                color_space: ColorSpaceRef::Srgb,
            },
            Monitor {
                bounds: rect(0, 0, 5120, 2880),
                scale: Rational::new(2, 1).unwrap(),
                color_space: ColorSpaceRef::DisplayP3,
            },
        ],
        TIMEOUT,
    )
    .unwrap()
}

#[test]
fn ranked_detection_ignores_stale_and_late_results() {
    let mut s = session();
    let now = Instant::now();
    let cursor = point(-20, 37);
    let stale = s.begin_detection(cursor, now).unwrap();
    assert_eq!(
        s.candidate(),
        Some(candidate(Detection::Display, s.monitors()[0].bounds))
    );
    assert_eq!(s.begin_detection(point(-20, 800), now), None);
    assert_eq!(s.selection(), None);
    let id = s.begin_detection(cursor, now).unwrap();
    let window = candidate(Detection::Window, rect(-300, -90, 310, 400));
    let ax = candidate(Detection::Accessibility, rect(-91, 0, 123, 80));
    let edge = candidate(Detection::ImageEdge, rect(-23, 36, 10, 8));
    assert!(!s.offer(stale, edge, now));
    assert!(!s.offer(
        id,
        candidate(Detection::ImageEdge, rect(-30, 0, 10, 60)),
        now
    ));
    assert!(s.offer(id, window, now));
    assert!(!s.offer(id, ax, now + TIMEOUT + Duration::from_nanos(1)));
    assert_eq!(s.candidate(), Some(window));
    assert!(s.offer(id, ax, now + TIMEOUT));
    assert!(!s.offer(
        id,
        candidate(Detection::Window, rect(-20, 37, 1, 1)),
        now + TIMEOUT
    ));
    assert!(s.offer(id, edge, now + TIMEOUT * 2));
    assert!(!s.offer(id, ax, now));
    assert_eq!(s.candidate(), Some(edge));
}

#[test]
fn tightest_then_geometric_tie_breaks_are_independent_of_arrival_order() {
    let now = Instant::now();
    let options = [
        rect(-63, 0, 100, 100),
        rect(-55, 6, 40, 20),
        rect(-56, 5, 40, 20),
        rect(-57, 5, 40, 20),
    ];
    for reverse in [false, true] {
        let mut s = session();
        let id = s.begin_detection(point(-20, 10), now).unwrap();
        for i in 0..4 {
            let bounds = options[if reverse { 3 - i } else { i }];
            s.offer(id, candidate(Detection::Window, bounds), now);
        }
        assert_eq!(s.selection(), Some(options[3]));
        assert_eq!(
            &s.candidates()[..4],
            &[3, 2, 1, 0].map(|i| candidate(Detection::Window, options[i]))
        );
    }
}

#[test]
fn stack_orders_by_area_but_auto_selects_by_source_and_deduplicates_after_clipping() {
    let now = Instant::now();
    let mut s = session();
    let id = s.begin_detection(point(-1915, -295), now).unwrap();
    let display = s.candidate().unwrap();
    let window = candidate(Detection::Window, rect(-1930, -301, 40, 21));
    let clipped = candidate(Detection::Accessibility, rect(-1920, -300, 30, 20));
    let peer = candidate(Detection::Window, rect(-1920, -299, 20, 30));
    let edge = candidate(Detection::ImageEdge, rect(-1920, -300, 40, 40));
    assert!(s.offer(id, window, now));
    assert!(s.offer(id, clipped, now + TIMEOUT));
    assert!(!s.offer(id, window, now));
    assert!(s.offer(id, edge, now));
    assert!(!s.offer(id, peer, now));
    assert!(!s.offer(id, edge, now));
    assert_eq!(s.candidates(), &[clipped, peer, edge, display]);
    assert_eq!(s.active_candidate_index(), Some(2));
    assert_eq!(s.candidate(), Some(edge));
    assert_eq!(s.cycle_candidate(false), Some(peer));
    let upgraded = candidate(Detection::ImageEdge, peer.bounds);
    assert!(s.offer(id, upgraded, now));
    assert_eq!(s.candidates(), &[upgraded, clipped, edge, display]);
    assert_eq!(s.active_candidate_index(), Some(0));
    assert_eq!(s.candidate(), Some(upgraded));
}

#[test]
fn tab_both_ways_wraps_and_locks_parent_despite_late_child() {
    let now = Instant::now();
    let mut s = session();
    assert_eq!(s.cycle_candidate(true), None);
    assert_eq!(s.lock_hover(), None);
    let id = s.begin_detection(point(100, 100), now).unwrap();
    let display = s.candidate().unwrap();
    let window = candidate(Detection::Window, rect(20, 10, 500, 350));
    let card = candidate(Detection::Accessibility, rect(50, 60, 200, 150));
    let button = candidate(Detection::ImageEdge, rect(70, 80, 80, 40));
    let child = candidate(Detection::ImageEdge, rect(90, 90, 25, 25));
    assert!(s.offer(id, button, now));
    assert!(!s.offer(id, card, now));
    assert!(!s.offer(id, window, now));
    assert_eq!(s.candidates(), &[button, card, window, display]);
    assert_eq!(s.cycle_candidate(false), Some(display));
    assert_eq!(s.cycle_candidate(true), Some(button));
    assert_eq!(s.cycle_candidate(true), Some(card));
    assert!(!s.offer(id, child, now + TIMEOUT * 2));
    assert_eq!(s.candidates(), &[child, button, card, window, display]);
    assert_eq!(s.active_candidate_index(), Some(2));
    assert_eq!(s.selection(), Some(card.bounds));
    assert_eq!(s.lock_hover(), Some(card.bounds));
    assert!(s.candidates().is_empty());
    assert_eq!(s.active_candidate_index(), None);
    assert_eq!(s.cycle_candidate(false), None);
    assert_eq!(s.lock_hover(), None);
    assert!(!s.offer(id, button, now));
    assert_eq!(s.begin_detection(point(0, 0), now), None);
    assert_eq!(s.selection(), Some(card.bounds));
}

#[test]
fn fresh_hover_resets_manual_choice_and_only_retains_valid_results() {
    let now = Instant::now();
    let mut s = session();
    let cursor = point(25, 20);
    let old = s.begin_detection(cursor, now).unwrap();
    let display = s.candidate().unwrap();
    let window = candidate(Detection::Window, rect(0, 0, 80, 90));
    assert_eq!(s.cycle_candidate(true), Some(display));
    assert!(!s.offer(old, window, now));
    assert_eq!(s.candidate(), Some(display));
    let id = s.begin_detection(cursor, now).unwrap();
    let ax = candidate(Detection::Accessibility, rect(10, 10, 40, 20));
    assert!(!s.offer(old, ax, now));
    assert!(!s.offer(id, ax, now + TIMEOUT * 2));
    assert!(!s.offer(id, ax, now - TIMEOUT));
    assert!(!s.offer(id, candidate(Detection::ImageEdge, rect(0, 0, 25, 20)), now));
    assert!(!s.offer(id, candidate(Detection::Display, ax.bounds), now));
    assert_eq!(s.candidates(), &[display]);
    assert!(s.offer(id, window, now));
    assert_eq!(s.candidate(), Some(window));
    s.begin_drag(cursor, None).unwrap();
    assert!(s.candidates().is_empty());
    assert_eq!(s.active_candidate_index(), None);
    assert_eq!(s.cycle_candidate(true), None);
    assert_eq!(s.lock_hover(), None);
}

#[test]
fn drag_lock_survives_mouse_up_signed_desktop_clamps_both_corners() {
    let mut s = session();
    assert_eq!(s.desktop(), rect(-1920, -300, 7040, 3180));
    let now = Instant::now();
    let id = s.begin_detection(point(5, 5), now).unwrap();
    let edge = candidate(Detection::ImageEdge, rect(0, 0, 20, 30));
    assert_eq!(
        s.begin_drag(point(i32::MAX, i32::MAX), None),
        Some(rect(5119, 2879, 1, 1))
    );
    assert!(!s.offer(id, edge, now));
    assert_eq!(s.drag_to(point(i32::MIN, i32::MIN)), Some(s.desktop()));
    s.end_drag();
    assert_eq!(s.begin_detection(point(5, 5), now), None);
    assert!(!s.offer(id, edge, now));
    assert_eq!(s.drag_to(point(5, 5)), None);
    assert_eq!(s.selection(), Some(s.desktop()));
}

#[test]
fn nudging_clips_and_locks_even_if_first_step_hits_an_edge() {
    let mut s = session();
    let now = Instant::now();
    let id = s.begin_detection(point(-1919, -295), now).unwrap();
    assert!(s.offer(
        id,
        candidate(Detection::Window, rect(-1930, -301, 30, 31)),
        now
    ));
    assert_eq!(
        s.nudge(Direction::Left, false),
        Some(rect(-1920, -300, 20, 30))
    );
    assert!(!s.offer(
        id,
        candidate(Detection::ImageEdge, rect(-1920, -300, 8, 8)),
        now
    ));
    assert_eq!(
        s.nudge(Direction::Right, true).unwrap().origin,
        point(-1910, -300)
    );
    assert_eq!(
        s.nudge(Direction::Down, false).unwrap().origin,
        point(-1910, -299)
    );
    assert_eq!(
        s.nudge(Direction::Up, true).unwrap().origin,
        point(-1910, -300)
    );
    assert_eq!(
        s.nudge(Direction::Left, false).unwrap().origin,
        point(-1911, -300)
    );
}

#[test]
fn aspect_is_exact_at_edges_and_across_monitors() {
    let mut s = session();
    assert_eq!(
        s.begin_drag(point(30, 30), Rational::new(32, 18)),
        Some(rect(30, 30, 16, 9))
    );
    assert_eq!(s.drag_to(point(-130, -80)), Some(rect(-129, -59, 160, 90)));
    assert_eq!(
        s.begin_drag(point(5119, 2879), Rational::new(4, 3)),
        Some(rect(5116, 2877, 4, 3))
    );
    assert_eq!(
        s.drag_to(point(-9999, -9999)),
        Some(rect(880, -300, 4240, 3180))
    );
    assert!(
        s.begin_drag(point(0, 0), Rational::new(u32::MAX, 1))
            .is_none()
    );
}

#[test]
fn topology_overflow_and_empty_monitors_are_invalid() {
    assert!(CaptureSession::new(vec![], TIMEOUT).is_none());
    for bounds in [rect(0, 0, 1, 0), rect(1, 1, u32::MAX, 1)] {
        let monitor = Monitor {
            bounds,
            ..session().monitors()[0]
        };
        assert!(CaptureSession::new(vec![monitor], TIMEOUT).is_none());
    }
    let desktop = rect(i32::MIN, i32::MIN, u32::MAX, u32::MAX);
    let monitor = Monitor {
        bounds: desktop,
        ..session().monitors()[0]
    };
    let mut s = CaptureSession::new(vec![monitor], TIMEOUT).unwrap();
    s.begin_drag(desktop.origin, None).unwrap();
    assert_eq!(s.drag_to(point(i32::MAX, i32::MAX)), Some(desktop));
}

#[test]
fn local_edge_detection_maps_to_signed_desktop_and_requires_four_supported_sides() {
    let origin = point(-411, -150);
    let cursor = point(-394, -136);
    let size = SizeU32 {
        width: 40,
        height: 32,
    };
    let mut pixels = vec![0; 167 * 32];
    let detect =
        |pixels: &[u8]| detect_edge_box(BgraFrame::new(size, 167, pixels).unwrap(), origin, cursor);
    assert_eq!(detect(&pixels), None);
    for y in 4..25 {
        pixels[167 * y + 8 * 4..167 * y + 30 * 4].fill(240);
    }
    let edge = detect(&pixels).unwrap();
    assert_eq!(
        edge,
        candidate(Detection::ImageEdge, rect(-403, -146, 22, 21))
    );
    let mut s = session();
    let now = Instant::now();
    let id = s.begin_detection(cursor, now).unwrap();
    assert!(s.offer(id, edge, now));
    for y in 4..25 {
        if y != 14 {
            pixels[167 * y..167 * y + 8 * 4].fill(240);
        }
    }
    assert_eq!(detect(&pixels), None);
}
