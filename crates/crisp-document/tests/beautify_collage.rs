#![forbid(unsafe_code)]

use crisp_core::{ColorSpaceRef, PixelFormat, PointI32, RectI32, SizeU32};
use crisp_document::*;
use memmap2::MmapMut;

const BLUE: [u8; 4] = [255, 0, 0, 255];
const RED: [u8; 4] = [0, 0, 255, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];

fn rect(x: i32, y: i32, width: u32, height: u32) -> RectI32 {
    RectI32 {
        origin: PointI32 { x, y },
        size: SizeU32 { width, height },
    }
}

fn snapshot(bounds: RectI32, data: &[u8], revision: u64) -> Snapshot<'_> {
    Snapshot::new(
        bounds,
        bounds.size.width as usize * 4,
        PixelFormat::Bgra8,
        ColorSpaceRef::Srgb,
        revision,
        data,
    )
    .unwrap()
}

fn image(w: u32, h: u32, sample: impl Fn(u32, u32) -> [u8; 4]) -> Image {
    let bounds = rect(-37, 5, w, h);
    let mut data = MmapMut::map_anon((w * h * 4) as usize).unwrap();
    for (i, p) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *p = sample(i as u32 % w, i as u32 / w);
    }
    render_frame(
        &AnnotationDocument::new(bounds).unwrap(),
        snapshot(bounds, &data, 1),
        Quality::Full,
    )
    .unwrap()
}

fn solid(w: u32, h: u32, color: [u8; 4]) -> Image {
    image(w, h, |_, _| color)
}

fn enabled() -> BeautifySpec {
    BeautifySpec {
        enabled: true,
        ..Default::default()
    }
}

#[test]
fn presets_and_custom_backdrops_preserve_the_original() {
    let src = solid(5, 5, GREEN);
    for preset in [
        BeautifyPreset::Sunset,
        BeautifyPreset::Ocean,
        BeautifyPreset::Slate,
        BeautifyPreset::Emerald,
        BeautifyPreset::CleanLight,
        BeautifyPreset::CleanDark,
    ] {
        let spec = preset.spec();
        let out = beautify(&src, &spec).unwrap();
        let center = spec.padding + 2;
        assert_eq!(out.row(center)[center as usize], GREEN);
        assert_eq!(out.row(0)[0][3], 255);
        assert_ne!(out.row(0)[0], GREEN);
    }
    let mut spec = BeautifySpec {
        padding: 2,
        ..enabled()
    };
    assert_eq!(beautify(&src, &spec).unwrap().row(0)[0], [0; 4]);
    spec.backdrop = BackdropSpec::Solid([200, 100, 50, 128]);
    assert_eq!(beautify(&src, &spec).unwrap().row(0)[0], [100, 50, 25, 128]);
    spec.backdrop = BackdropSpec::LinearGradient {
        angle_deg: 0.0,
        stops: vec![(0.0, BLUE), (0.5, RED), (1.0, GREEN)],
    };
    let gradient = beautify(&src, &spec).unwrap();
    assert_eq!(gradient.row(0)[0], BLUE);
    assert_eq!(gradient.row(0)[2], [128, 0, 128, 255]);
    assert_eq!(gradient.row(0)[4], RED);
    assert_eq!(gradient.row(0)[8], GREEN);
    spec.backdrop = BackdropSpec::RadialMesh {
        center: (0.0, 0.0),
        inner: BLUE,
        outer: RED,
        accent: Some(GREEN),
    };
    let mesh = beautify(&src, &spec).unwrap();
    assert_eq!(mesh.row(0)[0], BLUE);
    assert_eq!(mesh.row(0)[8], RED);
    assert_eq!(mesh.row(8)[8], GREEN);
    spec.enabled = false;
    assert_eq!(beautify(&src, &spec).unwrap().bytes(), src.bytes());
    assert_eq!(src.bounds(), rect(-37, 5, 5, 5));
    assert!(src.bytes().as_chunks::<4>().0.iter().all(|p| *p == GREEN));
}

