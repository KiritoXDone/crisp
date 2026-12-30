#![forbid(unsafe_code)]

use crisp_core::{ColorSpaceRef, PixelFormat, PointI32, RectI32, SizeU32};
use crisp_document::*;
use memmap2::MmapMut;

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

fn snapshot(bounds: RectI32, stride: usize, rev: u64, pixels: &[u8]) -> Snapshot<'_> {
    Snapshot::new(
        bounds,
        stride,
        PixelFormat::Bgra8,
        ColorSpaceRef::Srgb,
        rev,
        pixels,
    )
    .unwrap()
}

fn check_tiles(
    doc: &AnnotationDocument,
    source: Snapshot<'_>,
    cache: &mut VisibleTileCache,
    quality: Quality,
) -> Image {
    let full = render_frame(doc, source, quality).unwrap();
    let crop = doc.crop();
    let mut stitched = MmapMut::map_anon(full.bytes().len()).unwrap();
    for ty in 0..crop.size.height.div_ceil(TILE_SIZE) {
        for tx in 0..crop.size.width.div_ceil(TILE_SIZE) {
            let tile = cache.render_tile(doc, source, tx, ty, quality).unwrap();
            assert_eq!(tile.stride(), 1024);
            assert_eq!(tile.bytes().len(), 256 * 1024);
            let x = tx * TILE_SIZE;
            let y = ty * TILE_SIZE;
            assert_eq!(
                tile.bounds().origin,
                crop.origin.checked_offset(x as i32, y as i32).unwrap()
            );
            for row in 0..tile.bounds().size.height {
                let start = (row + y) as usize * full.stride() + x as usize * 4;
                let visible = tile.row(row).as_flattened();
                stitched[start..start + visible.len()].copy_from_slice(visible);
            }
        }
    }
    assert!(
        full.bytes() == &*stitched,
        "stitched {quality:?} differs from independent full-frame render"
    );
    full
}

#[test]
fn clamped_blur_halo_and_global_mosaic_match_across_tile_corners_and_edges() {
    let canvas = rect(-613, -133, 570, 438);
    let crop = rect(-599, -121, 531, 412);
    let stride = canvas.size.width as usize * 4 + 17;
    let mut data = MmapMut::map_anon(stride * canvas.size.height as usize).unwrap();
    for (y, row) in data.chunks_exact_mut(stride).enumerate() {
        for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *p = [(x * 5 + y * 3) as u8, (x ^ y) as u8, (x * y) as u8, 255];
        }
    }
    let source = snapshot(canvas, stride, 81, &data);
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    doc.apply(Command::Crop(crop)).unwrap();
    let blur = || {
        add(
            rect(-610, -130, 555, 384),
            Primitive::GaussianBlur { radius: 7 },
        )
    };
    let mosaic = || {
        add(
            rect(-435, 108, 391, 185),
            Primitive::Mosaic { block_size: 23 },
        )
    };
    doc.apply(blur()).unwrap();
    let mut cache = VisibleTileCache::new(7 * TILE_BYTES).unwrap();
    let once = check_tiles(&doc, source, &mut cache, Quality::Full);
    assert!(
        once.bytes()
            != render_region(
                &AnnotationDocument::new(canvas).unwrap(),
                source,
                crop,
                Quality::Full
            )
            .unwrap()
            .bytes()
    );
    doc.apply(blur()).unwrap();
    let twice = render_frame(&doc, source, Quality::Full).unwrap();
    assert!(
        once.bytes() == twice.bytes(),
        "duplicate blur re-filtered its own output"
    );
    doc.apply(mosaic()).unwrap();
    let preview = check_tiles(&doc, source, &mut cache, Quality::Preview);
    let full = check_tiles(&doc, source, &mut cache, Quality::Full);
    assert!(preview.bytes() != full.bytes());
    doc.apply(mosaic()).unwrap();
    assert!(render_frame(&doc, source, Quality::Full).unwrap().bytes() == full.bytes());
    let mut mosaic_only = AnnotationDocument::new(canvas).unwrap();
    mosaic_only.apply(Command::Crop(crop)).unwrap();
    mosaic_only.apply(mosaic()).unwrap();
    let single = render_frame(&mosaic_only, source, Quality::Full).unwrap();
    // A block at the four-tile intersection may not sample the earlier blur.
    for y in 120..150 {
        for x in -355..-330 {
            let p = PointI32 { x, y };
            assert_eq!(full.pixel(p), single.pixel(p));
        }
    }
}

