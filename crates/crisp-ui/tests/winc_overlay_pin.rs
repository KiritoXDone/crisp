#![forbid(unsafe_code)]
use cpui::{Context, Key, MappedOffscreen, Offscreen};
use crisp_core::{Generation, PointI32};
use crisp_ipc::{PinOpenDto, UiLanguageDto, UiPreferencesDto, UiThemeDto};
use crisp_ui::{
    editor::{EditorOutcome, EditorOverlay, TOOLS, Tool, Watermark},
    overlay::Overlay,
    pin::{PinCommand, PinWindowState},
    theme::{daylight, night_flight},
};
use std::time::Instant;

fn p(x: i32, y: i32) -> PointI32 {
    PointI32 { x, y }
}

fn solid(width: u32, height: u32) -> Overlay {
    let mut d = crisp_ipc::probe::descriptor(Generation(7));
    d.width = width;
    d.height = height;
    d.stride = width * 4;
    d.byte_len = u64::from(d.stride * height);
    let mut bytes = memmap2::MmapMut::map_anon(d.validate().unwrap()).unwrap();
    for pixel in bytes.as_chunks_mut::<4>().0 {
        *pixel = [0x33, 0x77, 0xee, 255];
    }
    Overlay::from_mapping(d, bytes.make_read_only().unwrap()).unwrap()
}

fn click(ctx: &mut Context, x: f32, y: f32) {
    ctx.input.pointer = Some((x, y));
    ctx.input.pressed = true;
    ctx.input.released = true;
}

fn editor(overlay: Overlay, theme: UiThemeDto) -> EditorOverlay {
    let mut view = EditorOverlay::from_overlay(overlay, vec![]).unwrap();
    view.apply_preferences(&UiPreferencesDto {
        theme,
        language: UiLanguageDto::ZhCn,
        ..Default::default()
    });
    view
}

#[test]
fn double_click_commits_only_a_locked_interior_and_keeps_the_crop() {
    use std::time::Duration;
    for (tool, first, second, delay, copies) in [
        (Tool::Select, (240., 180.), (243., 184.), 350, true),
        (Tool::Select, (240., 180.), (244., 184.), 100, false),
        (Tool::Select, (240., 180.), (240., 180.), 351, false),
        (Tool::Select, (50., 50.), (50., 50.), 100, false),
        (Tool::Select, (103., 103.), (103., 103.), 100, false),
        (Tool::Select, (400., 103.), (400., 103.), 100, false),
        (Tool::FreehandPen, (240., 180.), (240., 180.), 100, false),
        (Tool::Text, (240., 180.), (240., 180.), 100, false),
    ] {
        let mut view = editor(solid(900, 520), UiThemeDto::RicePaper);
        view.pointer_down(p(100, 100));
        view.pointer_up(p(699, 379)).unwrap();
        view.set_tool(tool);
        let crop = view.selection();
        let mut ctx = Context::new(daylight());
        let mut screen = Offscreen::new(900., 520., 1.).unwrap();
        let start = Instant::now();
        ctx.input.time = Some(start);
        click(&mut ctx, first.0, first.1);
        ctx.frame(&mut screen, &mut view);
        assert_eq!(view.take_outcome(), None);
        if copies {
            assert_eq!(view.selection(), crop);
        }
        if tool == Tool::Text {
            ctx.input.preedit = "画".into();
        }
        ctx.input.time = Some(start + Duration::from_millis(delay));
        click(&mut ctx, second.0, second.1);
        ctx.frame(&mut screen, &mut view);
        let copy = crisp_ipc::CaptureCommitAction::CopyImage;
        assert_eq!(
            view.take_outcome(),
            copies.then_some(EditorOutcome::Commit(copy)),
            "{tool:?} {second:?} {delay}"
        );
        if copies {
            assert_eq!(view.selection(), crop);
        }
    }
}

#[test]
fn dragging_from_inside_replaces_the_crop_and_disarms_double_click() {
    let mut view = editor(solid(900, 520), UiThemeDto::Light);
    view.select_monitor();
    view.pointer_down(p(120, 140));
    view.pointer_up(p(410, 320)).unwrap();
    let crop = view.selection().unwrap();
    assert_eq!(crop.origin, p(120, 140));
    assert_eq!((crop.size.width, crop.size.height), (291, 181));
    view.pointer_down(p(122, 142));
    assert!(!view.has_outcome());
}

