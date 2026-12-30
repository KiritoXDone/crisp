#![forbid(unsafe_code)]

use crisp_core::{ColorSpaceRef, PixelFormat, PointI32, RectI32, SizeU32};
use crisp_document::*;
use memmap2::MmapMut;
use std::io::Cursor;

const SECRET: &str = "sk-secret-token-12345";
const COLORS: [[u8; 4]; 2] = [[241, 3, 197, 255], [17, 239, 213, 255]];
const FILL: [u8; 4] = [9, 19, 37, 255];

fn rect(x: i32, y: i32, width: u32, height: u32) -> RectI32 {
    RectI32 {
        origin: PointI32 { x, y },
        size: SizeU32 { width, height },
    }
}

fn source(canvas: RectI32, pixels: &[u8], revision: u64) -> Snapshot<'_> {
    Snapshot::new(
        canvas,
        canvas.size.width as usize * 4,
        PixelFormat::Bgra8,
        ColorSpaceRef::Srgb,
        revision,
        pixels,
    )
    .unwrap()
}

fn redact(bounds: RectI32, color: [u8; 4]) -> Command {
    Command::Add {
        bounds,
        primitive: Primitive::RedactBox {
            enabled: true,
            label: Some("editor-only label".into()),
        },
        style: Style {
            color,
            stroke_width: 1,
        },
    }
}

fn span(text: &str, r: RectI32) -> OcrSpan {
    OcrSpan {
        text: text.into(),
        bounds: OcrBounds::Pixels(r),
    }
}

#[test]
fn colored_batch_flattens_opaque_masks_scrubs_ocr_and_regenerates_thumbnail() {
    let canvas = rect(0, 0, 64, 32);
    let left = rect(8, 4, 24, 12);
    let right = rect(28, 4, 24, 12);
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    let mask = |r, color| {
        (
            r,
            Primitive::RedactBox {
                enabled: true,
                label: None,
            },
            Style {
                color,
                ..Default::default()
            },
        )
    };
    doc.apply(Command::AddBatch(vec![
        mask(left, [255; 4]),
        mask(right, [9, 19, 37, 1]),
    ]))
    .unwrap();
    let spans = [
        span("visible", rect(0, 22, 10, 5)),
        span(SECRET, left),
        span("partial", rect(50, 8, 6, 6)),
    ];
    let input = COLORS[0].repeat(64 * 32);
    let export = |doc: &AnnotationDocument| {
        export_secure(
            doc,
            ExportInput {
                source: source(canvas, &input, 1),
                ocr: &spans,
                metadata: None,
            },
        )
        .unwrap()
    };
    doc.undo().unwrap();
    assert_eq!(export(&doc).ocr(), spans);
    doc.redo().unwrap();
    let result = export(&doc);
    for image in [result.image(), result.thumbnail()] {
        assert_eq!(image.pixel(left.origin), Some([255; 4]));
        assert_eq!(image.pixel(right.origin), Some(FILL));
        assert_eq!(image.pixel(canvas.origin), Some(COLORS[0]));
    }
    assert_eq!(result.ocr(), &spans[..1]);
    let mut png = Vec::new();
    result.write_png(&mut png).unwrap();
    assert!(result.verify(&doc, &spans, &png).unwrap());
    assert_no_ancillary_chunks(&png);
}

fn assert_no_ancillary_chunks(bytes: &[u8]) {
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    let mut remaining = &bytes[8..];
    let mut data = false;
    while !remaining.is_empty() {
        let len = u32::from_be_bytes(remaining[..4].try_into().unwrap()) as usize;
        match &remaining[4..8] {
            b"IHDR" => assert!(!data),
            b"IDAT" => data = true,
            b"IEND" => {
                assert!(data);
                assert_eq!(remaining.len(), 12);
                return;
            }
            chunk => panic!("unexpected PNG chunk {chunk:?}"),
        }
        remaining = &remaining[len + 12..];
    }
    panic!("missing IEND")
}

