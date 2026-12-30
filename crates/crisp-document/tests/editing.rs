#![forbid(unsafe_code)]

use crisp_core::{ColorSpaceRef, PixelFormat, PointI32, RectI32, SizeU32};
use crisp_document::*;

fn rect(x: i32, y: i32, width: u32, height: u32) -> RectI32 {
    RectI32 {
        origin: PointI32 { x, y },
        size: SizeU32 { width, height },
    }
}

fn add(bounds: RectI32, primitive: Primitive) -> Command {
    Command::Add {
        bounds,
        primitive,
        style: Style::default(),
    }
}

#[test]
fn batch_restores_painter_order_spatial_keys_and_filter_damage_in_one_step() {
    let canvas = rect(-128, 0, 512, 64);
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    let blur = doc
        .apply(add(canvas, Primitive::GaussianBlur { radius: 4 }))
        .unwrap()
        .id;
    let mask = |x| {
        (
            rect(x, 16, 18, 12),
            Primitive::RedactBox {
                enabled: true,
                label: None,
            },
            Style::default(),
        )
    };
    let top = PointI32 { x: -24, y: 16 };
    let change = doc
        .apply(Command::AddBatch(vec![mask(-32), mask(-24), mask(260)]))
        .unwrap();
    assert_eq!(change.id, None);
    assert_eq!(doc.undo_len(), 2);
    let original = doc.layers().to_vec();
    let bytes = doc.history_bytes();
    for x in [-44, -24, 248, 289] {
        assert!(
            change
                .dirty
                .iter()
                .any(|r| r.contains(PointI32 { x, y: 16 }))
        );
    }
    for _ in 0..2 {
        assert_eq!(doc.hit_test(top), Some(AnnotationId(3)));
        assert_eq!(doc.undo().unwrap().dirty, change.dirty);
        assert_eq!(doc.query(canvas).len(), 1);
        assert_eq!(doc.hit_test(top), blur);
        assert_eq!(doc.redo().unwrap().dirty, change.dirty);
        assert_eq!(doc.layers(), original);
        assert_eq!(doc.query(canvas), original.iter().collect::<Vec<_>>());
        assert_eq!(doc.history_bytes(), bytes);
    }
}

#[test]
fn failed_batch_preserves_redo_and_ids_and_charges_all_payloads() {
    let r = rect(0, 0, 64, 32);
    let text = |s: &str| {
        (
            r,
            Primitive::Text {
                text: s.into(),
                font_size: 12,
            },
            Style::default(),
        )
    };
    let batch = || Command::AddBatch(vec![text("one"), text("two")]);
    let mut doc = AnnotationDocument::new(r).unwrap();
    doc.apply(batch()).unwrap();
    let budget = doc.history_bytes();
    let mut doc = AnnotationDocument::with_history_limits(r, 3, budget).unwrap();
    doc.apply(batch()).unwrap();
    doc.undo().unwrap();
    let revision = doc.scene_revision();
    let mut bad = text("bad");
    bad.2.stroke_width = 0;
    assert!(
        doc.apply(Command::AddBatch(vec![text("one"), bad]))
            .is_err()
    );
    assert!(doc.apply(Command::AddBatch(vec![])).is_err());
    assert!(matches!(
        doc.apply(Command::AddBatch(vec![text("one"), text("two!")])),
        Err(Error::HistoryLimit)
    ));
    assert!(doc.layers().is_empty());
    assert_eq!(doc.scene_revision(), revision);
    assert_eq!(doc.history_bytes(), budget);
    doc.redo().unwrap();
    doc.apply(batch()).unwrap();
    assert_eq!(doc.layers()[2].id, AnnotationId(3));
    assert_eq!(doc.history_bytes(), budget);
    doc.undo().unwrap();
    assert!(doc.undo().is_none());
    doc.apply(add(r, Primitive::Ellipse)).unwrap();
    assert_eq!(doc.redo_len(), 0);
    assert!(doc.history_bytes() < budget);
}