#[test]
fn one_row_maps_all_tools_and_shows_only_the_active_properties() {
    let mut view = editor(solid(900, 520), UiThemeDto::Dark);
    view.select_monitor();
    let mut ctx = Context::new(night_flight());
    let mut screen = Offscreen::new(900., 520., 1.).unwrap();
    ctx.frame(&mut screen, &mut view);
    view.apply_preferences(&UiPreferencesDto {
        theme: UiThemeDto::Dark,
        hidden_tools: ["line", "curve", "highlight", "step", "blur", "spotlight"]
            .map(|tool| format!("show:{tool}"))
            .to_vec(),
        ..Default::default()
    });
    ctx.frame(&mut screen, &mut view);
    // All fourteen tools and six core actions occupy 672 logical pixels.
    let at = |s: &Offscreen, x, y| s.snapshot().pixels[y * 900 + x];
    assert_eq!(at(&screen, 270usize, 468usize), 0xfff08345);
    assert_eq!(at(&screen, 270, 469), 0xff1b1e24);
    assert_eq!(at(&screen, 870, 480), 0xff3d6fc4);
    assert_eq!(at(&screen, 248, 442), 0xffee7733);
    for (i, (tool, _)) in TOOLS.into_iter().enumerate() {
        assert!(TOOLS[..i].iter().all(|(t, _)| t.icon() != tool.icon()));
        click(&mut ctx, 248. + 32. * i as f32, 488.);
        ctx.frame(&mut screen, &mut view);
        assert_eq!(view.tool(), tool);
        if tool == Tool::Rect {
            assert_eq!(at(&screen, 248, 442), 0xfff24955);
            click(&mut ctx, 280., 442.);
            ctx.frame(&mut screen, &mut view);
            click(&mut ctx, 544., 442.);
            ctx.frame(&mut screen, &mut view);
            view.pointer_down(p(60, 80));
            view.pointer_up(p(90, 95)).unwrap();
            let layer = &view.document().layers()[0];
            assert_eq!(layer.style.color, [73, 200, 255, 255]);
            assert_eq!(layer.style.stroke_width, 12);
        }
    }
    for (x, n) in [(704., 0), (736., 1)] {
        click(&mut ctx, x, 488.);
        ctx.frame(&mut screen, &mut view);
        assert_eq!(view.document().layers().len(), n);
    }
    click(&mut ctx, 248., 488.);
    ctx.frame(&mut screen, &mut view);
    assert_eq!(at(&screen, 248, 442), 0xffee7733);
    click(&mut ctx, 776., 488.);
    ctx.frame(&mut screen, &mut view);
    click(&mut ctx, 670., 323.);
    ctx.frame(&mut screen, &mut view);
    assert!(view.beautify.open);
    click(&mut ctx, 652., 442.);
    ctx.frame(&mut screen, &mut view);
    assert!(view.beautify.preset.is_some());
    click(&mut ctx, 836., 442.);
    ctx.frame(&mut screen, &mut view);
    assert_eq!(view.beautify.watermark, Watermark::Badge);
}

#[test]
fn more_uses_the_active_language_and_dismisses_without_touching_the_crop() {
    let mut view = editor(solid(900, 520), UiThemeDto::Light);
    view.select_monitor();
    let crop = view.selection();
    let mut ctx = Context::new(daylight());
    let mut screen = Offscreen::new(900., 520., 1.).unwrap();
    ctx.frame(&mut screen, &mut view);
    click(&mut ctx, 776., 488.);
    ctx.frame(&mut screen, &mut view);
    assert_eq!(ctx.locale(), cpui::Locale::zh_cn());
    let first = |s: &Offscreen| s.snapshot().pixels[278 * 900..308 * 900].to_vec();
    let chinese = first(&screen);
    view.apply_preferences(&UiPreferencesDto {
        theme: UiThemeDto::Light,
        language: UiLanguageDto::En,
        ..Default::default()
    });
    ctx.frame(&mut screen, &mut view);
    assert_eq!(ctx.locale(), cpui::Locale::en());
    assert!(chinese != first(&screen));
    for escape in [true, false] {
        if escape {
            ctx.input.push_key(Key::Escape);
        } else {
            click(&mut ctx, 270., 180.);
        }
        ctx.frame(&mut screen, &mut view);
        assert_eq!(view.selection(), crop);
        assert!(!view.has_outcome());
        assert_eq!(screen.snapshot().pixels[280 * 900 + 610], 0xffee7733);
        click(&mut ctx, 776., 488.);
        ctx.frame(&mut screen, &mut view);
        assert_eq!(screen.snapshot().pixels[280 * 900 + 610], 0xffffffff);
    }
    // Exercise the adjacent QR and translation actions in the real popup.
    click(&mut ctx, 640., 293.);
    ctx.frame(&mut screen, &mut view);
    assert_eq!(view.take_outcome(), Some(EditorOutcome::ScanQr));
    assert_eq!(view.selection(), crop);
    click(&mut ctx, 776., 488.);
    ctx.frame(&mut screen, &mut view);
    click(&mut ctx, 640., 263.);
    ctx.frame(&mut screen, &mut view);
    assert_eq!(view.take_outcome(), Some(EditorOutcome::QuickTranslate));
}

