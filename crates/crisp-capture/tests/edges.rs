#![forbid(unsafe_code)]

use crisp_capture::{BgraFrame, Candidate, Detection, detect_edge_box, detect_edge_boxes};
use crisp_core::{PointI32, RectI32, SizeU32};
use memmap2::MmapMut;
use std::{
    hint::black_box,
    time::{Duration, Instant},
};

const fn point(x: i32, y: i32) -> PointI32 {
    PointI32 { x, y }
}

const fn rect(x: i32, y: i32, width: u32, height: u32) -> RectI32 {
    RectI32 {
        origin: point(x, y),
        size: SizeU32 { width, height },
    }
}

fn edge(bounds: RectI32) -> Candidate {
    Candidate {
        source: Detection::ImageEdge,
        bounds,
    }
}

struct Scene {
    size: SizeU32,
    stride: usize,
    pixels: MmapMut,
}

impl Scene {
    fn new(width: u32, height: u32, rgb: u32) -> Self {
        let stride = width as usize * 4;
        let mut scene = Self {
            size: SizeU32 { width, height },
            stride,
            pixels: MmapMut::map_anon(stride * height as usize).unwrap(),
        };
        scene.paint(rect(0, 0, width, height), rgb);
        scene
    }

    fn paint(&mut self, bounds: RectI32, rgb: u32) {
        let color = (rgb | 0xff000000).to_le_bytes();
        let end = bounds.end().unwrap();
        for y in bounds.origin.y..end.y {
            let start = y as usize * self.stride + bounds.origin.x as usize * 4;
            let bytes = bounds.size.width as usize * 4;
            self.pixels[start..start + bytes]
                .as_chunks_mut::<4>()
                .0
                .fill(color);
        }
    }

    fn text(&mut self, x: i32, y: i32, count: i32, ink: u32) {
        for i in 0..count {
            let x = x + i * 9;
            self.paint(rect(x, y, 2, 14), ink);
            self.paint(rect(x + 2, y + 6, 4, 2), ink);
            self.paint(rect(x + 6, y + 3, 1, 11), ink);
        }
    }

    fn frame(&self) -> BgraFrame<'_> {
        BgraFrame::new(self.size, self.stride, &self.pixels).unwrap()
    }

    fn check(&self, cursor: PointI32, expected: &[Candidate]) {
        let frame = self.frame();
        assert_eq!(
            detect_edge_boxes(frame, point(0, 0), cursor),
            expected,
            "{cursor:?}"
        );
        assert_eq!(
            detect_edge_box(frame, point(0, 0), cursor),
            expected.first().copied()
        );
    }
}

#[test]
fn weak_light_and_dark_cards_survive_glyphs_gaps_and_icons() {
    let card = rect(20, 20, 300, 180);
    for (canvas, fill, ink) in [
        (0xf4f5f7, 0xffffff, 0x202124),
        (0x14161b, 0x1e2128, 0xe1e4ea),
    ] {
        let mut scene = Scene::new(360, 240, canvas);
        scene.paint(card, fill);
        // Round the corners, then draw three lines of text and a small solid icon.
        for (row, inset) in [6, 4, 3, 2, 1, 1].into_iter().enumerate() {
            for y in [20 + row as i32, 199 - row as i32] {
                scene.paint(rect(20, y, inset, 1), canvas);
                scene.paint(rect(320 - inset as i32, y, inset, 1), canvas);
            }
        }
        for y in [64, 91, 118] {
            scene.text(52, y, 26, ink);
        }
        scene.paint(rect(33, 90, 16, 16), ink);
        for cursor in [
            point(142, 91),
            point(143, 98),
            point(146, 96),
            point(40, 99),
            point(300, 150),
        ] {
            scene.check(cursor, &[edge(card)]);
        }
    }
}

#[test]
fn opaque_text_background_is_not_a_button_but_a_padded_button_is() {
    // Win32 DrawText paints a 26x16 background over the actual control.
    let mut scene = Scene::new(510, 320, 0x222222);
    let panel = rect(80, 40, 350, 240);
    let text = rect(210, 147, 26, 16);
    scene.paint(panel, 0xffffff);
    scene.paint(text, 0xf5f5f5);
    scene.text(211, 148, 3, 0);
    scene.check(point(223, 155), &[edge(panel)]);
    let button = rect(140, 137, 166, 36);
    scene.paint(button, 0xf5f5f5);
    scene.text(211, 148, 3, 0);
    scene.check(point(223, 155), &[edge(button), edge(panel)]);
}

