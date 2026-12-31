//! QR scanning is independent of OCR, OS frameworks and installed packs.
use crate::{BarcodeKind, BgraImageRef, QrContent, QrPayload};
use std::io;

// Keep the luminance plane and the decoder's u16 scratch space below 3 MiB.
// Overlap protects codes across tile edges. Coarser passes cover codes larger
// than the overlap even on a long scrolling capture.
const TILE: usize = 1024;
const STEP: usize = TILE - 256;

pub fn detect_qr(image: BgraImageRef<'_>) -> io::Result<Vec<QrPayload>> {
    image.validate()?;
    let (width, height) = (image.width as usize, image.height as usize);
    let mut decoder = quircs::Quirc::new();
    let mut gray = Vec::with_capacity(width.min(TILE) * height.min(TILE));
    let mut results = vec![];
    let mut scale = 1;
    loop {
        let (cols, rows) = (width.div_ceil(scale), height.div_ceil(scale));
        if cols.min(rows) < 21 {
            break;
        }
        for top in origins(rows) {
            for left in origins(cols) {
                let (w, h) = ((cols - left).min(TILE), (rows - top).min(TILE));
                gray.clear();
                for row in image.rows().skip(top * scale).step_by(scale).take(h) {
                    let samples = row[left * scale * 4..]
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .step_by(scale)
                        .take(w);
                    gray.extend(samples.map(|p| {
                        // BGRA, integer approximation of Rec. 601 luma.
                        ((29 * p[0] as u32 + 150 * p[1] as u32 + 77 * p[2] as u32) >> 8) as u8
                    }));
                }
                for inverted in [false, true] {
                    if inverted {
                        for pixel in &mut gray {
                            *pixel = !*pixel;
                        }
                    }
                    for code in decoder.identify(w, h, &gray).flatten() {
                        let Ok(data) = code.decode() else { continue };
                        let Ok(raw) = String::from_utf8(data.payload) else {
                            continue;
                        };
                        let axis = |coords: [i32; 4], start: usize, length: usize| {
                            let unit = |v: i32| {
                                ((start as f64 + v as f64) * scale as f64 / length as f64)
                                    .clamp(0., 1.)
                            };
                            let first = unit(*coords.iter().min().unwrap());
                            (first, unit(*coords.iter().max().unwrap()) - first)
                        };
                        let (x, w) = axis(code.corners.map(|p| p.x), left, width);
                        let (y, h) = axis(code.corners.map(|p| p.y), top, height);
                        if raw.is_empty() || w <= 0. || h <= 0. {
                            continue;
                        }
                        if duplicate(&results, &raw, x, y, w, h) {
                            continue;
                        }
                        results.push(QrPayload {
                            parsed: QrContent::parse(&raw),
                            raw,
                            kind: BarcodeKind::Qr,
                            x,
                            y,
                            w,
                            h,
                        });
                    }
                }
            }
        }
        if cols.max(rows) <= TILE {
            break;
        }
        scale *= 2;
    }
    results.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    Ok(results)
}

// The same payload at different locations represents distinct printed codes.
pub(crate) fn duplicate(codes: &[QrPayload], raw: &str, x: f64, y: f64, w: f64, h: f64) -> bool {
    codes.iter().any(|q| {
        q.kind == BarcodeKind::Qr
            && q.raw == raw
            && (q.x - x).abs() < w * 0.25
            && (q.y - y).abs() < h * 0.25
    })
}

fn origins(size: usize) -> impl Iterator<Item = usize> {
    (0..=size.saturating_sub(TILE).div_ceil(STEP)).map(|i| i * STEP)
}