#[test]
fn physical_size_badge_tracks_a_moving_top_left_corner_at_two_x() {
    let mut view = editor(solid(1800, 1040), UiThemeDto::DistantHills);
    let mut ctx = Context::new(night_flight());
    let mut screen = Offscreen::new(900., 520., 2.).unwrap();
    view.pointer_down(p(1600, 800));
    view.pointer_move(p(256, 192));
    ctx.frame(&mut screen, &mut view);
    let at = |s: &Offscreen, x: usize, y: usize| s.snapshot().pixels[y * 1800 + x];
    assert_eq!(at(&screen, 306, 128), 0xffa45d35);
    assert_eq!(at(&screen, 306, 129), 0xff252930);
    view.pointer_move(p(476, 320));
    ctx.frame(&mut screen, &mut view);
    assert_ne!(at(&screen, 306, 129), 0xff252930);
    assert_eq!(at(&screen, 526, 257), 0xff252930);
    assert_eq!(view.full_draws(), 1);
}

#[test]
fn five_k_capsules_match_full_frames_through_three_buffers_in_all_themes() {
    let source = Overlay::fixture().unwrap();
    for theme in [
        UiThemeDto::Light,
        UiThemeDto::Dark,
        UiThemeDto::RicePaper,
        UiThemeDto::DistantHills,
    ] {
        let mut partial = MappedOffscreen::new(5120, 2880, 3).unwrap();
        let mut oracle = MappedOffscreen::new(5120, 2880, 1).unwrap();
        let (mut a, mut b) = (editor(source.clone(), theme), editor(source.clone(), theme));
        let (mut ca, mut cb) = (Context::new(daylight()), Context::new(daylight()));
        let start = Instant::now();
        for i in 0..19 {
            for (view, ctx) in [(&mut a, &mut ca), (&mut b, &mut cb)] {
                ctx.input.time = Some(
                    start
                        + std::time::Duration::from_millis(if i == 18 {
                            1500
                        } else {
                            i as u64 * 10
                        }),
                );
                match i {
                    0 => {
                        view.pointer_down(p(128, 96));
                        view.pointer_up(p(4223, 2399)).unwrap();
                    }
                    1 => view.pointer_down(p(4224, 2400)),
                    2..=5 => view.pointer_move(p(4223 + i * 3, 2399 + i * 2)),
                    6 => view.pointer_up(p(4241, 2411)).unwrap(),
                    7 => click(ctx, 3814., 2444.),
                    8 => ctx.input.pointer = Some((3814., 2490.)),
                    9 => click(ctx, 4118., 2444.),
                    10 => ctx.input.push_key(Key::Escape),
                    11 => ctx.input.push_key(Key::Left),
                    12 => click(ctx, 4118., 2444.),
                    13 => click(ctx, 4050., 2609.),
                    14..=16 => {
                        view.set_tool(Tool::Select);
                        ctx.input.pointer = Some((420., 310.));
                        ctx.input.push_key(Key::Tab);
                    }
                    17 => ctx.input.push_shortcut(cpui::Shortcut::new('c')),
                    _ => {}
                }
            }
            oracle.invalidate();
            assert!(partial.frame(&mut ca, &mut a).drawn, "{theme:?} {i}");
            assert!(oracle.frame(&mut cb, &mut b).drawn);
            assert!(
                partial.pixels() == oracle.pixels(),
                "mismatch {theme:?} {i}"
            );
        }
        assert_eq!(a.full_draws(), 3);
        assert_eq!(b.full_draws(), 19);
    }
}

#[test]
fn five_k_editor_drag_has_no_full_redraws_after_warmup() {
    let source = Overlay::fixture().unwrap();
    for theme in [
        UiThemeDto::Light,
        UiThemeDto::Dark,
        UiThemeDto::RicePaper,
        UiThemeDto::DistantHills,
    ] {
        measure_editor_drag(source.clone(), theme);
    }
}

