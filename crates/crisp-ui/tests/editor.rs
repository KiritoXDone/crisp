#![forbid(unsafe_code)]
use cpui::{Context, MappedOffscreen, Shortcut, Theme};
use crisp_capture::{Detection, Direction};
use crisp_core::{Generation, PointI32, RectI32, SizeU32};
use crisp_document::Primitive;
use crisp_ipc::{CaptureCommitAction, PiiBoxDto, WindowCandidateDto};
use crisp_ui::{
    editor::{ColorFormat, EditorOverlay, Tool, hsl, oklch},
    overlay::Overlay,
};
use std::{fs, io::Cursor, path::Path};

fn p(x: i32, y: i32) -> PointI32 {
    PointI32 { x, y }
}
fn rect(x: i32, y: i32, width: u32, height: u32) -> RectI32 {
    RectI32 {
        origin: p(x, y),
        size: SizeU32 { width, height },
    }
}

fn editor() -> EditorOverlay {
    editor_with_windows(vec![WindowCandidateDto {
        id: 1,
        title: "Window".into(),
        bounds: rect(-90, -30, 200, 180),
    }])
}

fn editor_with_windows(windows: Vec<WindowCandidateDto>) -> EditorOverlay {
    let mut d = crisp_ipc::probe::descriptor(Generation(1));
    d.physical_origin = p(-100, -40);
    d.width = 320;
    d.height = 240;
    d.stride = 4 * d.width + 16;
    d.byte_len = u64::from(d.stride * d.height);
    let mut bytes = memmap2::MmapMut::map_anon(d.validate().unwrap()).unwrap();
    for (y, row) in bytes.chunks_exact_mut(d.stride as usize).enumerate() {
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            pixel.copy_from_slice(if (100..120).contains(&x) && (40..60).contains(&y) {
                &[12, 34, 251, 255]
            } else {
                &[230, 231, 232, 255]
            });
        }
    }
    let overlay = Overlay::from_mapping(d, bytes.make_read_only().unwrap()).unwrap();
    EditorOverlay::from_overlay(overlay, windows).unwrap()
}

fn gesture(e: &mut EditorOverlay, tool: Tool, a: PointI32, b: PointI32) {
    e.set_tool(tool);
    e.pointer_down(a);
    e.pointer_move(b);
    e.pointer_up(b).unwrap();
}

#[test]
fn shift_updates_a_stationary_crop_and_only_constrains_corner_handles() {
    let mut e = editor();
    let mut ctx = Context::new(Theme::dark());
    let mut screen = cpui::Offscreen::new(320., 240., 1.).unwrap();
    ctx.input.pointer = Some((70., 55.));
    ctx.input.down = true;
    ctx.input.pressed = true;
    ctx.frame(&mut screen, &mut e);
    ctx.input.pointer = Some((170., 89.));
    ctx.frame(&mut screen, &mut e);
    let square = rect(-30, 15, 101, 101);
    let free = rect(-30, 15, 101, 35);
    assert_eq!(e.selection(), Some(free));
    for shift in [true, false, true] {
        ctx.input.shift = shift;
        ctx.frame(&mut screen, &mut e);
        assert_eq!(e.selection(), Some(if shift { square } else { free }));
    }
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut screen, &mut e);
    assert_eq!(e.selection(), Some(square));

    // Top-left handle. Available height limits the 1:1 crop.
    ctx.input.drag_samples.push((70., 55.));
    ctx.input.pointer = Some((0., 26.));
    ctx.input.pressed = true;
    ctx.input.released = true;
    ctx.frame(&mut screen, &mut e);
    assert_eq!(e.selection(), Some(rect(-85, -40, 156, 156)));
    // The right edge keeps its height, even with Shift held.
    ctx.input.drag_samples.push((171., 78.));
    ctx.input.pointer = Some((181., 91.));
    ctx.input.pressed = true;
    ctx.input.released = true;
    ctx.frame(&mut screen, &mut e);
    assert_eq!(e.selection(), Some(rect(-85, -40, 166, 156)));
}

#[test]
fn shift_constrains_shapes_and_clips_snapped_rays_on_a_signed_display() {
    let mut e = editor();
    e.select_monitor();
    let mut ctx = Context::new(Theme::dark());
    let mut screen = cpui::Offscreen::new(320., 240., 1.).unwrap();
    let mut draw = |tool, from, to| {
        e.set_tool(tool);
        ctx.input.shift = true;
        ctx.input.drag_samples.push(from);
        ctx.input.pointer = Some(to);
        ctx.input.pressed = true;
        ctx.input.released = true;
        ctx.frame(&mut screen, &mut e);
        e.document().layers().last().unwrap().clone()
    };
    for tool in [Tool::Rect, Tool::Ellipse, Tool::Spotlight] {
        let layer = draw(tool, (170., 120.), (10., 85.));
        assert_eq!(layer.bounds, rect(-50, -40, 121, 121));
    }
    for tool in [Tool::Line, Tool::Arrow, Tool::CurvedArrow] {
        for (end, degrees) in [
            ((250., 121.), 0.),
            ((250., 146.), 15.),
            ((250., 181.), 30.),
            ((72., 42.), -135.),
            ((125., 10.), -105.),
            ((149., 230.), 90.),
            ((319., 230.), 30.),
        ] {
            let layer = draw(tool, (150., 120.), end);
            let (from, to) = match layer.primitive {
                Primitive::Line { from, to }
                | Primitive::Arrow { from, to }
                | Primitive::CurvedArrow { from, to, .. } => (from, to),
                _ => panic!("wrong tool {tool:?}"),
            };
            assert_eq!(from, p(50, 80));
            assert!(rect(-100, -40, 320, 240).contains(to));
            let angle = f64::from(to.y - from.y)
                .atan2(f64::from(to.x - from.x))
                .to_degrees();
            assert!((angle - degrees).abs() < 0.5, "{tool:?} {end:?} {angle}");
        }
    }
}

