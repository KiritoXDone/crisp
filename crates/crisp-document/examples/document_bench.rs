//! CPU-only synthetic 5K benchmark. Run with
//! `cargo run --release -p crisp-document --example document_bench`.
#![forbid(unsafe_code)]

use crisp_core::{ColorSpaceRef, PixelFormat, PointI32, RectI32, SizeU32};
use crisp_document::*;
use memmap2::MmapMut;
use std::{hint::black_box, io, time::Instant};

const WIDTH: u32 = 5120;
const HEIGHT: u32 = 2880;
const STRIDE: usize = WIDTH as usize * 4;

fn rect(x: i32, y: i32, width: u32, height: u32) -> RectI32 {
    RectI32 {
        origin: PointI32 { x, y },
        size: SizeU32 { width, height },
    }
}

fn measure(name: &str, count: usize, interactive: bool, mut frame: impl FnMut(usize)) {
    for i in 0..if interactive { 20 } else { 2 } {
        frame(i);
    }
    let mut times = Vec::with_capacity(count);
    for i in 0..count {
        let start = Instant::now();
        frame(i);
        times.push(start.elapsed().as_secs_f64() * 1e3);
    }
    times.sort_unstable_by(f64::total_cmp);
    let median = (times[(count - 1) / 2] + times[count / 2]) / 2.0;
    let p95 = times[(95 * count).div_ceil(100) - 1];
    print!("{name}, n={count}, median={median:.4} ms, p95={p95:.4} ms");
    if interactive {
        for (hz, limit) in [(60, 12.0), (120, 6.0)] {
            let status = if p95 <= limit { "PASS" } else { "MISS" };
            print!(", {hz} Hz ({limit} ms) {status}");
        }
    }
    println!();
}

fn inset(r: RectI32) -> RectI32 {
    rect(
        r.origin.x + 2,
        r.origin.y + 2,
        r.size.width - 4,
        r.size.height - 4,
    )
}

// Redraw actual pixels, not just the rectangle math. The common interior
// outside the 2px rim has identical selection and border coverage.
fn drag(source: &[u8], surface: &mut [u8], old: RectI32, new: RectI32) {
    let common = old.intersection(new).unwrap();
    let mut dirty = selection_damage(old, new);
    dirty.extend(selection_damage(common, inset(common)));
    repaint(source, surface, new, &dirty);
}

fn repaint(source: &[u8], surface: &mut [u8], new: RectI32, dirty: &[RectI32]) {
    let inside = inset(new);
    for &area in dirty {
        let end = area.end().unwrap();
        for y in area.origin.y..end.y {
            let start = y as usize * STRIDE + area.origin.x as usize * 4;
            let end = start + area.size.width as usize * 4;
            let row = &mut surface[start..end];
            for (i, (output, p)) in row
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(source[start..end].as_chunks::<4>().0)
                .enumerate()
            {
                let pos = PointI32 {
                    x: area.origin.x + i as i32,
                    y,
                };
                *output = if inside.contains(pos) {
                    *p
                } else if new.contains(pos) {
                    [255, 160, 16, 255]
                } else {
                    [p[0] / 2, p[1] / 2, p[2] / 2, 255]
                };
            }
        }
    }
    black_box(surface);
}

fn add(doc: &mut AnnotationDocument, bounds: RectI32, primitive: Primitive) -> AnnotationId {
    doc.apply(Command::Add {
        bounds,
        primitive,
        style: Style::default(),
    })
    .unwrap()
    .id
    .unwrap()
}

fn main() -> Result<(), Error> {
    println!(
        "{} {} {} / synthetic 5120x2880 BGRA8 / CPU only, no presentation",
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    let canvas = rect(0, 0, WIDTH, HEIGHT);
    let mut source = MmapMut::map_anon(STRIDE * HEIGHT as usize)?;
    for (i, p) in source.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = (i % WIDTH as usize, i / WIDTH as usize);
        *p = [
            (x ^ y) as u8,
            (x / 4 + y / 7) as u8,
            (x / 8 + y / 3) as u8,
            255,
        ];
    }
    let snapshot = Snapshot::new(
        canvas,
        STRIDE,
        PixelFormat::Bgra8,
        ColorSpaceRef::Srgb,
        1,
        &source,
    )?;
    let mut doc = AnnotationDocument::new(canvas)?;
    let mut cache = VisibleTileCache::new(8 * TILE_BYTES)?;
    let ellipse = add(&mut doc, rect(1300, 1050, 200, 200), Primitive::Ellipse);
    let shift = |i| if i % 2 == 0 { 4 } else { -4 };
    measure("dirty ellipse tile (full)", 200, true, |i| {
        doc.apply(Command::Move {
            id: ellipse,
            dx: shift(i),
            dy: 0,
        })
        .unwrap();
        black_box(
            cache
                .render_tile(&doc, snapshot, 5, 4, Quality::Full)
                .unwrap()
                .bytes(),
        );
    });
    {
        let mut surface = MmapMut::map_anon(source.len())?;
        let mut old = rect(480, 320, 3900, 2100);
        repaint(&source, &mut surface, old, &[canvas]);
        measure("4px diagonal selection drag + 2px border", 200, true, |i| {
            let d = shift(i);
            let new = rect(old.origin.x + d, old.origin.y + d, 3900, 2100);
            drag(&source, &mut surface, old, new);
            old = new;
        });
    }
    let blur = add(
        &mut doc,
        rect(1250, 995, 308, 320),
        Primitive::GaussianBlur { radius: 8 },
    );
    add(
        &mut doc,
        rect(1433, 985, 200, 372),
        Primitive::Mosaic { block_size: 19 },
    );
    for quality in [Quality::Preview, Quality::Full] {
        measure(
            &format!("blur r8 + mosaic 19 tile ({quality:?})"),
            200,
            true,
            |i| {
                doc.apply(Command::Move {
                    id: blur,
                    dx: shift(i),
                    dy: 0,
                })
                .unwrap();
                black_box(
                    cache
                        .render_tile(&doc, snapshot, 5, 4, quality)
                        .unwrap()
                        .bytes(),
                );
            },
        );
    }
    cache.clear();
    let secret = rect(1410, 1100, 400, 64);
    add(
        &mut doc,
        secret,
        Primitive::RedactBox {
            enabled: true,
            label: None,
        },
    );
    let spans = [OcrSpan {
        text: "secret".into(),
        bounds: OcrBounds::Pixels(secret),
    }];
    let export = || {
        export_secure(
            &doc,
            ExportInput {
                source: snapshot,
                ocr: &spans,
                metadata: None,
            },
        )
        .unwrap()
    };
    measure(
        "5K secure flatten + OCR scrub + thumbnail",
        40,
        false,
        |_| {
            black_box(export());
        },
    );
    measure(
        "5K secure export incl. thumbnail + streamed PNG to sink",
        20,
        false,
        |_| {
            export().write_png(io::sink()).unwrap();
        },
    );
    Ok(())
}