#[test]
fn secure_audit_reversible_edit_opaque_png_fresh_thumbnail_and_clean_ocr() {
    let canvas = rect(0, 0, 512, 320);
    let secret = rect(206, 114, 163, 41);
    let label = rect(146, 114, 60, 41);
    let mut pixels = MmapMut::map_anon(512 * 320 * 4).unwrap();
    for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i % 512) as i32, (i / 512) as i32);
        *p = if secret.contains(PointI32 { x, y }) {
            COLORS[((x + y) % 2) as usize]
        } else {
            [72, 83, 94, 255]
        };
    }
    let snapshot = source(canvas, &pixels, 10);
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    // Even a fully transparent paint cannot make a redaction translucent.
    let mask = doc
        .apply(redact(secret, [9, 19, 37, 0]))
        .unwrap()
        .id
        .unwrap();
    let mut cache = VisibleTileCache::new(4 * TILE_BYTES).unwrap();
    let edited = cache
        .render_tile(&doc, snapshot, 0, 0, Quality::Preview)
        .unwrap();
    assert_eq!(edited.pixel(secret.origin), Some(FILL));
    doc.undo().unwrap();
    assert_eq!(
        render_frame(&doc, snapshot, Quality::Full).unwrap().bytes(),
        &*pixels
    );
    assert_eq!(
        cache
            .render_tile(&doc, snapshot, 0, 0, Quality::Preview)
            .unwrap()
            .pixel(secret.origin),
        Some(COLORS[0])
    );
    doc.redo().unwrap();
    doc.apply(Command::ToggleRedact(mask)).unwrap();
    assert_eq!(
        render_frame(&doc, snapshot, Quality::Full).unwrap().bytes(),
        &*pixels
    );
    doc.undo().unwrap();

    let metadata = DocumentMetadata {
        source_app: Some("com.secret.source-app".into()),
        title: Some("sensitive-source-title".into()),
        captured_at_ms: Some(1738149765236),
        modified_at_ms: Some(1738149776123),
        custom_tags: vec![("private-tag".into(), "do-not-share".into())],
    };
    let spans = [
        span("API_KEY=", label),
        span(SECRET, secret),
        span("partly covered", rect(365, 150, 110, 20)),
        OcrSpan {
            text: "normalized secret".into(),
            bounds: OcrBounds::Normalized {
                left: 0.5,
                top: 0.38,
                right: 0.6,
                bottom: 0.43,
            },
        },
    ];
    let result = export_secure(
        &doc,
        ExportInput {
            source: snapshot,
            ocr: &spans,
            metadata: Some(&metadata),
        },
    )
    .unwrap();
    assert_ne!(result.image().bytes().as_ptr(), pixels.as_ptr());
    assert_ne!(
        result.thumbnail().bytes().as_ptr(),
        result.image().bytes().as_ptr()
    );
    assert_eq!(result.ocr(), &spans[..1]);
    let mut encoded = Vec::new();
    result.write_png(&mut encoded).unwrap();
    assert_no_ancillary_chunks(&encoded);
    for s in [
        SECRET,
        "com.secret.source-app",
        "sensitive-source-title",
        "1738149765236",
        "1738149776123",
        "private-tag",
        "do-not-share",
        "editor-only label",
        "API_KEY=",
    ] {
        assert!(!encoded.windows(s.len()).any(|w| w == s.as_bytes()));
    }
    assert!(result.verify(&doc, &spans, &encoded).unwrap());
    let mut reader = png::Decoder::new(Cursor::new(&encoded))
        .read_info()
        .unwrap();
    assert_eq!(reader.info().color_type, png::ColorType::Rgba);
    assert_eq!(reader.info().width, 512);
    assert_eq!(reader.info().height, 320);
    for y in 0..320 {
        let decoded = reader.next_row().unwrap().unwrap();
        for (x, rgba) in decoded.data().as_chunks::<4>().0.iter().enumerate() {
            let p = PointI32 { x: x as i32, y };
            let expected = if secret.contains(p) {
                let offset = (512 * y as usize + x) * 4;
                assert_eq!(pixels[offset..offset + 4], COLORS[(x + y as usize) % 2]);
                FILL
            } else {
                [72, 83, 94, 255]
            };
            assert_eq!(result.image().pixel(p), Some(expected));
            let [b, g, r, a] = expected;
            assert_eq!(rgba, &[r, g, b, a]);
        }
    }
    assert_eq!(result.thumbnail().bounds(), rect(0, 0, 256, 160));
    for y in 0..160 {
        for (x, p) in result.thumbnail().row(y).iter().enumerate() {
            assert!(!COLORS.contains(p));
            let original = PointI32 {
                x: x as i32 * 2 + 1,
                y: y as i32 * 2 + 1,
            };
            assert_eq!(Some(*p), result.image().pixel(original));
        }
    }
    encoded.extend_from_slice(SECRET.as_bytes());
    assert!(!result.verify(&doc, &spans, &encoded).unwrap());
}