#[test]
fn smart_hover_click_lock_eight_handles_and_nudge() {
    let mut e = editor();
    assert_eq!(e.hover(p(180, 170)).unwrap().source, Detection::Display);
    assert_eq!(e.hover(p(-50, 10)).unwrap().source, Detection::Window);
    let edge = e.hover(p(10, 10)).unwrap();
    assert_eq!(edge.source, Detection::ImageEdge);
    assert_eq!(edge.bounds, rect(0, 0, 20, 20));
    e.pointer_down(p(10, 10));
    assert!(e.hover(p(-50, 10)).is_none());
    e.pointer_up(p(10, 10)).unwrap();
    assert_eq!(e.selection(), Some(edge.bounds));
    assert!(e.hover(p(-50, 10)).is_none());
    gesture(&mut e, Tool::Select, p(70, 90), p(-70, -10));
    assert_eq!(e.selection(), Some(rect(-70, -10, 141, 101)));
    assert_eq!(e.nudge(Direction::Left, false).unwrap().origin, p(-71, -10));
    assert_eq!(e.nudge(Direction::Down, true).unwrap().origin, p(-71, 0));
    for x in [-70, 0, 71] {
        for y in [-10, 40, 91] {
            if (x, y) == (0, 40) {
                continue;
            }
            let mut e = editor();
            gesture(&mut e, Tool::Select, p(-70, -10), p(70, 90));
            gesture(&mut e, Tool::Select, p(x, y), p(x + 3, y + 7));
            let r = e.selection().unwrap();
            assert_eq!(
                r.origin,
                p(
                    if x == -70 { -67 } else { -70 },
                    if y == -10 { -3 } else { -10 }
                )
            );
            assert_eq!(
                r.size.width,
                match x {
                    -70 => 138,
                    0 => 141,
                    _ => 144,
                }
            );
            assert_eq!(
                r.size.height,
                match y {
                    -10 => 94,
                    40 => 101,
                    _ => 108,
                }
            );
        }
    }
}

#[test]
fn every_tool_creates_one_reversible_layer_and_preserves_pointer_samples() {
    use Tool::*;
    let mut e = editor();
    e.select_monitor();
    e.set_color([45, 23, 89]);
    e.set_stroke_width(4);
    for tool in [
        Rect,
        Ellipse,
        Line,
        Arrow,
        CurvedArrow,
        FreehandPen,
        Highlighter,
        Text,
        NumberedStep,
        Mosaic,
        GaussianBlur,
        Spotlight,
        RedactBox,
    ] {
        e.set_tool(tool);
        e.pointer_down(p(4, 6));
        if tool == Text {
            e.text_buffer().push_str("截图 · 한글 · A");
            e.commit_text().unwrap();
        } else {
            e.pointer_move(p(80, 28));
            e.pointer_move(p(12, 44));
            e.pointer_up(p(30, 40)).unwrap();
        }
        let node = e.document().layers().last().unwrap();
        assert_eq!(
            node.style.stroke_width,
            if tool == Highlighter { 12 } else { 4 }
        );
        match (tool, &node.primitive) {
            (Rect, Primitive::Rect) => assert_eq!(node.style.color, [89, 23, 45, 255]),
            (Ellipse, Primitive::Ellipse)
            | (Line, Primitive::Line { .. })
            | (Arrow, Primitive::Arrow { .. })
            | (CurvedArrow, Primitive::CurvedArrow { .. })
            | (NumberedStep, Primitive::NumberedStep(1))
            | (Mosaic, Primitive::Mosaic { .. })
            | (GaussianBlur, Primitive::GaussianBlur { .. })
            | (Spotlight, Primitive::Spotlight)
            | (RedactBox, Primitive::RedactBox { enabled: true, .. }) => {}
            (FreehandPen, Primitive::FreehandPen(s)) | (Highlighter, Primitive::Highlighter(s)) => {
                assert_eq!(
                    s.iter().map(|v| v.position).collect::<Vec<_>>(),
                    [p(4, 6), p(80, 28), p(12, 44), p(30, 40)]
                );
            }
            (Text, Primitive::Text { text, .. }) => assert_eq!(text.as_ref(), "截图 · 한글 · A"),
            _ => panic!("wrong layer {node:?}"),
        }
    }
    assert_eq!(e.document().undo_len(), 13);
    for _ in 0..13 {
        e.undo()
    }
    assert!(e.document().layers().is_empty());
    for _ in 0..13 {
        e.redo()
    }
    assert_eq!(e.document().layers().len(), 13);
    e.export(CaptureCommitAction::SavePng(None)).unwrap();
    for _ in 0..110 {
        gesture(&mut e, NumberedStep, p(5, 4), p(5, 4));
    }
    assert_eq!(
        e.document().layers().last().unwrap().primitive,
        Primitive::NumberedStep(111)
    );
    assert_eq!(e.document().undo_len(), 123);
}