#[test]
fn tall_repeated_strokes_do_not_hide_the_panel_or_create_a_text_box() {
    let mut scene = Scene::new(480, 320, 0xf4f5f7);
    let panel = rect(36, 38, 396, 224);
    scene.paint(panel, 0xffffff);
    for x in (60..400).step_by(10) {
        scene.paint(rect(x, 100, 3, 20), 0x14161b);
    }
    for cursor in [point(180, 107), point(184, 110), point(301, 100)] {
        scene.check(cursor, &[edge(panel)]);
    }
}

#[test]
fn nested_button_card_and_sidebar_survive_unrelated_controls() {
    let mut scene = Scene::new(640, 480, 0x212529);
    let sidebar = rect(24, 12, 320, 456);
    let card = rect(46, 96, 260, 180);
    let button = rect(64, 202, 120, 36);
    scene.paint(sidebar, 0xf4f5f7);
    scene.paint(card, 0xffffff);
    scene.paint(button, 0x316cc9);
    scene.text(86, 213, 8, 0xffffff);
    scene.paint(rect(212, 202, 74, 36), 0x316cc9);
    scene.paint(rect(64, 120, 215, 1), 0xbbbbbb);
    scene.paint(rect(48, 304, 224, 92), 0xffffff);
    for cursor in [point(104, 220), point(183, 203), point(76, 232)] {
        scene.check(cursor, &[edge(button), edge(card), edge(sidebar)]);
    }
}

#[test]
fn coincident_fills_keep_the_four_innermost_distinct_layers() {
    let mut scene = Scene::new(360, 240, 0x14161b);
    let layers = [
        rect(10, 10, 320, 220),
        rect(30, 30, 280, 180),
        rect(48, 48, 240, 140),
        rect(80, 64, 160, 96),
        rect(90, 80, 80, 40),
    ];
    for (index, layer) in layers.into_iter().enumerate() {
        scene.paint(layer, if index % 2 == 0 { 0xffffff } else { 0xf4f5f7 });
    }
    scene.check(point(109, 92), &[4, 3, 2, 1].map(|i| edge(layers[i])));
}

#[test]
fn outlined_controls_return_interiors_once_and_respect_minimum_size() {
    let mut scene = Scene::new(180, 120, 0xffffff);
    scene.paint(rect(9, 7, 162, 106), 0);
    let card = rect(10, 8, 160, 104);
    scene.paint(card, 0xffffff);
    scene.paint(rect(36, 36, 24, 20), 0x333333);
    let control = rect(38, 38, 20, 16);
    scene.paint(control, 0xffffff);
    scene.check(point(48, 46), &[edge(control), edge(card)]);
    for shape in [
        rect(10, 10, 19, 28),
        rect(10, 10, 80, 15),
        rect(10, 10, 100, 1),
    ] {
        let mut scene = Scene::new(180, 120, 0xffffff);
        scene.paint(shape, 0);
        scene.check(point(18, 10), &[]);
    }
}

#[test]
fn invalid_coordinates_and_alpha_only_changes_do_not_create_boxes() {
    let mut scene = Scene::new(160, 120, 0xffffff);
    for y in 20..100 {
        for x in 20..110 {
            scene.pixels[y * scene.stride + 4 * x + 3] = 0;
        }
    }
    scene.check(point(64, 48), &[]);
    scene.paint(rect(20, 20, 90, 80), 0);
    scene.check(point(-1, 80), &[]);
    scene.check(point(160, 119), &[]);
    assert!(
        detect_edge_boxes(
            scene.frame(),
            point(i32::MAX - 90, 0),
            point(i32::MAX - 20, 60)
        )
        .is_empty()
    );
}

// cargo test --release -p crisp-capture --locked --test edges latency_5k -- --ignored --nocapture
#[test]
#[ignore = "release-mode 5K hover latency measurement"]
fn latency_5k() {
    let mut scene = Scene::new(5120, 2880, 0xe3e6eb);
    let pane = rect(64, 48, 4600, 2660);
    let card = rect(440, 260, 2980, 1840);
    let button = rect(1420, 980, 540, 104);
    scene.paint(pane, 0xf4f5f7);
    scene.paint(card, 0xffffff);
    scene.paint(button, 0x316cc9);
    scene.text(1450, 1023, 48, 0xffffff);
    let expected = [edge(button), edge(card), edge(pane)];
    let frame = scene.frame();
    let mut samples = [Duration::ZERO; 1000];
    for (i, time) in samples.iter_mut().enumerate() {
        let cursor = point(1450 + 9 * (i as i32 % 48), 1023 + (i as i32 % 14));
        let start = Instant::now();
        let blocks = detect_edge_boxes(black_box(frame), point(0, 0), black_box(cursor));
        *time = start.elapsed();
        assert_eq!(blocks, expected, "{cursor:?}");
    }
    samples.sort_unstable();
    println!(
        "5120x2880, 1000 calls, median {:?}, P95 {:?}, P99 {:?}",
        samples[499], samples[949], samples[989]
    );
    assert!(samples[949] < Duration::from_millis(1));
}

