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