#[test]
fn picker_reference_primaries_neutrals_and_padded_bgra() {
    let red = [255, 0, 0];
    assert_eq!(ColorFormat::Hex.format(red), "#FF0000");
    assert_eq!(ColorFormat::Rgb.format(red), "rgb(255, 0, 0)");
    assert_eq!(ColorFormat::Hsl.format(red), "hsl(0, 100%, 50%)");
    assert_eq!(ColorFormat::Hsl.format([128; 3]), "hsl(0, 0%, 50.2%)");
    assert_eq!(ColorFormat::Oklch.format([255; 3]), "oklch(100% 0 0)");
    assert_eq!(ColorFormat::Oklch.format([0; 3]), "oklch(0% 0 0)");
    assert_eq!(ColorFormat::Oklch.format(red), "oklch(62.8% 0.2577 29.2)");
    assert_eq!(hsl(red), [0., 100., 50.]);
    assert_eq!(hsl([0, 255, 0]), [120., 100., 50.]);
    assert_eq!(hsl([0, 0, 255]), [240., 100., 50.]);
    assert_eq!(hsl([255; 3]), [0., 0., 100.]);
    for (input, expected) in [
        (red, [0.627955, 0.257683, 29.2339]),
        ([0, 255, 0], [0.866440, 0.294827, 142.4953]),
        ([0, 0, 255], [0.452014, 0.313214, 264.052]),
        ([255; 3], [1., 0., 0.]),
        ([0; 3], [0.; 3]),
    ] {
        for (v, want) in oklch(input).into_iter().zip(expected) {
            assert!((v - want).abs() < 0.001);
        }
    }
    let mut e = editor();
    e.hover(p(0, 0));
    for prefix in ["#FB220C", "rgb(", "hsl(", "oklch(", "#FB220C"] {
        assert!(e.picked_color().starts_with(prefix));
        e.cycle_color();
    }
}

#[test]
fn solid_mask_preview_layer_and_export_use_the_same_opaque_color_without_recoloring_pen() {
    let mut e = editor();
    gesture(&mut e, Tool::Select, p(-60, -10), p(59, 79));
    e.set_color([5, 6, 7]);
    e.set_tool(Tool::RedactBox);
    e.set_color([26, 123, 206]);
    let mut ctx = Context::new(Theme::dark());
    let mut screen = cpui::Offscreen::new(320., 240., 1.).unwrap();
    e.pointer_down(p(-70, -20));
    e.pointer_move(p(20, 30));
    ctx.frame(&mut screen, &mut e);
    assert_eq!(screen.snapshot().pixels[66 * 320 + 110], 0xff1a7bce);
    e.pointer_up(p(20, 30)).unwrap();
    ctx.frame(&mut screen, &mut e);
    assert_eq!(screen.snapshot().pixels[66 * 320 + 110], 0xff1a7bce);
    let layer = &e.document().layers()[0];
    assert_eq!(layer.bounds, rect(-60, -10, 81, 41));
    assert_eq!(layer.style.color, [206, 123, 26, 255]);
    let file = e.export(CaptureCommitAction::CopyImage).unwrap();
    let png = fs::read(file.dto.sanitized_png_path.as_ref().unwrap()).unwrap();
    let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
    let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut bytes).unwrap();
    assert_eq!((info.width, info.height), (120, 90));
    for y in 0..90 {
        for x in 0..120 {
            let offset = 4 * (y * 120 + x);
            let expected = if x < 81 && y < 41 {
                [26, 123, 206, 255]
            } else {
                [232, 231, 230, 255]
            };
            assert_eq!(bytes[offset..offset + 4], expected);
        }
    }
    gesture(&mut e, Tool::Rect, p(28, 35), p(40, 47));
    assert_eq!(e.document().layers()[1].style.color, [7, 6, 5, 255]);
    gesture(&mut e, Tool::RedactBox, p(35, 40), p(52, 49));
    assert_eq!(e.document().layers()[2].style.color, [206, 123, 26, 255]);
}

#[test]
fn pii_intersects_signed_selection_skips_invalid_and_empty_hits_and_undoes_one_batch() {
    let mut e = editor();
    let hit = |x, y, w, h| PiiBoxDto {
        kind: "secret".into(),
        preserved_label: None,
        x,
        y,
        w,
        h,
    };
    let hits = [
        hit(0., 0., 0.25, 0.25),
        hit(0.375, 0.375, 0.25, 0.25),
        hit(0.5, 0.25, 0.25, 0.125),
        hit(0.75, 0.75, 0.125, 0.125),
        hit(f64::NAN, 0.25, 0.125, 0.125),
        hit(0.25, 0.25, 0., 0.125),
        hit(0.25, 0.25, 0.125, -0.125),
    ];
    assert_eq!(e.auto_redact(&hits).unwrap(), 0);
    e.hover(p(0, 0));
    assert!(e.candidate().is_some());
    assert_eq!(e.auto_redact(&hits).unwrap(), 0);
    gesture(&mut e, Tool::Select, p(-60, -10), p(59, 79));
    e.set_tool(Tool::RedactBox);
    e.set_color([255, 255, 255]);
    gesture(&mut e, Tool::RedactBox, p(-8, 3), p(8, 17));
    assert_eq!(e.auto_redact(&hits).unwrap(), 2);
    assert_eq!(e.document().undo_len(), 2);
    let layers = e.document().layers().to_vec();
    assert_eq!(layers[1].bounds, rect(-60, -10, 40, 30));
    assert_eq!(layers[2].bounds, rect(20, 50, 40, 30));
    assert!(layers.iter().all(|layer| layer.style.color == [255; 4]));
    e.undo();
    assert_eq!(e.document().layers(), &layers[..1]);
    assert_eq!(e.auto_redact(&hits[2..]).unwrap(), 0);
    assert_eq!(e.document().redo_len(), 1);
    e.redo();
    assert_eq!(e.document().layers(), layers);
}