#[test]
fn moving_an_uncropped_selection_realigns_mosaic_and_blur_to_the_export() {
    let canvas = rect(-500, 97, 381, 274);
    let stride = canvas.size.width as usize * 4 + 9;
    let mut data = MmapMut::map_anon(stride * canvas.size.height as usize).unwrap();
    for (y, row) in data.chunks_exact_mut(stride).enumerate() {
        for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *p = [(x * 7 + y * 5) as u8, (x ^ y) as u8, (x * y) as u8, 255];
        }
    }
    let source = snapshot(canvas, stride, 48, &data);
    let annotated = || {
        let mut doc = AnnotationDocument::new(canvas).unwrap();
        doc.apply(add(canvas, Primitive::Mosaic { block_size: 12 }))
            .unwrap();
        doc.apply(add(
            rect(-495, 312, 375, 56),
            Primitive::GaussianBlur { radius: 6 },
        ))
        .unwrap();
        doc
    };
    let editor = annotated();
    let rev = editor.scene_revision();
    let mut cache = VisibleTileCache::new(4 * TILE_BYTES).unwrap();
    // A drag changes only the selected area. All four physical tiles have the
    // same source and scene revisions at every step, including on cancel.
    for selection in [
        Some(rect(-477, 106, 327, 256)),
        Some(rect(-463, 118, 302, 242)),
        None,
    ] {
        cache.set_filter_crop(selection);
        let crop = selection.unwrap_or(canvas);
        let mut doc = annotated();
        if selection.is_some() {
            doc.apply(Command::Crop(crop)).unwrap();
        }
        let png = render_frame(&doc, source, Quality::Full).unwrap();
        for ty in 0..2 {
            for tx in 0..2 {
                let tile = cache
                    .render_tile(&editor, source, tx, ty, Quality::Full)
                    .unwrap();
                let Some(area) = tile.bounds().intersection(crop) else {
                    continue;
                };
                for row in 0..area.size.height {
                    for col in 0..area.size.width {
                        let p = area.origin.checked_offset(col as i32, row as i32).unwrap();
                        assert_eq!(
                            tile.pixel(p),
                            png.pixel(p),
                            "selection {selection:?} at {p:?}"
                        );
                    }
                }
            }
        }
        assert_eq!(editor.scene_revision(), rev);
        assert_eq!(editor.crop(), canvas);
    }
}

#[test]
fn partial_blocks_average_true_source_pixels_and_source_revisions_never_alias() {
    let bounds = rect(0, 0, 3, 2);
    let mut doc = AnnotationDocument::new(bounds).unwrap();
    doc.apply(add(bounds, Primitive::Mosaic { block_size: 2 }))
        .unwrap();
    let samples = [0, 10, 20, 30, 40, 80].map(|v| [v, 0, 0, 255]);
    let first = snapshot(bounds, 12, 1, samples.as_flattened());
    let second_pixels = [[77, 0, 0, 255]; 6];
    let second = snapshot(bounds, 12, 2, second_pixels.as_flattened());
    let mut cache = VisibleTileCache::new(TILE_BYTES * 2).unwrap();
    for (source, expected) in [
        (first, [20, 20, 50]),
        (second, [77; 3]),
        (first, [20, 20, 50]),
    ] {
        let tile = cache
            .render_tile(&doc, source, 0, 0, Quality::Full)
            .unwrap();
        for y in 0..2 {
            assert_eq!(tile.row(y), expected.map(|v| [v, 0, 0, 255]));
        }
    }
    doc.apply(add(bounds, Primitive::GaussianBlur { radius: 64 }))
        .unwrap();
    for (source, expected) in [(first, [32; 3]), (second, [77; 3])] {
        let tile = cache
            .render_tile(&doc, source, 0, 0, Quality::Full)
            .unwrap();
        assert_eq!(tile.row(0), expected.map(|v| [v, 0, 0, 255]));
    }
}

#[test]
fn lru_is_byte_bounded_under_thrash_and_hits_refresh_recency() {
    let canvas = rect(0, 0, 513, 9);
    let pixels = [7, 8, 9, 255].repeat(513 * 9);
    let doc = AnnotationDocument::new(canvas).unwrap();
    assert!(matches!(
        VisibleTileCache::new(TILE_BYTES - 1),
        Err(Error::TileBudget)
    ));
    let cap = TILE_BYTES * 3 - 1;
    let mut cache = VisibleTileCache::new(cap).unwrap();
    let key = |tile_x| TileKey {
        tile_x,
        tile_y: 0,
        source_revision: 1,
        scene_revision: doc.scene_revision(),
    };
    let src = snapshot(canvas, 513 * 4, 1, &pixels);
    for x in [0, 1, 0, 2] {
        cache.render_tile(&doc, src, x, 0, Quality::Full).unwrap();
    }
    assert!(cache.contains(&key(0)) && cache.contains(&key(2)));
    assert!(!cache.contains(&key(1)));
    for revision in 2..=600 {
        let src = snapshot(canvas, 513 * 4, revision, &pixels);
        cache
            .render_tile(&doc, src, (revision % 3) as u32, 0, Quality::Full)
            .unwrap();
        assert_eq!(cache.resident_bytes(), 2 * TILE_BYTES);
        assert!(cache.resident_bytes() <= cap);
    }
    assert!(!cache.contains(&key(0)));
    for x in [3, u32::MAX] {
        assert!(cache.render_tile(&doc, src, x, 0, Quality::Full).is_err());
    }
    cache.clear();
    assert_eq!(cache.resident_bytes(), 0);
}