#[test]
fn exact_aspects_center_an_unscaled_frame_and_antialias_premultiplied_corners() {
    let src = solid(37, 21, RED);
    for (aspect, w, h) in [
        (AspectPreset::Auto, 45, 29),
        (AspectPreset::Ratio16x9, 64, 36),
        (AspectPreset::Ratio4x3, 48, 36),
        (AspectPreset::Ratio1x1, 45, 45),
    ] {
        let out = beautify(
            &src,
            &BeautifySpec {
                padding: 4,
                corner_radius: 6,
                aspect,
                ..enabled()
            },
        )
        .unwrap();
        assert_eq!(out.bounds(), rect(0, 0, w, h));
        let x = ((w - 37) / 2) as usize;
        let y = (h - 21) / 2;
        assert_eq!(out.row(y)[x], [0; 4]);
        assert_eq!(out.row(y)[x + 6], RED);
        assert_eq!(out.row(y + 10)[x - 1], [0; 4]);
        assert_eq!(out.row(y + 10)[x..x + 37], [RED; 37]);
        assert_eq!(out.row(y + 10)[x + 37], [0; 4]);
        let aa = out.row(y + 1)[x + 1];
        assert!((1..255).contains(&aa[3]));
        assert_eq!(aa, [0, 0, aa[3], aa[3]]);
        assert_eq!(out.row(y + 19)[x + 35], aa);
    }
}

#[test]
fn shadow_matches_a_zero_padded_box_and_is_symmetric_even_at_clipped_edges() {
    let src = solid(13, 9, [0; 4]);
    let mut spec = BeautifySpec {
        padding: 5,
        shadow: Some(ShadowSpec {
            offset_x: 0,
            offset_y: 0,
            blur_radius: 2,
            spread: 1,
            color: BLUE,
        }),
        ..enabled()
    };
    let out = beautify(&src, &spec).unwrap();
    assert_eq!(out.row(9)[1], [0; 4]);
    assert_eq!(out.row(9)[2], [51, 0, 0, 51]);
    assert_eq!(out.row(9)[4], [153, 0, 0, 153]);
    assert_eq!(out.row(9)[6], BLUE);
    spec.corner_radius = 4;
    let rounded = beautify(&src, &spec).unwrap();
    for y in 0..19 {
        for x in 0..23 {
            assert_eq!(rounded.row(y)[x], rounded.row(18 - y)[22 - x]);
            assert_eq!(rounded.row(y)[x], rounded.row(18 - y)[x]);
        }
    }
    spec.padding = 0;
    let clipped = beautify(&src, &spec).unwrap();
    for y in 0..9 {
        assert_eq!(clipped.row(y), &rounded.row(y + 5)[5..18]);
    }
}

#[test]
fn badge_selects_each_corner_and_tiling_rotates_repeated_cjk_text() {
    let src = solid(192, 112, [0; 4]);
    let mut spec = enabled();
    for (corner, right, bottom) in [
        (WatermarkCorner::TopLeft, false, false),
        (WatermarkCorner::TopRight, true, false),
        (WatermarkCorner::BottomLeft, false, true),
        (WatermarkCorner::BottomRight, true, true),
    ] {
        spec.watermark = Some(WatermarkSpec::Badge {
            text: "图A".into(),
            corner,
            opacity: 0.5,
            font_scale: 2,
        });
        let out = beautify(&src, &spec).unwrap();
        let mut ink = 0;
        for y in 0..112 {
            for (x, p) in out.row(y).iter().enumerate() {
                if p[3] != 0 {
                    assert_eq!((x >= 96, y >= 56), (right, bottom));
                    assert!(p[3] <= 128);
                    ink += usize::from(*p == [128; 4]);
                }
            }
        }
        assert!(ink > 50);
    }
    let tiled = |angle_deg, opacity| {
        let mark = WatermarkSpec::Tiled {
            text: "稿".into(),
            angle_deg,
            spacing_x: 16,
            spacing_y: 12,
            opacity,
            font_scale: 1,
        };
        beautify(
            &src,
            &BeautifySpec {
                watermark: Some(mark),
                ..enabled()
            },
        )
        .unwrap()
    };
    let straight = tiled(0.0, 1.0);
    assert!(straight.row(56).contains(&[255; 4]));
    for y in 0..84 {
        assert_eq!(straight.row(y), straight.row(y + 28));
        assert_eq!(straight.row(y)[..160], straight.row(y)[32..]);
    }
    assert_ne!(straight.bytes(), tiled(-30.0, 1.0).bytes());
    assert_eq!(src.bytes(), tiled(45.0, 0.0).bytes());
}