#[test]
fn secure_crop_masks_before_filtering_and_cleans_up_after_ack() {
    let mut e = editor();
    gesture(&mut e, Tool::Select, p(-5, -5), p(24, 24));
    gesture(&mut e, Tool::GaussianBlur, p(-5, -5), p(24, 24));
    gesture(&mut e, Tool::RedactBox, p(0, 0), p(19, 19));
    e.undo();
    assert_eq!(e.document().layers().len(), 1);
    e.redo();
    let commit = e.export(CaptureCommitAction::CopyImage).unwrap();
    assert_eq!(commit.dto.crop, rect(-5, -5, 30, 30));
    let path = Path::new(commit.dto.sanitized_png_path.as_ref().unwrap()).to_owned();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    let bytes = fs::read(&path).unwrap();
    let mut chunks = &bytes[8..];
    while !chunks.is_empty() {
        let len = u32::from_be_bytes(chunks[..4].try_into().unwrap()) as usize;
        assert!(matches!(&chunks[4..8], b"IHDR" | b"IDAT" | b"IEND"));
        chunks = &chunks[12 + len..];
    }
    let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
    let mut data = [0; 30 * 30 * 4];
    let info = reader.next_frame(&mut data).unwrap();
    assert_eq!((info.width, info.height), (30, 30));
    for (i, rgba) in data.as_chunks::<4>().0.iter().enumerate() {
        assert!(
            rgba[0] <= 232 && rgba[0].abs_diff(rgba[2]) <= 3,
            "secret color escaped through the blur halo"
        );
        if (5..25).contains(&(i % 30)) && (5..25).contains(&(i / 30)) {
            assert_eq!(*rgba, [0, 0, 0, 255]);
        }
    }
    e.pointer_move(p(4, 4));
    assert_eq!(e.picked_color(), "#FB220C");
    assert_eq!(e.document().undo_len(), 2);
    drop(commit);
    assert!(!path.exists());
}

#[test]
fn partial_editor_draws_match_full_frames_through_three_buffers() {
    let base = Overlay::fixture().unwrap();
    let mut a = EditorOverlay::from_overlay(base.clone(), vec![]).unwrap();
    let mut b = EditorOverlay::from_overlay(base, vec![]).unwrap();
    let mut partial = MappedOffscreen::new(5120, 2880, 3).unwrap();
    let mut full = MappedOffscreen::new(5120, 2880, 1).unwrap();
    let mut ca = Context::new(Theme::dark());
    let mut cb = Context::new(Theme::dark());
    for n in 0..16 {
        for e in [&mut a, &mut b] {
            match n {
                0 => gesture(e, Tool::Select, p(128, 96), p(4223, 2399)),
                1 => e.pointer_down(p(4224, 2400)),
                2..=6 => e.pointer_move(p(4224 + n * 3, 2400 + n * 2)),
                7 => e.pointer_up(p(4245, 2414)).unwrap(),
                8 => gesture(e, Tool::Rect, p(233, 192), p(355, 440)),
                9 => gesture(e, Tool::RedactBox, p(245, 209), p(332, 265)),
                12 => gesture(e, Tool::Rect, p(32, 42), p(4820, 2590)),
                13 => gesture(e, Tool::Arrow, p(100, 103), p(4822, 2620)),
                14 => e.undo(),
                15 => e.undo(),
                _ => {}
            }
        }
        if (10..=11).contains(&n) {
            let key = if n == 10 {
                Shortcut::command('z')
            } else {
                Shortcut::command('z').shift()
            };
            ca.input.push_shortcut(key);
            cb.input.push_shortcut(key);
        }
        full.invalidate();
        assert!(partial.frame(&mut ca, &mut a).drawn, "frame {n}");
        full.frame(&mut cb, &mut b);
        if let Some(i) = partial
            .pixels()
            .iter()
            .zip(full.pixels())
            .position(|(x, y)| x != y)
        {
            panic!(
                "frame {n} ({},{}) {:08x} vs {:08x} len {} {}",
                i % 5120,
                i / 5120,
                partial.pixels()[i],
                full.pixels()[i],
                a.document().layers().len(),
                b.document().layers().len()
            );
        }
        if (10..=11).contains(&n) {
            assert_eq!(a.document().layers().len(), (n - 9) as usize);
        }
    }
    assert_eq!(a.full_draws(), 3);
}