#[test]
fn mixed_150_step_undo_and_redo_restore_every_state() {
    let canvas = rect(-512, 0, 1024, 768);
    let area = rect(-100, 100, 160, 75);
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    let mut states = vec![(doc.crop(), doc.layers().to_owned())];
    for cycle in 0..15 {
        let mask = AnnotationId(2 * cycle + 1);
        let other = AnnotationId(mask.0 + 1);
        for command in [
            add(
                area,
                Primitive::RedactBox {
                    enabled: true,
                    label: Some("API_KEY=".into()),
                },
            ),
            add(area, Primitive::Ellipse),
            Command::Move {
                id: mask,
                dx: 21,
                dy: -30,
            },
            Command::Resize(mask, rect(-40, 60, 50, 60)),
            Command::Restyle(
                mask,
                Style {
                    color: [0, 17, 21, 80],
                    stroke_width: 5,
                },
            ),
            Command::Reorder {
                id: mask,
                index: doc.layers().len() + 1,
            },
            Command::Crop(rect(-240, 10, 490, 600)),
            Command::ToggleRedact(mask),
            Command::Remove(other),
            Command::Crop(canvas),
        ] {
            let old_revision = doc.scene_revision();
            let change = doc.apply(command).unwrap();
            assert!(old_revision < change.scene_revision);
            assert!(!change.dirty.is_empty());
            states.push((doc.crop(), doc.layers().to_owned()));
        }
    }
    assert_eq!(doc.undo_len(), 150);
    let bytes = doc.history_bytes();
    assert!(bytes < 64 * 1024);
    for (crop, layers) in states[..150].iter().rev() {
        doc.undo().unwrap();
        assert_eq!(doc.layers(), layers);
        assert_eq!(&doc.crop(), crop);
        assert_eq!(doc.history_bytes(), bytes);
    }
    assert!(doc.undo().is_none());
    for (crop, layers) in &states[1..] {
        doc.redo().unwrap();
        assert_eq!(doc.layers(), layers);
        assert_eq!(&doc.crop(), crop);
        assert_eq!(doc.history_bytes(), bytes);
    }
    assert!(doc.redo().is_none());
}

#[test]
fn long_stroke_moves_are_constant_size_deltas_and_limits_hold_across_branches() {
    let area = rect(0, 0, 128, 128);
    let samples: Box<[_]> = (0..4096)
        .map(|i| PointerSample {
            position: PointI32 {
                x: i % 100,
                y: i / 100,
            },
            time_us: i as u64 * 32,
            pressure: i as u16,
        })
        .collect();
    let mut doc = AnnotationDocument::with_history_limits(area, 200, 150_000).unwrap();
    let id = doc
        .apply(add(area, Primitive::FreehandPen(samples.clone())))
        .unwrap()
        .id
        .unwrap();
    let before = doc.history_bytes();
    for i in 0..150 {
        doc.apply(Command::Move {
            id,
            dx: if i % 2 == 0 { 1 } else { -1 },
            dy: 0,
        })
        .unwrap();
    }
    assert_eq!(doc.undo_len(), 151);
    assert!(doc.history_bytes() - before < 40_000);
    assert_eq!(doc.layers()[0].primitive, Primitive::FreehandPen(samples));
    for _ in 0..150 {
        doc.undo().unwrap();
    }
    let revision = doc.scene_revision();
    assert!(matches!(
        doc.apply(add(
            area,
            Primitive::Text {
                text: "x".repeat(160_000).into(),
                font_size: 16
            }
        )),
        Err(Error::HistoryLimit)
    ));
    assert!(doc.apply(Command::ToggleRedact(id)).is_err());
    assert!(
        doc.apply(Command::Move {
            id,
            dx: i32::MAX,
            dy: 0
        })
        .is_err()
    );
    assert!(doc.apply(Command::Crop(rect(-1, 0, 2, 2))).is_err());
    assert_eq!(doc.scene_revision(), revision);
    assert_eq!(doc.redo_len(), 150);
    doc.apply(Command::Remove(id)).unwrap();
    assert_eq!(doc.redo_len(), 0);
    assert_eq!(doc.undo_len(), 1); // The second variable-sized entry evicts the first.
    assert!(doc.history_bytes() <= 150_000);
    doc.undo().unwrap();
    assert_eq!(doc.layers()[0].id, id);
    for _ in 0..500 {
        doc.apply(Command::Resize(id, area)).unwrap();
    }
    assert_eq!(doc.undo_len(), 200);
}