#[test]
fn faint_rounded_cards_keep_their_full_extent_near_corners() {
    for scale in [1, 2, 3] {
        let mut scene = Scene::new(240 * scale, 160 * scale, 0xeeeeee);
        let s = scale as i32;
        let card = rect(20 * s, 20 * s, 200 * scale, 120 * scale);
        let radius = 16 * s;
        for row in 0..120 * s {
            let dy = (radius - 1 - row.min(120 * s - 1 - row)).max(0);
            let inset = radius - ((radius * radius - dy * dy) as f64).sqrt() as i32;
            scene.paint(
                rect(
                    20 * s + inset,
                    20 * s + row,
                    (200 * s - 2 * inset) as u32,
                    1,
                ),
                0xf2f2f2,
            );
        }
        for cursor in [
            point(110 * s, 80 * s),
            point(26 * s, 26 * s),
            point(219 * s, 60 * s),
        ] {
            scene.check(cursor, &[edge(card)]);
        }
        scene.check(point(21 * s, 21 * s), &[]);
    }
}

#[test]
fn soft_ramp_and_faint_outline_keep_the_inner_bounds() {
    let mut scene = Scene::new(360, 240, 0xececec);
    let panel = rect(23, 23, 314, 194);
    for (i, color) in [0xeeeeee, 0xf0f0f0, 0xf2f2f2, 0xf4f4f4]
        .into_iter()
        .enumerate()
    {
        let p = 20 + i as i32;
        scene.paint(rect(p, p, 360 - 2 * p as u32, 240 - 2 * p as u32), color);
    }
    scene.paint(rect(59, 59, 222, 102), 0xf1f1f1);
    let card = rect(60, 60, 220, 100);
    scene.paint(card, 0xf4f4f4);
    scene.check(point(152, 105), &[edge(card), edge(panel)]);
}

#[test]
fn title_bar_and_content_share_one_outer_panel() {
    let mut scene = Scene::new(480, 320, 0x202020);
    let panel = rect(24, 26, 410, 256);
    scene.paint(panel, 0xffffff);
    scene.paint(rect(24, 26, 410, 48), 0xeaeaea);
    scene.paint(rect(24, 73, 410, 1), 0x999999);
    for cursor in [point(84, 45), point(178, 170)] {
        scene.check(cursor, &[edge(panel)]);
    }
}

#[test]
fn crossing_lines_and_disconnected_strokes_do_not_enclose_background() {
    for gap in [-20, 12] {
        let mut scene = Scene::new(300, 220, 0xffffff);
        for x in [40, 260] {
            scene.paint(rect(x, 30 + gap, 1, (161 - 2 * gap) as u32), 0);
        }
        for y in [30, 190] {
            scene.paint(rect(40 + gap, y, (221 - 2 * gap) as u32, 1), 0);
        }
        scene.check(point(130, 110), &[]);
    }
}

#[test]
fn rounded_button_near_corner_is_distinct_from_its_panel() {
    let mut scene = Scene::new(340, 190, 0x202020);
    let panel = rect(12, 10, 300, 158);
    scene.paint(panel, 0xf4f4f4);
    let button = rect(58, 60, 120, 36);
    for row in 0..36 {
        let dy = (10_i32 - row.min(35 - row)).max(0);
        let inset = 11 - ((121 - dy * dy) as f64).sqrt() as i32;
        scene.paint(
            rect(58 + inset, 60 + row, (120 - 2 * inset) as u32, 1),
            0x1010ff,
        );
    }
    for cursor in [point(62, 64), point(173, 91), point(112, 76)] {
        scene.check(cursor, &[edge(button), edge(panel)]);
    }
    scene.check(point(58, 60), &[edge(panel)]);
}

#[test]
fn an_open_side_is_not_closed_by_the_canvas() {
    let mut scene = Scene::new(340, 210, 0xeeeeee);
    scene.paint(rect(24, 20, 290, 170), 0xababab);
    scene.paint(rect(25, 21, 288, 168), 0xeeeeee);
    scene.paint(rect(24, 56, 1, 28), 0xeeeeee);
    scene.check(point(148, 126), &[]);
}