fn measure_editor_drag(source: Overlay, theme: UiThemeDto) {
    let mut view = editor(source.clone(), theme);
    let mut reference = editor(source, theme);
    let mut oracle = MappedOffscreen::new(5120, 2880, 1).unwrap();
    let mut oracle_ctx = Context::new(night_flight());
    reference.pointer_down(p(128, 96));
    let mut screen = MappedOffscreen::new(5120, 2880, 3).unwrap();
    let mut ctx = Context::new(night_flight());
    view.pointer_down(p(128, 96));
    let mut times = Vec::with_capacity(120);
    for i in 0..123 {
        let now = Instant::now();
        view.pointer_move(p(4223 + i * 3, 2399 + i * 2));
        assert!(screen.frame(&mut ctx, &mut view).drawn);
        if i >= 3 {
            times.push(now.elapsed());
        } else {
            assert_eq!(view.full_draws(), i as usize + 1);
        }
        // The independent full paint and pixel comparison are outside the timer.
        reference.pointer_move(p(4223 + i * 3, 2399 + i * 2));
        oracle.invalidate();
        assert!(oracle.frame(&mut oracle_ctx, &mut reference).drawn);
        assert!(screen.pixels() == oracle.pixels(), "{theme:?} frame {i}");
    }
    assert_eq!(reference.full_draws(), 123);
    times.sort_unstable();
    let ms = |i: usize| times[i].as_secs_f64() * 1000.;
    println!(
        "5120x2880 EditorOverlay buffers=3 frames=120 full={} p50={:.6}ms p95={:.6}ms max={:.6}ms theme={theme:?} matched=123/123",
        view.full_draws() - 3,
        (ms(59) + ms(60)) * 0.5,
        ms(113),
        ms(119)
    );
    assert_eq!(view.full_draws(), 3);
    if !cfg!(debug_assertions) {
        assert!(ms(113) <= 6., "{theme:?} exceeded the 120 Hz budget");
    }
}

fn pin() -> PinWindowState {
    let source = solid(500, 300);
    let desc = editor(source.clone(), UiThemeDto::Light).descriptor();
    PinWindowState::from_overlay(
        PinOpenDto {
            pin_id: 77,
            title: "Image".into(),
            snapshot_desc: Some(desc),
            text_snippet: None,
            qr_payloads: vec![],
        },
        Some(source),
    )
    .unwrap()
}

#[test]
fn focused_pin_shortcuts_zoom_clamp_save_and_restore_click_through_on_escape() {
    use cpui::Shortcut;
    let mut pin = pin();
    let mut ctx = Context::new(daylight());
    let mut screen = Offscreen::new_transparent(502., 302., 1.).unwrap();
    ctx.set_window_focused(false);
    ctx.input.pointer = Some((140., 150.));
    ctx.frame(&mut screen, &mut pin);
    for composing in [false, true] {
        ctx.set_window_focused(composing);
        if composing {
            ctx.input.preedit = "图".into();
        }
        ctx.input.push_key(Key::Escape);
        ctx.input.push_shortcut(Shortcut::command('s'));
        ctx.input.push_shortcut(Shortcut::new('+'));
        assert!(!ctx.frame(&mut screen, &mut pin).close_window);
        assert_eq!(pin.zoom(), 1.);
        assert_eq!(pin.take_command(), None);
    }
    ctx.input.preedit.clear();
    for (key, zoom) in [
        (Shortcut::new('='), 1.25),
        (Shortcut::new('=').shift(), 1.5625),
        (Shortcut::new('-'), 1.25),
        (Shortcut::new('+'), 1.5625),
        (Shortcut::new('0'), 1.),
    ] {
        ctx.input.push_shortcut(key);
        ctx.frame(&mut screen, &mut pin);
        assert_eq!(pin.zoom(), zoom);
    }
    for (key, opacity) in [('[', 0.25), (']', 1.)] {
        for _ in 0..20 {
            ctx.input.push_shortcut(Shortcut::new(key));
            ctx.frame(&mut screen, &mut pin);
        }
        assert_eq!(pin.opacity(), opacity);
    }
    ctx.input.push_shortcut(Shortcut::command('s'));
    let (id, _) = ctx.frame(&mut screen, &mut pin).file_dialog.unwrap();
    assert_eq!(pin.take_command(), None);
    ctx.input.file_dialog = Some((id, vec![]));
    ctx.frame(&mut screen, &mut pin);
    assert_eq!(pin.take_command(), None);
    pin.set_click_through(true);
    assert_eq!(ctx.frame(&mut screen, &mut pin).click_through, Some(true));
    ctx.input.push_key(Key::Escape);
    let out = ctx.frame(&mut screen, &mut pin);
    assert!(out.close_window && !pin.click_through());
    assert_eq!(out.click_through, Some(false));
    assert_eq!(pin.close(), Some(crisp_ipc::Message::PinClose(77)));
    assert_eq!(pin.close(), None);
}