#[test]
fn tab_cycles_color_after_lock_and_copy_expires_cleanly() {
    use std::time::{Duration, Instant};
    let mut e = editor();
    let mut ctx = Context::new(Theme::dark());
    let mut screen = cpui::Offscreen::new(320., 240., 1.).unwrap();
    e.select_monitor();
    ctx.input.pointer = Some((103., 42.));
    let mut now = Instant::now();
    for format in [
        ColorFormat::Hex,
        ColorFormat::Rgb,
        ColorFormat::Hsl,
        ColorFormat::Oklch,
        ColorFormat::Hex,
    ] {
        ctx.input.time = Some(now);
        ctx.frame(&mut screen, &mut e);
        let expected = format.format([251, 34, 12]);
        assert_eq!(e.picked_color(), expected);
        let before = screen.snapshot().pixels.clone();
        ctx.input.push_shortcut(Shortcut::new('c'));
        let copied = ctx.frame(&mut screen, &mut e);
        assert_eq!(copied.clipboard.as_deref(), Some(expected.as_str()));
        assert_eq!(e.picked_color(), expected);
        assert!(screen.snapshot().pixels != before);
        now += Duration::from_secs(2);
        ctx.input.time = Some(now);
        ctx.frame(&mut screen, &mut e);
        assert!(screen.snapshot().pixels == before);
        ctx.input.push_key(cpui::Key::Tab);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn hovering_an_empty_desktop_accepts_escape_without_refocusing_on_repaint() {
    let mut e = editor();
    let mut ctx = Context::new(Theme::dark());
    ctx.set_window_focused(false);
    let mut screen = cpui::Offscreen::new(320., 240., 1.).unwrap();
    assert!(!ctx.frame(&mut screen, &mut e).focus_window);
    // Outside the fixture window and its image edges, only the monitor remains.
    ctx.input.pointer = Some((286., 215.));
    let hover = ctx.frame(&mut screen, &mut e);
    assert_eq!(e.candidates().len(), 1);
    assert!(hover.focus_window);
    assert!(!ctx.frame(&mut screen, &mut e).focus_window);
    ctx.set_window_focused(true);
    ctx.input.push_key(cpui::Key::Escape);
    ctx.frame(&mut screen, &mut e);
    assert!(matches!(
        e.take_outcome(),
        Some(crisp_ui::editor::EditorOutcome::Cancel)
    ));
}

#[test]
fn cpui_composition_color_copy_and_action_bar_use_one_window() {
    use crisp_ui::editor::EditorOutcome;
    let mut e = editor();
    e.select_monitor();
    let mut ctx = Context::new(Theme::dark());
    let mut screen = cpui::Offscreen::new(320., 240., 1.).unwrap();
    ctx.frame(&mut screen, &mut e);
    ctx.input.push_shortcut(Shortcut::new('c'));
    assert_eq!(
        ctx.frame(&mut screen, &mut e).clipboard.as_deref(),
        Some("#E8E7E6")
    );
    assert_eq!(e.picked_color(), "#E8E7E6");
    e.set_tool(Tool::Text);
    ctx.input.pointer = Some((24., 28.));
    ctx.input.pressed = true;
    ctx.input.released = true;
    let output = ctx.frame(&mut screen, &mut e);
    assert!(
        output.ime && output.ime_area.is_some(),
        "ime {} area {:?} focus {}",
        output.ime,
        output.ime_area,
        output.focus_window
    );
    ctx.input.preedit = "截图".into();
    ctx.input.push_key(cpui::Key::Tab);
    ctx.input.push_shortcut(Shortcut::new('c'));
    assert!(ctx.frame(&mut screen, &mut e).clipboard.is_none());
    assert_eq!(e.picked_color(), "#E8E7E6");
    assert!(e.text_buffer().is_empty());
    ctx.input.preedit.clear();
    ctx.input.text.push_str("截图");
    ctx.frame(&mut screen, &mut e);
    ctx.input.push_key(cpui::Key::Enter);
    ctx.frame(&mut screen, &mut e);
    assert!(
        matches!(&e.document().layers()[0].primitive,Primitive::Text{text,..} if &**text=="截图")
    );
    assert_eq!(e.take_outcome(), None);
    // Four quarter-cell gaps surround the 14 default cells.
    let unit = 320. / 15.;
    let primary = |i: usize| {
        let gaps = [8, 10, 11].into_iter().filter(|&start| start <= i).count();
        ((i as f32 + 0.625 + 0.25 * gaps as f32) * unit, 208.)
    };
    let mut click = |at| {
        ctx.input.pointer = Some(at);
        ctx.input.pressed = true;
        ctx.input.released = true;
        ctx.frame(&mut screen, &mut e);
        e.take_outcome()
    };
    for (i, action) in [
        (13, EditorOutcome::Commit(CaptureCommitAction::CopyImage)),
        (11, EditorOutcome::Commit(CaptureCommitAction::Pin)),
        (12, EditorOutcome::Cancel),
    ] {
        assert_eq!(click(primary(i)), Some(action));
    }
    for (i, action) in [CaptureCommitAction::CopyPath, CaptureCommitAction::RunOcr]
        .into_iter()
        .enumerate()
    {
        assert_eq!(click(primary(10)), None);
        assert_eq!(
            click((80., 73. + 30. * i as f32)),
            Some(EditorOutcome::Commit(action))
        );
    }
    assert_eq!(click(primary(10)), None);
    ctx.input.pointer = Some((80., 43.));
    ctx.input.pressed = true;
    ctx.input.released = true;
    let out = ctx.frame(&mut screen, &mut e);
    let (id, dialog) = out.file_dialog.unwrap();
    assert_eq!(dialog.kind, cpui::FileDialogKind::SaveFile);
    // An AppKit sheet stays above other apps only while its parent floats.
    // A separate system dialog needs the canvas to yield its place instead.
    assert!(e.options().always_on_top);
    let separate_dialog = cfg!(not(target_os = "macos"));
    assert_eq!(out.always_on_top, separate_dialog.then_some(false));
    assert!(!out.close_window && !e.has_outcome());
    let selection = e.selection();
    ctx.input.file_dialog = Some((id, vec![]));
    let cancel = ctx.frame(&mut screen, &mut e);
    assert_eq!(cancel.always_on_top, separate_dialog.then_some(true));
    assert!(!cancel.close_window && !e.has_outcome());
    assert_eq!(e.selection(), selection);
    assert_eq!(e.document().layers().len(), 1);
}

#[test]
fn filter_drags_respect_masks_across_preview_settle_and_undo() {
    let mut e = editor();
    e.select_monitor();
    gesture(&mut e, Tool::RedactBox, p(0, 0), p(19, 19));
    let mut ctx = Context::new(Theme::dark());
    let mut target = cpui::Offscreen::new(320., 240., 1.).unwrap();
    ctx.frame(&mut target, &mut e);
    for tool in [Tool::Mosaic, Tool::GaussianBlur] {
        e.set_tool(tool);
        e.pointer_down(p(-20, -20));
        for end in [p(48, 36), p(28, 26)] {
            e.pointer_move(end);
            let out = ctx.frame(&mut target, &mut e);
            assert!(out.drawn);
            assert_eq!(e.document().undo_len(), 1);
            assert!(e.export(CaptureCommitAction::CopyImage).is_err());
            for y in 40..60 {
                assert!(
                    target.snapshot().pixels[y * 320 + 100..y * 320 + 120]
                        .iter()
                        .all(|&v| v == 0xff000000)
                );
            }
        }
        e.pointer_up(p(28, 26)).unwrap();
        ctx.frame(&mut target, &mut e);
        assert_eq!(e.document().undo_len(), 2);
        e.undo();
        ctx.frame(&mut target, &mut e);
        assert_eq!(target.snapshot().pixels[50 * 320 + 110], 0xff000000);
        assert_eq!(target.snapshot().pixels[50 * 320 + 121], 0xffe8e7e6);
    }
}

#[test]
fn hover_cycles_both_ways_and_click_locks_the_chosen_parent_after_an_async_offer() {
    use std::{
        sync::{Arc, Mutex, mpsc},
        time::Duration,
    };
    let mut e = editor();
    let mut ctx = Context::new(Theme::dark());
    let mut screen = cpui::Offscreen::new(320., 240., 1.).unwrap();
    let (tx, rx) = mpsc::channel();
    let control = rect(-5, -5, 30, 30);
    // The probe must arrive after Tab, even if the first frame outlasts the debounce.
    let gate = Arc::new(Mutex::new(()));
    let selecting = gate.lock().unwrap();
    let probe_gate = gate.clone();
    e.set_element_probe(
        Box::new(move |point, budget| {
            assert_eq!(point, p(10, 10));
            assert!(budget <= Duration::from_millis(60));
            let _after_tab = probe_gate.lock().unwrap();
            vec![control]
        }),
        cpui::Waker::new(move || {
            let _ = tx.send(());
        }),
    )
    .unwrap();
    ctx.input.pointer = Some((110., 50.));
    ctx.frame(&mut screen, &mut e);
    assert_eq!(e.candidates().len(), 3);
    ctx.input.push_key(cpui::Key::Tab);
    ctx.frame(&mut screen, &mut e);
    let parent = e.candidate().unwrap();
    assert_eq!(parent.source, Detection::Window);
    drop(selecting);
    rx.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(!e.poll_elements());
    assert_eq!(e.candidate(), Some(parent));
    assert_eq!(e.candidates().len(), 4);
    ctx.input.shift = true;
    ctx.input.push_key(cpui::Key::Tab);
    ctx.frame(&mut screen, &mut e);
    assert_eq!(e.selection(), Some(control));
    ctx.input.shift = false;
    ctx.input.push_key(cpui::Key::Tab);
    ctx.frame(&mut screen, &mut e);
    ctx.input.pressed = true;
    ctx.input.released = true;
    ctx.frame(&mut screen, &mut e);
    assert_eq!(e.selection(), Some(parent.bounds));
    assert!(e.candidates().is_empty());
}

#[test]
fn accessibility_probes_are_debounced_and_leave_rendering_on_the_ui_thread() {
    use std::{sync::mpsc, time::Duration};
    let mut e = editor();
    let (tx, rx) = mpsc::channel();
    let (ready, received) = mpsc::channel();
    let ui_thread = std::thread::current().id();
    e.set_element_probe(
        Box::new(move |p, _| {
            assert_ne!(std::thread::current().id(), ui_thread);
            tx.send(p).unwrap();
            vec![rect(-65, 0, 30, 20)]
        }),
        cpui::Waker::new(move || ready.send(()).unwrap()),
    )
    .unwrap();
    for x in -65..=-50 {
        e.hover(p(x, 10));
    }
    received.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(rx.try_recv().unwrap(), p(-50, 10));
    assert!(e.poll_elements());
    assert_eq!(e.candidate().unwrap().source, Detection::Accessibility);
    assert!(!e.poll_elements());
}

fn click_launch_control(
    name: &str,
    editor: &mut EditorOverlay,
    ctx: &mut Context,
    target: &mut cpui::Offscreen,
) {
    let r = ctx
        .accessibility()
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(name) || n.value() == Some(name))
        .unwrap_or_else(|| panic!("missing {name}"))
        .1
        .bounds()
        .unwrap();
    assert!(
        r.y1 <= 240. && r.x1 <= 320.,
        "{name} outside the selection window"
    );
    ctx.input.pointer = Some((((r.x0 + r.x1) / 2.) as f32, ((r.y0 + r.y1) / 2.) as f32));
    ctx.input.pressed = true;
    ctx.input.released = true;
    ctx.frame(target, editor);
    ctx.frame(target, editor);
}

#[test]
fn drag_starts_scroll_without_a_control_probe_but_record_waits_for_start() {
    use crisp_ui::editor::{CaptureIntent, EditorOutcome};
    let region = rect(-90, -30, 200, 100);
    for intent in [CaptureIntent::ScrollSelect, CaptureIntent::RecordSelect] {
        let mut e = editor();
        e.set_capture_intent(intent);
        e.pointer_down(region.origin);
        e.pointer_move(p(109, 69));
        assert!(!e.has_outcome());
        e.pointer_up(p(109, 69)).unwrap();
        if intent == CaptureIntent::ScrollSelect {
            assert_eq!(
                e.take_outcome(),
                Some(EditorOutcome::StartScroll { region })
            );
            continue;
        }
        assert!(!e.has_outcome());
        let mut ctx = Context::new(Theme::light());
        let mut screen = cpui::Offscreen::new(320., 240., 1.).unwrap();
        ctx.frame(&mut screen, &mut e);
        let nodes = &ctx.accessibility().nodes;
        assert!(
            !nodes
                .iter()
                .any(|(_, n)| n.label().is_some_and(|label| label.contains("Audio")))
        );
        if !cfg!(feature = "media") {
            assert!(
                nodes
                    .iter()
                    .any(|(_, n)| n.value() == Some("Recording unavailable in this build"))
            );
            continue;
        }
        click_launch_control("Start", &mut e, &mut ctx, &mut screen);
        let Some(EditorOutcome::StartRecord(options)) = e.take_outcome() else {
            panic!()
        };
        assert_eq!(options.region, region);
        assert_eq!(options.fps, 30);
        assert_eq!(options.countdown_secs, 3);
        assert!(options.preview_before_save && !options.capture_audio);
    }
}

#[cfg(any(
    feature = "hardware-mp4",
    all(target_os = "linux", feature = "linux-ffmpeg")
))]
#[test]
fn losing_mp4_support_before_start_preserves_the_selection_and_requires_a_new_format() {
    use crisp_ipc::RecordFormat;
    use crisp_ui::editor::{CaptureIntent, EditorOutcome, install_audio_probe, install_mp4_probe};
    use std::sync::atomic::{AtomicBool, Ordering};

    static AVAILABLE: AtomicBool = AtomicBool::new(true);
    static AUDIO: AtomicBool = AtomicBool::new(true);
    install_audio_probe(|| AUDIO.load(Ordering::Relaxed));
    install_mp4_probe(|format, size| {
        format == RecordFormat::Mp4H264 && size.width == 180 && AVAILABLE.load(Ordering::Relaxed)
    });
    let mut e = editor();
    e.set_capture_intent(CaptureIntent::RecordSelect);
    e.pointer_down(p(-90, -30));
    e.pointer_up(p(89, 69)).unwrap();
    let selection = e.selection();
    let mut ctx = Context::new(Theme::light());
    let mut screen = cpui::Offscreen::new(320., 240., 1.).unwrap();
    ctx.frame(&mut screen, &mut e);
    click_launch_control("Format", &mut e, &mut ctx, &mut screen);
    click_launch_control("H.264 MP4", &mut e, &mut ctx, &mut screen);
    click_launch_control("Record system audio", &mut e, &mut ctx, &mut screen);
    AUDIO.store(false, Ordering::Relaxed);
    click_launch_control("Start", &mut e, &mut ctx, &mut screen);
    assert!(!e.has_outcome());
    assert_eq!(e.selection(), selection);
    assert!(ctx.accessibility().nodes.iter().any(|(_, n)| {
        n.value()
            .is_some_and(|s| s.starts_with("System audio unavailable."))
    }));
    AUDIO.store(true, Ordering::Relaxed);
    click_launch_control("Start", &mut e, &mut ctx, &mut screen);
    assert!(
        matches!(e.take_outcome(), Some(EditorOutcome::StartRecord(opts))
        if opts.capture_audio && opts.format == RecordFormat::Mp4H264)
    );

    let mut e = editor();
    e.set_capture_intent(CaptureIntent::RecordSelect);
    e.pointer_down(p(-90, -30));
    e.pointer_up(p(89, 69)).unwrap();
    ctx.frame(&mut screen, &mut e);
    click_launch_control("Format", &mut e, &mut ctx, &mut screen);
    click_launch_control("H.264 MP4", &mut e, &mut ctx, &mut screen);
    click_launch_control("Record system audio", &mut e, &mut ctx, &mut screen);
    click_launch_control("Format", &mut e, &mut ctx, &mut screen);
    click_launch_control("WebP", &mut e, &mut ctx, &mut screen);
    click_launch_control("Format", &mut e, &mut ctx, &mut screen);
    click_launch_control("H.264 MP4", &mut e, &mut ctx, &mut screen);
    click_launch_control("Record system audio", &mut e, &mut ctx, &mut screen);
    AVAILABLE.store(false, Ordering::Relaxed);
    click_launch_control("Start", &mut e, &mut ctx, &mut screen);
    assert!(!e.has_outcome());
    assert_eq!(e.selection(), selection);
    assert!(
        ctx.accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.value() == Some("Encoder unavailable. Choose another format."))
    );
    click_launch_control("Format", &mut e, &mut ctx, &mut screen);
    click_launch_control("WebP", &mut e, &mut ctx, &mut screen);
    click_launch_control("Start", &mut e, &mut ctx, &mut screen);
    assert!(
        matches!(e.take_outcome(), Some(EditorOutcome::StartRecord(opts)) if opts.format == RecordFormat::Webp && !opts.capture_audio)
    );
}