#[test]
fn spatial_queries_follow_z_order_and_damage_covers_both_positions_and_halo() {
    let mut doc = AnnotationDocument::new(rect(-100, 0, 900, 512)).unwrap();
    let area = rect(-32, 10, 32, 25);
    let blur = doc
        .apply(add(
            rect(-60, 0, 500, 512),
            Primitive::GaussianBlur { radius: 8 },
        ))
        .unwrap()
        .id
        .unwrap();
    let mask = doc
        .apply(add(
            area,
            Primitive::RedactBox {
                enabled: true,
                label: None,
            },
        ))
        .unwrap()
        .id
        .unwrap();
    assert_eq!(doc.hit_test(area.origin), Some(mask));
    assert_eq!(doc.hit_test(area.end().unwrap()), Some(blur));
    doc.apply(Command::Reorder { id: blur, index: 1 }).unwrap();
    assert_eq!(doc.hit_test(area.origin), Some(blur));
    let change = doc
        .apply(Command::Move {
            id: mask,
            dx: 300,
            dy: 0,
        })
        .unwrap();
    for x in [-32, -1, 20, 250, 299, 320] {
        assert!(
            change
                .dirty
                .iter()
                .any(|r| r.contains(PointI32 { x, y: 20 }))
        );
    }
    assert_eq!(doc.query(area).len(), 1);
    doc.undo().unwrap();
    assert_eq!(doc.query(area).len(), 2);
    doc.apply(Command::Crop(rect(0, 0, 200, 200))).unwrap();
    assert_eq!(doc.hit_test(area.origin), None);
    assert_eq!(
        doc.apply(add(area, Primitive::Spotlight)).unwrap().dirty,
        [doc.canvas()]
    );
}

#[test]
fn each_vector_primitive_flattens_and_undo_leaves_no_ink() {
    let canvas = rect(-20, -20, 128, 96);
    let area = rect(-10, -10, 90, 64);
    let from = area.origin;
    let to = PointI32 { x: 60, y: 40 };
    let control = PointI32 { x: 20, y: -7 };
    let samples: Box<[_]> = [from, control, to]
        .map(|position| PointerSample {
            position,
            time_us: 1,
            pressure: 128,
        })
        .into();
    let pixels = [40, 60, 120, 255].repeat(128 * 96);
    let source = Snapshot::new(
        canvas,
        512,
        PixelFormat::Bgra8,
        ColorSpaceRef::DisplayP3,
        1,
        &pixels,
    )
    .unwrap();
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    let mut different = Vec::new();
    for primitive in [
        Primitive::Rect,
        Primitive::Ellipse,
        Primitive::Line { from, to },
        Primitive::Arrow { from, to },
        Primitive::CurvedArrow { from, control, to },
        Primitive::FreehandPen(samples.clone()),
        Primitive::Highlighter(samples),
        Primitive::Text {
            text: "截图\n你好".into(),
            font_size: 24,
        },
        Primitive::NumberedStep(12),
        Primitive::Spotlight,
    ] {
        let id = doc.apply(add(area, primitive.clone())).unwrap().id.unwrap();
        let output = render_frame(&doc, source, Quality::Full).unwrap();
        assert_ne!(output.bytes(), pixels, "{primitive:?}");
        assert!(
            different
                .iter()
                .all(|img: &Image| img.bytes() != output.bytes()),
            "{primitive:?}"
        );
        different.push(output);
        doc.apply(Command::Resize(id, rect(12, 2, 53, 43))).unwrap();
        assert_ne!(
            render_frame(&doc, source, Quality::Full).unwrap().bytes(),
            pixels
        );
        doc.undo().unwrap();
        doc.undo().unwrap();
        assert_eq!(
            render_frame(&doc, source, Quality::Full).unwrap().bytes(),
            pixels
        );
    }
}