#[test]
fn pin_reveals_controls_without_moving_the_image_and_keeps_menus_open() {
    let mut pin = pin();
    let mut ctx = Context::new(night_flight());
    ctx.set_locale(cpui::Locale::zh_cn());
    let mut screen = Offscreen::new_transparent(502., 302., 1.).unwrap();
    ctx.frame(&mut screen, &mut pin);
    let idle = screen.snapshot().pixels.clone();
    assert_eq!(idle[251], 0x17171717);
    for y in 1..301 {
        assert!(
            idle[y * 502 + 1..y * 502 + 501]
                .iter()
                .all(|&p| p == 0xffee7733),
            "row {y}"
        );
    }
    ctx.input.pointer = Some((95., 75.));
    ctx.frame(&mut screen, &mut pin);
    assert_ne!(screen.snapshot().pixels[10 * 502 + 251], 0xffee7733);
    assert_eq!(&screen.snapshot().pixels[60 * 502..], &idle[60 * 502..]);
    ctx.input.pointer = None;
    ctx.frame(&mut screen, &mut pin);
    assert!(screen.snapshot().pixels == idle);
    let cell = ctx.theme().control_height_sm;
    let button_from_right =
        |i: usize| 251. + 3. * (cell + 4.) + 26. - cell * 0.5 - i as f32 * (cell + 4.);
    ctx.input.pointer = Some((200., 20.));
    ctx.frame(&mut screen, &mut pin);
    click(&mut ctx, button_from_right(2), 20.);
    ctx.frame(&mut screen, &mut pin);
    assert_eq!(pin.take_command(), Some(PinCommand::Reannotate));
    click(&mut ctx, button_from_right(1), 20.);
    ctx.frame(&mut screen, &mut pin);
    ctx.input.pointer = None;
    ctx.frame(&mut screen, &mut pin);
    assert_ne!(screen.snapshot().pixels[10 * 502 + 251], 0xffee7733);
    ctx.input.push_shortcut(cpui::Shortcut::new('-'));
    ctx.input.push_shortcut(cpui::Shortcut::command('s'));
    ctx.frame(&mut screen, &mut pin);
    assert_eq!(pin.zoom(), 1.);
    assert_eq!(pin.take_command(), None);
    ctx.input.push_key(Key::Escape);
    assert!(!ctx.frame(&mut screen, &mut pin).close_window);
    ctx.frame(&mut screen, &mut pin);
    assert!(screen.snapshot().pixels == idle);
}

#[test]
fn pin_wheel_changes_zoom_or_opacity_and_preserves_bounds() {
    let mut pin = pin();
    let mut ctx = Context::new(daylight());
    let mut screen = Offscreen::new_transparent(502., 302., 1.).unwrap();
    ctx.input.pointer = Some((200., 120.));
    ctx.frame(&mut screen, &mut pin);
    for (alt, scroll, zoom, opacity) in [
        (false, -240., 2., 1.),
        (true, 125., 2., 0.75),
        (true, 1000., 2., 0.25),
        (true, -1000., 2., 1.),
        (false, 240., 1., 1.),
        (false, -2000., 4., 1.),
        (false, 2000., 0.25, 1.),
    ] {
        ctx.input.alt = alt;
        ctx.input.scroll = scroll;
        ctx.frame(&mut screen, &mut pin);
        assert_eq!((pin.zoom(), pin.opacity()), (zoom, opacity));
    }
    ctx.input.alt = false;
    ctx.input.scroll = -1.;
    ctx.frame(&mut screen, &mut pin);
    assert!((0.25..0.26).contains(&pin.zoom()) && pin.zoom() > 0.25);
}

#[test]
fn pin_surface_drags_the_window_away_from_ocr_text() {
    let mut pin = pin();
    pin.set_highlights(vec![crisp_ipc::OcrHighlightDto {
        x: 0.2,
        y: 0.4,
        w: 0.2,
        h: 0.2,
        text: "Hello".into(),
        confidence: 1.,
    }]);
    let mut ctx = Context::new(daylight());
    let mut screen = Offscreen::new_transparent(502., 302., 1.).unwrap();
    ctx.input.pointer = Some((360., 190.));
    ctx.frame(&mut screen, &mut pin);
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut screen, &mut pin);
    ctx.input.pointer = Some((400., 220.));
    assert!(ctx.frame(&mut screen, &mut pin).drag_window);
    assert!(pin.selected_text().is_empty());
}