#[test]
fn redaction_precedes_filters_corners_shadow_watermark_and_all_derived_outputs() {
    let canvas = rect(-200, -80, 360, 200);
    let crop = rect(-190, -70, 320, 160);
    let secret = rect(-190, -70, 45, 32);
    let mut doc = AnnotationDocument::new(canvas).unwrap();
    doc.apply(Command::Crop(crop)).unwrap();
    for (bounds, primitive) in [
        (
            secret,
            Primitive::RedactBox {
                enabled: true,
                label: Some("private".into()),
            },
        ),
        (
            rect(-190, -70, 65, 60),
            Primitive::GaussianBlur { radius: 4 },
        ),
    ] {
        doc.apply(Command::Add {
            bounds,
            primitive,
            style: Style {
                color: [32, 16, 8, 0],
                stroke_width: 1,
            },
        })
        .unwrap();
    }
    let revision = doc.scene_revision();
    let span = |text: &str, r| OcrSpan {
        text: text.into(),
        bounds: OcrBounds::Pixels(r),
    };
    let ocr = [
        span("hidden value", secret),
        span("intersects", rect(-146, -39, 20, 10)),
        span("keep", rect(-80, 0, 32, 16)),
    ];
    let metadata = DocumentMetadata {
        title: Some("private title".into()),
        ..Default::default()
    };
    let spec = BeautifySpec {
        padding: 20,
        corner_radius: 30,
        aspect: AspectPreset::Ratio16x9,
        shadow: Some(ShadowSpec {
            offset_x: -3,
            offset_y: -3,
            blur_radius: 9,
            ..Default::default()
        }),
        watermark: Some(WatermarkSpec::Tiled {
            text: "草稿".into(),
            angle_deg: -30.0,
            spacing_x: 45,
            spacing_y: 37,
            opacity: 0.4,
            font_scale: 1,
        }),
        ..enabled()
    };
    let run = |secret_color: [u8; 4], id| {
        let mut data = MmapMut::map_anon(360 * 200 * 4).unwrap();
        for (i, p) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let pos = canvas
                .origin
                .checked_offset((i % 360) as i32, (i / 360) as i32)
                .unwrap();
            *p = if secret.contains(pos) {
                secret_color
            } else {
                GREEN
            };
        }
        let input = || ExportInput {
            source: snapshot(canvas, &data, id),
            ocr: &ocr,
            metadata: Some(&metadata),
        };
        let out = export_secure_beautified(&doc, input(), &spec).unwrap();
        let plain = export_secure(&doc, input()).unwrap();
        assert_eq!(plain.image().row(0)[0], [32, 16, 8, 255]);
        assert!(out.image().bytes() == beautify(plain.image(), &spec).unwrap().bytes());
        assert_eq!(out.image().bounds(), rect(0, 0, 368, 207));
        assert_eq!(out.ocr(), [span("keep", rect(134, 93, 32, 16))]);
        assert_eq!(out.thumbnail().bounds(), rect(0, 0, 256, 144));
        for y in 0..144 {
            let src = out.image().row((2 * y + 1) * 207 / 288);
            for (x, p) in out.thumbnail().row(y).iter().enumerate() {
                assert_eq!(*p, src[(2 * x + 1) * 368 / 512]);
            }
        }
        let mut png = vec![];
        out.write_png(&mut png).unwrap();
        assert!(is_flat_png(&png, out.image().bounds().size));
        assert!(out.verify(&doc, &ocr, &png).unwrap());
        assert_eq!(doc.scene_revision(), revision);
        assert_eq!(data.as_chunks::<4>().0[10 * 360 + 10], secret_color);
        (out, png)
    };
    let (a, mut png_a) = run(BLUE, 1);
    let (b, png_b) = run(RED, 2);
    assert!(a.image().bytes() == b.image().bytes());
    assert!(a.thumbnail().bytes() == b.thumbnail().bytes());
    assert!(png_a == png_b);
    png_a.push(0);
    assert!(!a.verify(&doc, &ocr, &png_a).unwrap());
    doc.undo().unwrap();
    assert!(!b.verify(&doc, &ocr, &png_b).unwrap());
}