#[test]
fn visual_boundary_uses_desktop_coordinates_and_checks_all_sides() {
    let mut scene = Scene::new(420, 260, 0xf7f7f7);
    let origin = point(-2100, -90);
    let panel = rect(-2080, -66, 360, 190);
    let check =
        |scene: &Scene, bounds| crisp_capture::has_visual_boundary(scene.frame(), origin, bounds);
    assert!(!check(&scene, panel));
    scene.paint(rect(20, 24, 360, 190), 0xfbfbfb);
    assert!(check(&scene, panel));
    assert_eq!(
        detect_edge_boxes(scene.frame(), origin, point(-2000, -20)),
        [edge(panel)]
    );
    for invalid in [
        rect(-2100, -90, 420, 260),
        rect(-2101, -66, 360, 190),
        rect(-2080, -66, 361, 190),
        rect(-2080, -66, u32::MAX, 190),
        rect(-2080, -66, 0, 0),
    ] {
        assert!(!check(&scene, invalid));
    }
    scene.paint(rect(20, 105, 360, 38), 0xf7f7f7);
    assert!(!check(&scene, panel));
}

#[test]
fn rounded_outline_separates_matching_fills_at_the_corner() {
    let mut scene = Scene::new(280, 168, 0xffffff);
    for (padding, color) in [(0, 0xfafafa), (2, 0xffffff)] {
        let radius = 20 - padding;
        let height = 110 - 2 * padding;
        for row in 0..height {
            let dy = (radius - 1 - row.min(height - 1 - row)).max(0);
            let inset = radius - ((radius * radius - dy * dy) as f64).sqrt() as i32;
            scene.paint(
                rect(
                    20 + padding + inset,
                    20 + padding + row,
                    (240 - 2 * padding - 2 * inset) as u32,
                    1,
                ),
                color,
            );
        }
    }
    scene.check(point(22, 22), &[]);
    for cursor in [point(29, 29), point(32, 32), point(180, 76)] {
        scene.check(cursor, &[edge(rect(22, 22, 236, 106))]);
    }
}

#[test]
fn a_switch_includes_the_thumb_and_both_rounded_ends_but_not_exposed_corners() {
    for (w, h, padding) in [(32, 18, 2), (48, 27, 3), (64, 36, 4), (96, 54, 6)] {
        let mut scene = Scene::new(480, 300, 0xfafafa);
        let card = rect(20, 20, 420, 236);
        scene.paint(card, 0xf3f3f4);
        let track = rect(140, 100, w, h);
        // Rasterize the two arcs with a one-pixel transition as in a native
        // switch. Neither end has the 16-pixel straight run of a normal card.
        for (inset, shift, color, rim) in [
            (0, 0, 0x2b66d2, 0x7397db),
            (padding, w - h, 0xffffff, 0xabc2eb),
        ] {
            let r = f64::from(h - 2 * inset) / 2.;
            for row in inset..h - inset {
                let dy = f64::from(row) + 0.5 - f64::from(h) / 2.;
                let dx = r - (r * r - dy * dy).sqrt();
                let cut = dx.floor() as u32 + inset;
                let y = 100 + row as i32;
                let x = 140 + (shift + cut) as i32;
                let width = w - shift - 2 * cut;
                scene.paint(rect(x, y, width, 1), color);
                if dx.fract() > 0.05 {
                    scene.paint(rect(x, y, 1, 1), rim);
                    scene.paint(rect(x + width as i32 - 1, y, 1, 1), rim);
                }
            }
        }
        for x in [w / 10, w / 3, w / 2, 3 * w / 4, w - w / 10] {
            scene.check(
                point(140 + x as i32, 100 + (h / 2) as i32),
                &[edge(track), edge(card)],
            );
        }
        scene.check(point(141, 101), &[edge(card)]);
    }
}

#[test]
fn a_far_separator_cannot_displace_the_current_keycaps_curved_edge() {
    let mut scene = Scene::new(320, 890, 0xf3f3f4);
    let cap = rect(208, 38, 68, 40);
    scene.paint(cap, 0xe8e8ea);
    for y in [38, 70] {
        for x in [208, 268] {
            scene.paint(rect(x, y, 8, 8), 0xf3f3f4);
        }
    }
    for y in (94..880).step_by(68) {
        scene.paint(rect(20, y, 270, 2), 0xe3e3e4);
    }
    scene.check(point(211, 58), &[edge(cap)]);
    scene.check(point(272, 62), &[edge(cap)]);
}