#[test]
fn editing_focus_requires_a_gesture_and_ocr_copy_requires_a_command() {
    let mut view = editor(solid(500, 300), UiThemeDto::Light);
    view.select_monitor();
    let mut ctx = Context::new(daylight());
    ctx.set_window_focused(false);
    let mut screen = Offscreen::new_transparent(502., 302., 1.).unwrap();
    assert!(!ctx.frame(&mut screen, &mut view).focus_window);
    click(&mut ctx, 100., 90.);
    assert!(ctx.frame(&mut screen, &mut view).focus_window);
    assert!(!ctx.frame(&mut screen, &mut view).focus_window);
    let mut pin = pin();
    pin.set_highlights(vec![crisp_ipc::OcrHighlightDto {
        x: 0.2,
        y: 0.4,
        w: 0.2,
        h: 0.2,
        text: "Hello".into(),
        confidence: 1.,
    }]);
    let mut ctx = Context::new(daylight());
    ctx.set_window_focused(false);
    ctx.input.pointer = Some((125., 145.));
    assert!(!ctx.frame(&mut screen, &mut pin).focus_window);
    click(&mut ctx, 125., 145.);
    assert!(ctx.frame(&mut screen, &mut pin).focus_window);
    ctx.input.push_shortcut(cpui::Shortcut::new('c'));
    let plain = ctx.frame(&mut screen, &mut pin);
    assert!(plain.clipboard.is_none() && !plain.focus_window);
    ctx.input.push_shortcut(cpui::Shortcut::command('c'));
    assert_eq!(
        ctx.frame(&mut screen, &mut pin).clipboard.as_deref(),
        Some("Hello")
    );
    ctx.input.push_key(Key::Copy);
    assert_eq!(
        ctx.frame(&mut screen, &mut pin).clipboard.as_deref(),
        Some("Hello")
    );
}

#[test]
fn focus_loss_cancels_preview_samples_and_selection_drag() {
    let mut view = editor(solid(900, 520), UiThemeDto::Light);
    view.select_monitor();
    let crop = view.selection();
    let mut ctx = Context::new(daylight());
    let mut screen = Offscreen::new(900., 520., 1.).unwrap();
    for tool in [
        Tool::FreehandPen,
        Tool::GaussianBlur,
        Tool::RedactBox,
        Tool::Select,
    ] {
        view.set_tool(tool);
        ctx.set_window_focused(true);
        ctx.input.pointer = Some((180., 110.));
        ctx.frame(&mut screen, &mut view);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut screen, &mut view);
        ctx.input.pointer = Some((250., 170.));
        ctx.frame(&mut screen, &mut view);
        ctx.input.drag_samples.push((300., 200.));
        (ctx.input.alt, ctx.input.shift, ctx.input.command) = (true, true, true);
        ctx.set_window_focused(false);
        assert!(ctx.input.cancel && ctx.input.drag_samples.is_empty());
        assert!(!ctx.input.alt && !ctx.input.shift && !ctx.input.command);
        ctx.frame(&mut screen, &mut view);
        assert_eq!(view.selection(), crop);
        assert!(view.document().layers().is_empty());
        assert_eq!(screen.snapshot().pixels[140 * 900 + 215], 0xffee7733);
    }
    view.set_tool(Tool::Rect);
    view.pointer_down(p(80, 90));
    view.pointer_up(p(200, 180)).unwrap();
    assert_eq!(view.document().layers().len(), 1);
}

#[test]
fn captured_pointer_leaves_pin_hover_without_repainting_the_bitmap() {
    let mut pin = pin();
    pin.set_highlights(vec![crisp_ipc::OcrHighlightDto {
        x: 0.2,
        y: 0.4,
        w: 0.2,
        h: 0.2,
        text: "Hello".into(),
        confidence: 1.,
    }]);
    let mut ctx = Context::new(daylight());
    let mut screen = Offscreen::new_transparent(502., 302., 1.).unwrap();
    ctx.frame(&mut screen, &mut pin);
    let idle = screen.snapshot().pixels[10 * 502 + 251];
    ctx.input.pointer = Some((360., 190.));
    ctx.frame(&mut screen, &mut pin);
    assert_ne!(screen.snapshot().pixels[10 * 502 + 251], idle);
    ctx.input.down = true;
    ctx.pointer_left();
    assert!(ctx.input.pointer.is_some());
    let out = ctx.frame(&mut screen, &mut pin);
    assert!(out.damaged < 502. * 302.);
    assert_eq!(screen.snapshot().pixels[10 * 502 + 251], idle);
}

