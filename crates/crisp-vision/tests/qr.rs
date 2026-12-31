//! A fixed QR v1-L fixture containing UTF-8, with no encoder in the build.
use crisp_vision::{BarcodeKind, BgraImageRef, QrContent, detect_qr};

const ROWS: [u32; 21] = [
    0x1fdf7f, 0x104a41, 0x17465d, 0x174e5d, 0x17545d, 0x105841, 0x1fd57f, 0x001f00, 0x10565b,
    0x0c972f, 0x1bc0ea, 0x1d4b16, 0x1b25c5, 0x191300, 0x06167f, 0x172c41, 0x08975d, 0x063f5d,
    0x19aa5d, 0x1e2541, 0x03997f,
];

fn paint(bytes: &mut [u8], stride: usize, x: usize, y: usize, scale: usize, inverted: bool) {
    for row in 0..29 * scale {
        for col in 0..29 * scale {
            let r = row / scale;
            let c = col / scale;
            let black =
                (4..25).contains(&r) && (4..25).contains(&c) && ROWS[r - 4] & (1 << (c - 4)) != 0;
            // Rotate 90° and leave padding untouched.
            let offset = (y + col) * stride + 4 * (x + 29 * scale - 1 - row);
            bytes[offset..offset + 3].fill(if black ^ inverted { 0 } else { 255 });
        }
    }
}

#[test]
fn scan_padded_rotated_codes_at_tile_edges_and_preserve_repeated_payloads() {
    let stride = 2200 * 4 + 16;
    let mut bytes = vec![255; stride * 280];
    paint(&mut bytes, stride, 954, 10, 5, false);
    paint(&mut bytes, stride, 1590, 120, 4, true);
    let image = BgraImageRef::new(2200, 280, stride as u32, &bytes).unwrap();
    let hits = detect_qr(image).unwrap();
    assert_eq!(hits.len(), 2, "{hits:?}");
    for code in &hits {
        assert_eq!(code.raw, "Crisp 中文");
        assert_eq!(code.kind, BarcodeKind::Qr);
        assert_eq!(code.parsed, QrContent::Text(code.raw.clone()));
        assert!(code.x + code.w <= 1. && code.y + code.h <= 1.);
    }
    assert!((hits[0].x - 974. / 2200.).abs() < 0.004);
    assert!((hits[1].y - 136. / 280.).abs() < 0.02);
}

#[test]
fn overview_finds_a_large_code_and_rejects_short_mappings() {
    let mut pixels = vec![255; 1152 * 1152 * 4];
    paint(&mut pixels, 1152 * 4, 10, 10, 39, false);
    let mut image = BgraImageRef::new(1152, 1152, 1152 * 4, &pixels).unwrap();
    assert_eq!(detect_qr(image).unwrap().len(), 1);
    image.pixels = &pixels[..pixels.len() - 1];
    assert!(detect_qr(image).is_err());
    assert!(
        detect_qr(BgraImageRef::new(1, 1, 4, &[0; 4]).unwrap())
            .unwrap()
            .is_empty()
    );
}
