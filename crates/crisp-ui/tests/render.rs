use cpui::{App, Color, Context, Frame, Offscreen, Rect, Sizing, Theme, Ui};

#[derive(Default)]
struct Borders {
    damage: Vec<Rect>,
    drawn: Vec<Rect>,
}

impl App for Borders {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.custom_area(0, Sizing::FILL, Sizing::FILL)
            .opaque()
            .damage(&self.damage);
    }

    fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
        let (x, y, w, h) = frame.damage_rect();
        self.drawn
            .push(Rect::new(x as f32, y as f32, w as f32, h as f32));
        frame.rect(rect, Color::hex(0x123456));
    }
}

#[test]
fn overlapping_strips_do_not_trigger_the_sixty_percent_fallback() {
    let mut ctx = Context::new(Theme::dark());
    let mut target = Offscreen::new(512., 288., 1.).unwrap();
    let mut app = Borders::default();
    ctx.frame(&mut target, &mut app);
    app.drawn.clear();
    app.damage = vec![Rect::new(0., 0., 410., 2.), Rect::new(0., 0., 2., 231.)];
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.drawn.len(), 2);
    assert_eq!(app.drawn.iter().map(|r| r.w * r.h).sum::<f32>(), 1278.);

    // A full region must remain disjoint even when coalescing extra rectangles.
    app.drawn.clear();
    app.damage = (0..18)
        .map(|i| Rect::new((i * 20) as f32, 40., 3., 2.))
        .collect();
    ctx.frame(&mut target, &mut app);
    assert_eq!(app.drawn.len(), 16);
    for (i, a) in app.drawn.iter().enumerate() {
        assert!(app.drawn[..i].iter().all(|b| {
            let r = a.intersect(*b);
            r.w <= 0. || r.h <= 0.
        }));
    }
    assert!(
        app.damage
            .iter()
            .all(|a| app.drawn.iter().any(|b| a.intersect(*b) == *a))
    );
}

#[test]
fn five_k_crossing_borders_only_paint_the_union() {
    let mut ctx = Context::new(Theme::dark());
    let mut target = cpui::MappedOffscreen::new(5120, 2880, 1).unwrap();
    let mut app = Borders::default();
    assert!(target.frame(&mut ctx, &mut app).drawn);
    app.drawn.clear();
    app.damage = vec![
        Rect::new(128., 96., 4096., 2.),
        Rect::new(128., 96., 2., 2304.),
    ];
    assert!(target.frame(&mut ctx, &mut app).drawn);
    assert_eq!(app.drawn.len(), 2);
    assert_eq!(
        app.drawn.iter().map(|r| r.w * r.h).sum::<f32>(),
        4096. * 2. + 2. * 2304. - 4.
    );
}

#[test]
fn native_overlay_policy_is_explicit() {
    let normal = cpui::Options::new("Normal");
    assert!(normal.focused && !normal.nonactivating && normal.layer_overlay.is_none());
    let overlay = normal.nonactivating().layer_overlay(Some(7));
    assert!(overlay.nonactivating && !overlay.focused && overlay.skip_taskbar);
    assert_eq!(overlay.layer_overlay, Some(Some(7)));
}

#[test]
fn opaque_bgra_respects_padding_clip_origin_and_invalid_layouts() {
    struct Blit;
    impl App for Blit {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.custom_area(0, Sizing::FILL, Sizing::FILL);
        }
        fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
            frame.rect(rect, Color::hex(0));
            let pixels = [
                1, 2, 3, 255, 4, 5, 6, 255, 99, 99, 7, 8, 9, 255, 10, 11, 12, 255,
            ];
            frame.bgra_opaque((-1., 0.), 2, 2, 10, &pixels, rect);
            frame.bgra_opaque((1., 0.), 2, 2, 10, &pixels, Rect::new(1., 1., 1., 1.));
            for stride in [7, 11, usize::MAX] {
                frame.bgra_opaque((0., 0.), 2, 2, stride, &pixels, rect);
            }
        }
    }
    let mut ctx = Context::new(Theme::dark());
    let mut target = Offscreen::new(2., 2., 1.).unwrap();
    ctx.frame(&mut target, &mut Blit);
    assert_eq!(
        target.snapshot().pixels,
        [0xff060504, 0xff000000, 0xff0c0b0a, 0xff090807]
    );
}

#[test]
fn overlay_preserves_srgb_samples_and_rejects_other_encodings() {
    use crisp_core::{ColorSpaceRef, Generation};
    use crisp_ipc::CaptureCommitAction;
    use crisp_ui::{editor::EditorOverlay, overlay::Overlay};
    use std::io::{BufReader, ErrorKind};

    let mut desc = crisp_ipc::probe::descriptor(Generation(1));
    (desc.width, desc.height, desc.stride, desc.byte_len) = (2, 2, 12, 24);
    let overlay = |color_space| {
        let mut bytes = memmap2::MmapMut::map_anon(desc.validate()?)?;
        for row in bytes.as_chunks_mut::<12>().0 {
            row[..8].copy_from_slice(&[35, 51, 234, 255, 5, 99, 12, 255]);
        }
        Overlay::from_mapping(
            crisp_ipc::SnapshotDesc {
                color_space,
                ..desc
            },
            bytes.make_read_only()?,
        )
    };
    for space in [
        ColorSpaceRef::DisplayP3,
        ColorSpaceRef::ExtendedLinearSrgb,
        ColorSpaceRef::Icc([0; 32]),
    ] {
        assert!(matches!(overlay(space), Err(e) if e.kind() == ErrorKind::Unsupported));
    }
    let source = overlay(ColorSpaceRef::Srgb).unwrap();
    let editor = EditorOverlay::from_overlay(source, vec![]).unwrap();
    assert_eq!(editor.picked_color(), "#EA3323");
    let copy = editor.export(CaptureCommitAction::CopyImage).unwrap();
    let png = std::fs::File::open(copy.dto.sanitized_png_path.as_ref().unwrap()).unwrap();
    let mut reader = png::Decoder::new(BufReader::new(png)).read_info().unwrap();
    let mut pixels = [0; 16];
    reader.next_frame(&mut pixels).unwrap();
    for &row in pixels.as_chunks::<8>().0 {
        assert_eq!(row, [234, 51, 35, 255, 12, 99, 5, 255]);
    }
}

#[test]
fn five_k_drag_repairs_three_mapped_buffers_exactly() {
    use cpui::MappedOffscreen;
    use crisp_ui::overlay::Overlay;
    let mut scene = Overlay::fixture().unwrap();
    let mut reference = scene.clone();
    let mut partial = MappedOffscreen::new(5120, 2880, 3).unwrap();
    let mut full = MappedOffscreen::new(5120, 2880, 1).unwrap();
    let mut a = Context::new(Theme::dark());
    let mut b = Context::new(Theme::dark());
    for n in 0..9 {
        let t = n as f32;
        let p = (4223. + 3. * t, 2399. + 2. * t);
        for app in [&mut scene, &mut reference] {
            app.select((128., 96.), p);
            app.segment((401. + t, 600. + t), (402. + t, 601. + t));
        }
        full.invalidate();
        assert!(partial.frame(&mut a, &mut scene).drawn);
        assert!(full.frame(&mut b, &mut reference).drawn);
        assert!(partial.pixels() == full.pixels(), "mismatch on frame {n}");
    }
    assert_eq!(scene.full_draws(), 3);
    assert_eq!(reference.full_draws(), 9);
    assert_eq!(partial.pixels().len(), 5120 * 2880);
}