#[test]
fn pin_wheel_keeps_modifiers_from_each_event() {
    let mut pin = pin();
    let mut screen = Offscreen::new_transparent(502., 302., 1.).unwrap();
    let mut ctx = Context::new(daylight());
    ctx.input.pointer = Some((360., 190.));
    ctx.frame(&mut screen, &mut pin);
    ctx.input.alt = true;
    ctx.input.push_wheel_y(125.);
    ctx.input.alt = false;
    ctx.frame(&mut screen, &mut pin);
    assert_eq!((pin.zoom(), pin.opacity()), (1., 0.75));
    ctx.input.push_wheel_y(-240.);
    ctx.input.alt = true;
    ctx.input.push_wheel_y(125.);
    ctx.frame(&mut screen, &mut pin);
    assert_eq!((pin.zoom(), pin.opacity()), (2., 0.5));
}

#[test]
fn alt_picker_samples_the_zoomed_source_and_repairs_hover_damage() {
    use cpui::Shortcut;
    let mut d = crisp_ipc::probe::descriptor(Generation(8));
    (d.width, d.height, d.stride) = (640, 420, 640 * 4 + 16);
    d.byte_len = u64::from(d.stride * d.height);
    let mut pixels = memmap2::MmapMut::map_anon(d.validate().unwrap()).unwrap();
    for (y, row) in pixels.chunks_exact_mut(d.stride as usize).enumerate() {
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *px = [x as u8, y as u8, (x ^ y) as u8, 255];
        }
    }
    let source = Overlay::from_mapping(d, pixels.make_read_only().unwrap()).unwrap();
    let mut pin = PinWindowState::from_overlay(
        PinOpenDto {
            pin_id: 1,
            title: String::new(),
            snapshot_desc: Some(d),
            text_snippet: None,
            qr_payloads: vec![],
        },
        Some(source),
    )
    .unwrap();
    let mut ctx = Context::new(night_flight());
    let mut screen = Offscreen::new_transparent(320., 210., 2.).unwrap();
    ctx.input.pointer = Some((118.5, 109.5));
    ctx.frame(&mut screen, &mut pin);
    // Zoom around the cursor to exercise a nonzero scroll offset.
    ctx.input.scroll = -120.;
    ctx.frame(&mut screen, &mut pin);
    ctx.frame(&mut screen, &mut pin);
    assert!((pin.zoom() - 2f32.sqrt()).abs() < 0.001);
    let original = screen.snapshot().pixels.clone();
    for (x, y) in [(237, 219), (193, 300), (501, 187)] {
        ctx.input.pointer = Some((x as f32 / 2., y as f32 / 2.));
        let rgb = original[y * 640 + x] & 0xffffff;
        let expected = format!("#{rgb:06X}");
        ctx.input.alt = true;
        ctx.input.push_shortcut(Shortcut::new('c').alt());
        let out = ctx.frame(&mut screen, &mut pin);
        assert_eq!(out.clipboard.as_deref(), Some(expected.as_str()));
        assert!(
            !out.focus_window && out.damaged < 320. * 210.,
            "{}",
            out.damaged
        );
        let [_, r, g, b] = rgb.to_be_bytes();
        let polar = crisp_ui::editor::ColorFormat::Oklch.format([r, g, b]);
        assert!(
            ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.value() == Some(&polar))
        );
    }
    ctx.input.alt = false;
    ctx.input.push_shortcut(Shortcut::new('c'));
    let out = ctx.frame(&mut screen, &mut pin);
    assert!(out.clipboard.is_none() && out.damaged < 320. * 210.);
    assert!(screen.snapshot().pixels == original);
    ctx.input.alt = true;
    ctx.frame(&mut screen, &mut pin);
    assert!(screen.snapshot().pixels != original);
    ctx.input.down = true;
    ctx.pointer_left();
    ctx.input.push_shortcut(Shortcut::new('c').alt());
    assert!(ctx.frame(&mut screen, &mut pin).clipboard.is_none());
    assert!(
        !ctx.accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.value().is_some_and(|s| s.starts_with("oklch(")))
    );
}