#[test]
fn filters_never_propagate_secrets_outside_masks_even_across_tiles() {
    let canvas = rect(-300, -180, 540, 360);
    let secret = rect(-55, 65, 31, 33);
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    doc.apply(redact(secret, FILL)).unwrap();
    for (bounds, primitive) in [
        (
            rect(-90, 35, 63, 120),
            Primitive::GaussianBlur { radius: 9 },
        ),
        (
            rect(-27, 35, 100, 120),
            Primitive::Mosaic { block_size: 29 },
        ),
        (rect(-97, 45, 130, 35), Primitive::Ellipse),
        (rect(-220, -100, 110, 90), Primitive::Spotlight),
    ] {
        doc.apply(Command::Add {
            bounds,
            primitive,
            style: Style {
                color: [40, 90, 71, 101],
                stroke_width: 8,
            },
        })
        .unwrap();
    }
    let render = |n: usize| {
        let mut pixels = MmapMut::map_anon(540 * 360 * 4).unwrap();
        for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let pos = canvas
                .origin
                .checked_offset((i % 540) as i32, (i / 540) as i32)
                .unwrap();
            *p = if secret.contains(pos) {
                COLORS[n]
            } else {
                [50, 80, 15, 255]
            };
        }
        let src = source(canvas, &pixels, n as u64);
        let result = export_secure(
            &doc,
            ExportInput {
                source: src,
                ocr: &[],
                metadata: None,
            },
        )
        .unwrap();
        let mut png = Vec::new();
        result.write_png(&mut png).unwrap();
        assert!(result.verify(&doc, &[], &png).unwrap());
        let mut cache = VisibleTileCache::new(TILE_BYTES).unwrap();
        let tile = cache.render_tile(&doc, src, 1, 1, Quality::Full).unwrap();
        assert_eq!(tile.pixel(PointI32 { x: -43, y: 80 }), Some(FILL));
        (result, png)
    };
    let (a, pa) = render(0);
    let (b, pb) = render(1);
    assert!(a.image().bytes() == b.image().bytes());
    assert!(a.thumbnail().bytes() == b.thumbnail().bytes());
    assert_eq!(pa, pb);
}

#[test]
fn cropped_normalized_and_malformed_spans_fail_closed_and_overlapping_masks_are_ordered() {
    let canvas = rect(-100, -60, 200, 120);
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    doc.apply(Command::Crop(rect(-60, -40, 120, 80))).unwrap();
    doc.apply(redact(rect(-10, -10, 20, 20), FILL)).unwrap();
    doc.apply(redact(rect(0, 0, 30, 20), [4, 5, 6, 255]))
        .unwrap();
    let spans = [
        span("partially cropped", rect(-80, -38, 30, 10)),
        span("offscreen", rect(40, 100, 4, 8)),
        span(SECRET, rect(29, 19, 10, 5)),
        span("empty", rect(31, 21, 0, 0)),
        OcrSpan {
            text: "bad".into(),
            bounds: OcrBounds::Normalized {
                left: f64::NAN,
                top: 0.3,
                right: 0.4,
                bottom: 0.45,
            },
        },
        OcrSpan {
            text: "tiny overlap".into(),
            bounds: OcrBounds::Normalized {
                left: 0.3,
                top: 0.49,
                right: 0.4501,
                bottom: 0.51,
            },
        },
        OcrSpan {
            text: "安全".into(),
            bounds: OcrBounds::Normalized {
                left: 0.25,
                top: 0.25,
                right: 0.375,
                bottom: 0.5,
            },
        },
    ];
    let pixels = [8, 12, 14, 255].repeat(200 * 120);
    let result = export_secure(
        &doc,
        ExportInput {
            source: source(canvas, &pixels, 1),
            ocr: &spans,
            metadata: None,
        },
    )
    .unwrap();
    assert_eq!(result.ocr(), [span("安全", rect(10, 10, 25, 30))]);
    assert_eq!(result.image().bounds(), rect(0, 0, 120, 80));
    assert_eq!(result.image().pixel(PointI32 { x: 50, y: 30 }), Some(FILL));
    assert_eq!(
        result.image().pixel(PointI32 { x: 60, y: 40 }),
        Some([4, 5, 6, 255])
    );
    let mut png = vec![];
    result.write_png(&mut png).unwrap();
    assert!(result.verify(&doc, &spans, &png).unwrap());
    png[18] ^= 1;
    assert!(!result.verify(&doc, &spans, &png).unwrap());
}

#[test]
fn plain_export_is_bound_to_the_original_crop_and_redactions() {
    let canvas = rect(0, 0, 4, 1);
    let left = rect(0, 0, 2, 1);
    let right = rect(2, 0, 2, 1);
    let pixels = [COLORS[0], COLORS[0], COLORS[1], COLORS[1]];
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    doc.apply(Command::Crop(left)).unwrap();
    let out = export_secure(
        &doc,
        ExportInput {
            source: source(canvas, pixels.as_flattened(), 1),
            ocr: &[],
            metadata: None,
        },
    )
    .unwrap();
    let mut png = Vec::new();
    out.write_png(&mut png).unwrap();
    assert!(out.verify(&doc, &[], &png).unwrap());
    // Same dimensions, no OCR and no visible masks in the new crop.
    doc.apply(Command::Crop(right)).unwrap();
    assert!(!out.verify(&doc, &[], &png).unwrap());
    doc.apply(redact(left, FILL)).unwrap();
    assert!(!out.verify(&doc, &[], &png).unwrap());
    // Even a matching fill is insufficient evidence of a current export.
    doc.apply(redact(right, COLORS[0])).unwrap();
    assert!(!out.verify(&doc, &[], &png).unwrap());
}