#[test]
fn invalid_presentation_parameters_fail_without_allocating_oversized_surfaces() {
    let src = solid(3, 4, GREEN);
    for spec in [
        BeautifySpec {
            padding: u32::MAX,
            ..enabled()
        },
        BeautifySpec {
            padding: 9000,
            ..enabled()
        },
        BeautifySpec {
            shadow: Some(ShadowSpec {
                blur_radius: u32::MAX,
                ..Default::default()
            }),
            ..enabled()
        },
        BeautifySpec {
            backdrop: BackdropSpec::LinearGradient {
                angle_deg: 0.0,
                stops: vec![],
            },
            ..enabled()
        },
        BeautifySpec {
            backdrop: BackdropSpec::LinearGradient {
                angle_deg: 0.0,
                stops: vec![(0.5, RED), (0.1, BLUE)],
            },
            ..enabled()
        },
        BeautifySpec {
            backdrop: BackdropSpec::RadialMesh {
                center: (f32::NAN, 0.5),
                inner: BLUE,
                outer: GREEN,
                accent: None,
            },
            ..enabled()
        },
        BeautifySpec {
            watermark: Some(WatermarkSpec::Badge {
                text: "x".into(),
                corner: WatermarkCorner::BottomRight,
                opacity: 1.0,
                font_scale: 0,
            }),
            ..enabled()
        },
    ] {
        assert!(matches!(beautify(&src, &spec), Err(Error::Geometry)));
    }
}

fn check_layout(out: &Image, w: u32, h: u32, frames: &[(RectI32, [u8; 4])]) {
    assert_eq!(out.bounds(), rect(0, 0, w, h));
    for y in 0..h {
        for (x, pixel) in out.row(y).iter().enumerate() {
            let p = PointI32 {
                x: x as i32,
                y: y as i32,
            };
            let expected = frames
                .iter()
                .find(|(r, _)| r.contains(p))
                .map_or([0; 4], |(_, color)| *color);
            assert_eq!(*pixel, expected, "{p:?}");
        }
    }
}

#[test]
fn mixed_size_strips_respect_alignment_gap_and_padding() {
    let a = solid(8, 4, BLUE);
    let b = solid(3, 9, RED);
    for (align, shift) in [(Align::Start, 0), (Align::Center, 2), (Align::End, 5)] {
        let mut options = CollageOptions {
            layout: CollageLayout::HorizontalStrip { align },
            gap: 2,
            padding: 1,
            ..Default::default()
        };
        check_layout(
            &compose_collage(&[&a, &b], &options).unwrap(),
            15,
            11,
            &[(rect(1, 1 + shift, 8, 4), BLUE), (rect(11, 1, 3, 9), RED)],
        );
        options.layout = CollageLayout::VerticalStrip { align };
        check_layout(
            &compose_collage(&[&a, &b], &options).unwrap(),
            10,
            17,
            &[(rect(1, 1, 8, 4), BLUE), (rect(1 + shift, 7, 3, 9), RED)],
        );
    }
}

#[test]
fn grids_center_mixed_inputs_in_uniform_or_independent_tracks_and_leave_holes_empty() {
    let inputs = [
        solid(6, 2, BLUE),
        solid(2, 4, RED),
        solid(2, 2, GREEN),
        solid(4, 2, RED),
        solid(2, 2, BLUE),
    ];
    let render = |columns, uniform_cell| {
        compose_collage(
            &inputs.each_ref(),
            &CollageOptions {
                layout: CollageLayout::Grid {
                    columns,
                    uniform_cell,
                },
                gap: 1,
                padding: 2,
                ..Default::default()
            },
        )
        .unwrap()
    };
    check_layout(
        &render(2, false),
        15,
        14,
        &[
            (rect(2, 3, 6, 2), BLUE),
            (rect(10, 2, 2, 4), RED),
            (rect(4, 7, 2, 2), GREEN),
            (rect(9, 7, 4, 2), RED),
            (rect(4, 10, 2, 2), BLUE),
        ],
    );
    check_layout(
        &render(3, true),
        24,
        13,
        &[
            (rect(2, 3, 6, 2), BLUE),
            (rect(11, 2, 2, 4), RED),
            (rect(18, 3, 2, 2), GREEN),
            (rect(3, 8, 4, 2), RED),
            (rect(11, 8, 2, 2), BLUE),
        ],
    );
}