#[test]
fn alt_picker_ignores_window_opacity_and_the_translation_layer() {
    use cpui::Shortcut;
    let mut pin = pin();
    pin.set_opacity(0.25);
    pin.set_translation(vec![crisp_ipc::TranslatedBlockDto {
        source: "Hello".into(),
        translated: "你好".into(),
        x: 0.1,
        y: 0.3,
        w: 0.3,
        h: 0.2,
    }]);
    pin.set_preview(crisp_ui::pin::Preview::SideBySide);
    let mut ctx = Context::new(daylight());
    ctx.set_locale(cpui::Locale::zh_cn());
    let mut screen = Offscreen::new_transparent(1002., 302., 1.).unwrap();
    ctx.input.pointer = Some((620., 125.));
    ctx.frame(&mut screen, &mut pin);
    ctx.input.alt = true;
    ctx.input.push_shortcut(Shortcut::new('c'));
    assert_eq!(
        ctx.frame(&mut screen, &mut pin).clipboard.as_deref(),
        Some("#EE7733")
    );
    assert!(
        ctx.accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.value() == Some("颜色已复制"))
    );
    ctx.set_window_focused(false);
    ctx.input.alt = true;
    ctx.input.push_shortcut(Shortcut::new('c').alt());
    let out = ctx.frame(&mut screen, &mut pin);
    assert!(out.clipboard.is_none() && !out.focus_window);
}

#[test]
fn premultiplied_png_pin_scales_rgb_and_alpha_exactly_once() {
    let mut d = crisp_ipc::probe::descriptor(Generation(8));
    (d.width, d.height, d.stride, d.byte_len) = (4, 4, 20, 80);
    let mut pixels = memmap2::MmapMut::map_anon(d.validate().unwrap()).unwrap();
    for row in pixels.as_chunks_mut::<20>().0 {
        for pixel in row[..16].as_chunks_mut::<4>().0 {
            *pixel = [0, 0, 128, 128];
        }
    }
    let source = Overlay::from_mapping(d, pixels.make_read_only().unwrap()).unwrap();
    let mut pin = PinWindowState::from_overlay(
        PinOpenDto {
            pin_id: 1,
            title: String::new(),
            snapshot_desc: Some(d),
            text_snippet: None,
            qr_payloads: vec![],
        },
        Some(source),
    )
    .unwrap();
    let mut ctx = Context::new(daylight());
    let mut screen = Offscreen::new_transparent(320., 160., 1.).unwrap();
    for (opacity, zoom, expected) in [
        (1., 1., 0x80800000),
        (0.5, 1., 0x40400000),
        (0.5, 2., 0x40400000),
    ] {
        pin.set_opacity(opacity);
        pin.set_zoom(zoom);
        ctx.frame(&mut screen, &mut pin);
        assert_eq!(screen.snapshot().pixels[3 * 320 + 3], expected);
    }
    ctx.input.pointer = Some((3., 3.));
    ctx.input.alt = true;
    ctx.input.push_shortcut(cpui::Shortcut::new('c').alt());
    assert_eq!(
        ctx.frame(&mut screen, &mut pin).clipboard.as_deref(),
        Some("#FF0000")
    );
    ctx.input.pointer = Some((121., 90.));
    ctx.input.push_shortcut(cpui::Shortcut::new('c').alt());
    assert!(ctx.frame(&mut screen, &mut pin).clipboard.is_none());
}

#[test]
fn live_actions_are_available_from_more_and_as_pinned_buttons() {
    for pinned in [false, true] {
        for record in [false, true] {
            let mut view = editor(solid(900, 520), UiThemeDto::Light);
            view.select_monitor();
            if pinned {
                view.apply_preferences(&UiPreferencesDto {
                    hidden_tools: vec!["action:scroll".into(), "action:record".into()],
                    language: UiLanguageDto::ZhCn,
                    ..Default::default()
                });
            }
            let mut ctx = Context::new(daylight());
            let mut screen = Offscreen::new(900., 520., 1.).unwrap();
            ctx.frame(&mut screen, &mut view);
            if pinned {
                click(&mut ctx, if record { 736. } else { 704. }, 488.);
            } else {
                click(&mut ctx, 776., 488.);
                ctx.frame(&mut screen, &mut view);
                click(&mut ctx, 640., if record { 413. } else { 383. });
            }
            ctx.frame(&mut screen, &mut view);
            if !record {
                let region = view.document().canvas();
                assert_eq!(
                    view.take_outcome(),
                    Some(EditorOutcome::StartScroll { region })
                );
                continue;
            }
            assert!(!view.has_outcome());
            let nodes = &ctx.accessibility().nodes;
            if !cfg!(feature = "media") {
                assert!(
                    nodes
                        .iter()
                        .any(|(_, n)| n.value() == Some("当前版本不支持录屏"))
                );
                continue;
            }
            let label = "开始录制";
            assert!(nodes.iter().any(|(_, n)| n.label() == Some(label)));
            ctx.input.push_key(cpui::Key::Escape);
            ctx.frame(&mut screen, &mut view);
            assert!(view.selection().is_some());
            assert!(!view.has_outcome());
            assert!(
                !ctx.accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some(label))
            );
        }
    }
}