#[test]
fn invalid_geometry_stride_format_and_filter_parameters_fail_before_render() {
    let r = rect(i32::MAX - 2, -10, 2, 2);
    for (stride, format) in [
        (7, PixelFormat::Bgra8),
        (9, PixelFormat::Bgra8),
        (usize::MAX, PixelFormat::Bgra8),
        (8, PixelFormat::Rgba8),
    ] {
        assert!(Snapshot::new(r, stride, format, ColorSpaceRef::Srgb, 1, &[0; 16]).is_err());
    }
    assert!(AnnotationDocument::new(rect(i32::MAX, 0, 2, 2)).is_err());
    let mut doc = AnnotationDocument::new(r).unwrap();
    for primitive in [
        Primitive::Mosaic { block_size: 0 },
        Primitive::GaussianBlur { radius: 0 },
        Primitive::GaussianBlur { radius: 65 },
        Primitive::Highlighter(Box::default()),
    ] {
        assert!(doc.apply(add(r, primitive)).is_err());
    }
    let source = snapshot(rect(0, 0, 2, 2), 8, 1, &[0; 16]);
    assert!(matches!(
        render_frame(&doc, source, Quality::Full),
        Err(Error::Snapshot)
    ));
    assert_eq!(doc.undo_len(), 0);
}

#[test]
fn cache_reuses_clean_tiles_but_invalidates_across_redaction_halos() {
    let canvas = rect(0, 0, 512, 48);
    let pixels = [200, 180, 120, 255].repeat(512 * 48);
    let src = snapshot(canvas, 2048, 1, &pixels);
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    doc.apply(add(canvas, Primitive::GaussianBlur { radius: 5 }))
        .unwrap();
    let mut cache = VisibleTileCache::new(4 * TILE_BYTES).unwrap();
    let original = cache
        .render_tile(&doc, src, 1, 0, Quality::Full)
        .unwrap()
        .bytes()
        .as_ptr();
    let mask = doc
        .apply(add(
            rect(20, 0, 12, 48),
            Primitive::RedactBox {
                enabled: true,
                label: None,
            },
        ))
        .unwrap()
        .id
        .unwrap();
    let clean = cache.render_tile(&doc, src, 1, 0, Quality::Full).unwrap();
    assert_eq!(clean.bytes().as_ptr(), original);
    assert_eq!(cache.resident_bytes(), TILE_BYTES);
    doc.apply(Command::Move {
        id: mask,
        dx: 224,
        dy: 0,
    })
    .unwrap();
    let dirty = cache.render_tile(&doc, src, 1, 0, Quality::Full).unwrap();
    assert_ne!(dirty.row(10)[0], [200, 180, 120, 255]);
    assert_eq!(
        dirty.row(10)[0],
        render_frame(&doc, src, Quality::Full).unwrap().row(10)[256]
    );
    doc.undo().unwrap();
    assert_eq!(
        cache
            .render_tile(&doc, src, 1, 0, Quality::Full)
            .unwrap()
            .row(10)[0],
        [200, 180, 120, 255]
    );
}

#[test]
fn vector_layers_match_the_same_tile_grid_as_filters() {
    let canvas = rect(-40, 0, 520, 332);
    let mut pixels = MmapMut::map_anon(520 * 332 * 4).unwrap();
    for p in pixels.as_chunks_mut::<4>().0 {
        *p = [50, 80, 120, 255];
    }
    let src = snapshot(canvas, 2080, 11, &pixels);
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    let area = rect(7, 24, 470, 290);
    let mut cache = VisibleTileCache::new(4 * TILE_BYTES).unwrap();
    for primitive in [
        Primitive::Ellipse,
        Primitive::CurvedArrow {
            from: area.origin,
            control: PointI32 { x: 400, y: 287 },
            to: PointI32 { x: 474, y: 305 },
        },
        Primitive::Rect,
        Primitive::NumberedStep(23),
    ] {
        doc.apply(add(area, primitive)).unwrap();
        check_tiles(&doc, src, &mut cache, Quality::Full);
        doc.undo().unwrap();
    }
}