#[test]
fn snap_shortcut_only_changes_this_capture_and_off_needs_a_drag() {
    use crisp_ipc::{UiPreferencesDto, UiSnapMode};
    let mut prefs = UiPreferencesDto::default();
    prefs.controls.snap_mode = UiSnapMode::Window;
    let mut e = editor();
    e.apply_preferences(&prefs);
    let mut ctx = Context::new(Theme::dark());
    let mut screen = cpui::Offscreen::new(320., 240., 1.).unwrap();
    ctx.input.pointer = Some((110., 50.));
    ctx.frame(&mut screen, &mut e);
    assert_eq!(e.candidates().len(), 1);
    assert_eq!(e.candidate().unwrap().source, Detection::Window);
    ctx.input.push_shortcut(Shortcut::new('u'));
    ctx.frame(&mut screen, &mut e);
    assert!(e.selection().is_none());
    // Re-applying an unrelated setting must not undo a temporary override.
    prefs.controls.hide_key_hints = true;
    e.apply_preferences(&prefs);
    e.pointer_down(p(10, 10));
    e.pointer_up(p(10, 10)).unwrap();
    assert_eq!(e.selection(), None);
    ctx.input.push_shortcut(Shortcut::new('u'));
    ctx.frame(&mut screen, &mut e);
    assert_eq!(e.candidate().unwrap().source, Detection::Window);
    assert_eq!(e.hover(p(200, 160)), None);
    prefs.controls.snap_mode = UiSnapMode::Off;
    prefs
        .controls
        .shortcuts
        .push(("capture.toggle-snap".into(), Some("f8".into())));
    e.apply_preferences(&prefs);
    ctx.input.push_shortcut(Shortcut::new('u'));
    ctx.input.text.push('u');
    ctx.frame(&mut screen, &mut e);
    assert!(e.selection().is_none());
    ctx.input.push_shortcut(Shortcut::parse("f8").unwrap());
    ctx.frame(&mut screen, &mut e);
    assert_eq!(e.candidate().unwrap().source, Detection::ImageEdge);
    assert_eq!(prefs.controls.snap_mode, UiSnapMode::Off);
    let mut fresh = editor();
    fresh.apply_preferences(&prefs);
    assert_eq!(fresh.hover(p(10, 10)), None);
    fresh.pointer_down(p(10, 10));
    fresh.pointer_up(p(-40, -20)).unwrap();
    assert_eq!(fresh.selection(), Some(rect(-40, -20, 51, 31)));
}