#[test]
fn bento_preserves_the_hero_and_fits_the_secondary_stack_without_cropping() {
    let hero = solid(20, 14, BLUE);
    let wide = solid(20, 10, RED);
    let tall = solid(6, 18, GREEN);
    let options = CollageOptions {
        layout: CollageLayout::BentoHeroLeft,
        padding: 1,
        gap: 2,
        ..Default::default()
    };
    check_layout(
        &compose_collage(&[&hero, &wide, &tall], &options).unwrap(),
        34,
        16,
        &[
            (rect(1, 1, 20, 14), BLUE),
            (rect(23, 1, 10, 5), RED),
            (rect(27, 8, 2, 6), GREEN),
        ],
    );
    check_layout(
        &compose_collage(&[&hero], &options).unwrap(),
        22,
        16,
        &[(rect(1, 1, 20, 14), BLUE)],
    );
}

#[test]
fn dimension_limit_integrates_fractional_areas_and_scales_all_geometry_once() {
    let src = image(3, 1, |x, _| [BLUE, [0; 4], RED][x as usize]);
    let out = compose_collage(
        &[&src],
        &CollageOptions {
            max_dimension: Some(2),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(out.bounds(), rect(0, 0, 2, 1));
    assert_eq!(out.row(0), &[[170, 0, 0, 170], [0, 0, 170, 170]]);

    let checker = image(12, 8, |x, y| if (x + y) % 2 == 0 { RED } else { BLUE });
    let small = solid(8, 4, GREEN);
    let options = CollageOptions {
        max_dimension: Some(14),
        padding: 2,
        gap: 4,
        ..Default::default()
    };
    let scaled = compose_collage(&[&checker, &small], &options).unwrap();
    check_layout(
        &scaled,
        14,
        6,
        &[
            (rect(1, 1, 6, 4), [128, 0, 128, 255]),
            (rect(9, 2, 4, 2), GREEN),
        ],
    );
}

#[test]
fn shadows_stay_behind_all_cards_and_rounded_corners_show_the_backdrop() {
    let a = solid(20, 20, BLUE);
    let b = solid(20, 20, RED);
    let options = CollageOptions {
        corner_radius: 6,
        padding: 3,
        gap: 2,
        backdrop: BackdropSpec::Solid(GREEN),
        shadow: Some(ShadowSpec {
            offset_x: -5,
            offset_y: 2,
            blur_radius: 0,
            spread: 0,
            color: [0, 0, 0, 255],
        }),
        ..Default::default()
    };
    let out = compose_collage(&[&a, &b], &options).unwrap();
    assert_eq!(out.row(3)[3], GREEN);
    let edge = out.row(4)[4];
    assert!(edge[0] > 0 && edge[1] > 0 && edge[0] + edge[1] == 255);
    assert_eq!(out.row(12)[22], BLUE);
    assert_eq!(out.row(12)[23], [0, 0, 0, 255]);
    assert_eq!(out.row(12)[25], RED);
    assert_eq!(out.row(12)[45], GREEN);
}

#[test]
fn collage_rejects_invalid_and_overflowing_layouts() {
    let a = solid(3, 3, BLUE);
    assert!(compose_collage(&[], &CollageOptions::default()).is_err());
    for options in [
        CollageOptions {
            layout: CollageLayout::Grid {
                columns: 0,
                uniform_cell: true,
            },
            ..Default::default()
        },
        CollageOptions {
            gap: u32::MAX,
            ..Default::default()
        },
        CollageOptions {
            padding: u32::MAX,
            ..Default::default()
        },
        CollageOptions {
            layout: CollageLayout::BentoHeroLeft,
            gap: u32::MAX,
            ..Default::default()
        },
        CollageOptions {
            max_dimension: Some(0),
            ..Default::default()
        },
        CollageOptions {
            max_dimension: Some(1),
            ..Default::default()
        },
        CollageOptions {
            max_dimension: Some(u32::MAX),
            ..Default::default()
        },
    ] {
        assert!(matches!(
            compose_collage(&[&a, &a, &a], &options),
            Err(Error::Geometry)
        ));
    }
}