#[test]
fn native_probe_is_scoped_to_the_frontmost_unclipped_window_and_loses_to_drag() {
    use std::{sync::mpsc, time::Duration};
    let mut e = editor_with_windows(vec![
        WindowCandidateDto {
            id: 42,
            title: "Front".into(),
            bounds: rect(-170, -100, 330, 260),
        },
        WindowCandidateDto {
            id: 43,
            title: "Covered".into(),
            bounds: rect(-70, -2, 50, 48),
        },
    ]);
    let (sent, received) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let gate = std::sync::Mutex::new(gate);
    let (woke, wake) = mpsc::channel();
    e.set_window_probe(
        Box::new(move |at, _, target| {
            sent.send((at, target)).unwrap();
            gate.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(1))
                .unwrap();
            vec![rect(-65, 0, 30, 20)]
        }),
        cpui::Waker::new(move || {
            let _ = woke.send(());
        }),
    )
    .unwrap();
    let at = p(-50, 10);
    assert_eq!(e.hover(at).unwrap().bounds, rect(-100, -40, 260, 200));
    assert_eq!(e.candidates().len(), 2);
    assert_eq!(
        received.recv_timeout(Duration::from_secs(1)).unwrap(),
        (at, Some((42, rect(-170, -100, 330, 260))))
    );
    e.pointer_down(at);
    e.pointer_move(p(50, 70));
    release.send(()).unwrap();
    wake.recv_timeout(Duration::from_secs(1)).unwrap();
    e.pointer_up(p(50, 70)).unwrap();
    assert!(!e.poll_elements());
    assert_eq!(e.selection(), Some(rect(-50, 10, 101, 61)));
}
