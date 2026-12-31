#![forbid(unsafe_code)]

use cpui::{Context, Offscreen, Theme};
use crisp_ui::draw_canvas::{DrawBackdrop, FullScreenDrawView};

#[test]
fn presentation_switches_keep_ink_and_fit_a_page_backed_slide() {
    let mut view = FullScreenDrawView::default();
    let mut ctx = Context::new(Theme::light());
    let mut screen = Offscreen::new_transparent(800., 480., 1.).unwrap();
    assert!(matches!(view.backdrop(), DrawBackdrop::Transparent));
    view.begin((80., 80.));
    view.extend((500., 80.));
    view.end();
    for (key, background) in [('2', 0xfffffdf7), ('3', 0xff18252b), ('1', 0)] {
        ctx.input.text.push(key);
        ctx.frame(&mut screen, &mut view);
        let pixels = &screen.snapshot().pixels;
        assert_eq!(pixels[0], background);
        assert_eq!(pixels[80 * 800 + 120], 0xfff44959);
    }
    let dir = tempfile::tempdir().unwrap();
    let slide = dir.path().join("demo.png");
    let mut png = png::Encoder::new(std::fs::File::create(&slide).unwrap(), 1, 1);
    png.set_color(png::ColorType::Rgb);
    png.write_header()
        .unwrap()
        .write_image_data(&[12, 34, 56])
        .unwrap();
    view.set_backdrop(DrawBackdrop::slide(&slide).unwrap());
    std::fs::remove_file(&slide).unwrap();
    assert!(DrawBackdrop::slide(&slide).is_err());
    for key in ['2', '4'] {
        ctx.input.text.push(key);
        ctx.frame(&mut screen, &mut view);
    }
    assert!(matches!(
        view.backdrop(),
        DrawBackdrop::SlideImage {
            width: 1,
            height: 1,
            ..
        }
    ));
    let pixels = &screen.snapshot().pixels;
    assert_eq!(pixels[0], 0xff18252b);
    assert_eq!(pixels[400], 0xff0c2238);
    assert_eq!(pixels[80 * 800 + 250], 0xfff44959);
    assert_eq!(view.stroke_count(), 1);
    view.undo();
    ctx.frame(&mut screen, &mut view);
    assert_eq!(screen.snapshot().pixels[80 * 800 + 250], 0xff0c2238);
}

#[test]
fn file_card_drags_only_existing_files_and_blocks_idle_until_close() {
    use crisp_ipc::{Message, PinFileDto};
    use crisp_ui::{
        interactive::WarmIdle,
        pin::{PinContent, PinWindowState, format_file_size},
    };
    use std::time::{Duration, Instant};

    assert_eq!(format_file_size(0), "0 B");
    assert_eq!(format_file_size(1536), "1.5 KiB");
    assert_eq!(format_file_size(4 << 20), "4.0 MiB");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("演示 notes.txt");
    std::fs::write(&path, b"abc").unwrap();
    let file = PinFileDto {
        file_name: "演示 notes.txt".into(),
        path: path.to_str().unwrap().into(),
        byte_len: 3,
    };
    let mut pin = PinWindowState::from_file(71, file.clone()).unwrap();
    assert!(matches!(pin.content(), Some(PinContent::File(f)) if f == &file));
    assert!(pin.editor().is_err());
    let options = pin.options();
    assert!(options.nonactivating && options.always_on_top && !options.decorations);
    let mut ctx = Context::new(Theme::dark());
    let mut screen = Offscreen::new_transparent(382., 146., 1.).unwrap();
    assert!(ctx.frame(&mut screen, &mut pin).drawn);
    let mut idle = WarmIdle::default();
    let now = Instant::now();
    let ttl = Duration::from_secs(25);
    assert_eq!(
        idle.deadline(now, ttl, 0, usize::from(pin.is_open()), false),
        None
    );
    let drag = pin.drag_request().unwrap();
    drag.validate().unwrap();
    assert_eq!(drag.file_path, path);
    assert_eq!(pin.close(), Some(Message::PinClose(71)));
    assert_eq!(
        idle.deadline(now, ttl, 0, usize::from(pin.is_open()), false),
        Some(now + ttl)
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"abc");
    std::fs::remove_file(&path).unwrap();
    assert!(
        PinWindowState::from_file(72, file.clone())
            .unwrap()
            .drag_request()
            .is_err()
    );
    assert!(
        PinWindowState::from_file(
            73,
            PinFileDto {
                path: "relative".into(),
                ..file
            }
        )
        .is_err()
    );
}

#[test]
fn swatches_require_a_complete_color_and_preserve_explicit_alpha() {
    use crisp_ui::history_view::parse_color_swatch as parse;
    for (text, rgb, hex) in [
        ("#f0a", [255, 0, 170], "#FF00AA"),
        ("#0978DF", [9, 120, 223], "#0978DF"),
        (" #0978dfaa\n", [9, 120, 223], "#0978DFAA"),
        ("rgb(255, 128, 0)", [255, 128, 0], "#FF8000"),
        ("hsl(120, 100%, 50%)", [0, 255, 0], "#00FF00"),
        ("HSL(-120,100%,50%)", [0, 0, 255], "#0000FF"),
        ("hsl(240,0%,50%)", [128; 3], "#808080"),
    ] {
        let [r, g, b] = rgb;
        assert_eq!(parse(text), Some((r, g, b, hex.into())), "{text}");
    }
    for text in [
        "Color #ff00aa",
        "#fff is white",
        "#abcg",
        "#fff00ä",
        "#ff00aag0",
        "rgb(-1,2,3)",
        "rgb(1, 2, 256)",
        "rgb(1,2,3,0.5)",
        "hsl(NaN,1%,1%)",
        "hsl(120, 100, 50%)",
        "hsl(0,0%,101%)",
        "rgb(0,0,0) extra",
    ] {
        assert!(parse(text).is_none(), "{text}");
    }
}

#[cfg(unix)]
#[test]
fn legacy_card_grid_preferences_leave_the_visual_feed_and_selection_intact() {
    use crisp_core::{EventId, SessionId};
    use crisp_ipc::{
        Channel, Frame, HistoryHitDto, HistoryOriginDto, HistorySearchResultsDto, Message,
    };
    use crisp_ui::history_view::HistoryView;
    struct History(HistoryView);
    impl cpui::App for History {
        fn ui(&mut self, ui: &mut cpui::Ui<'_>) {
            self.0.show(ui).unwrap();
        }
    }
    let (agent, client) = Channel::pair().unwrap();
    let mut app = History(HistoryView::new(&client, SessionId(77)).unwrap());
    let _status = Frame::read(&agent).unwrap();
    let search = Frame::read(&agent).unwrap();
    let hits = ["#f0a", "hello", "rgb(30, 192, 42)"]
        .into_iter()
        .enumerate()
        .map(|(i, text)| HistoryHitDto {
            event_id: EventId(i as u64 + 1),
            origin: HistoryOriginDto::Clipboard,
            timestamp_ms: 0,
            source_app: Some("Paint".into()),
            preview_text: text.into(),
            format_names: vec![],
            favorite: false,
            pinned: false,
            use_count: 0,
            has_image: false,
            thumbnail_path: None,
            ocr_highlights: vec![],
        })
        .collect();
    app.0
        .handle(
            search.reply(Message::HistorySearchResults(HistorySearchResultsDto {
                hits,
                next_cursor: None,
                paused: false,
                total_events: 3,
            })),
        )
        .unwrap();
    let mut ctx = Context::new(Theme::light());
    let mut screen = Offscreen::new(1100., 690., 1.).unwrap();
    for cards in [false, true, false] {
        app.0.set_card_layout(cards);
        assert!(!app.0.history_card_layout());
        ctx.frame(&mut screen, &mut app);
        assert!(screen.snapshot().pixels.contains(&0xffff00aa));
        assert!(screen.snapshot().pixels.contains(&0xff1ec02a));
        if cards {
            ctx.input.push_key(cpui::Key::Down);
            ctx.frame(&mut screen, &mut app);
            assert_eq!(app.0.selected().unwrap().event_id, EventId(2));
        }
        let selected = app.0.selected().unwrap().event_id;
        app.0.toggle_card_layout();
        assert_eq!(app.0.selected().unwrap().event_id, selected);
    }
}

fn editor() -> crisp_ui::editor::EditorOverlay {
    use crisp_core::{ColorSpaceRef, Generation, PointI32, Rational};
    use crisp_ui::{editor::EditorOverlay, overlay::Overlay};
    let mut desc = crisp_ipc::probe::descriptor(Generation(8));
    desc.width = 800;
    desc.height = 600;
    desc.stride = 3200;
    desc.byte_len = 3200 * 600;
    desc.physical_origin = PointI32::default();
    desc.scale = Rational::ONE;
    desc.color_space = ColorSpaceRef::Srgb;
    let pixels = memmap2::MmapMut::map_anon(desc.validate().unwrap()).unwrap();
    let source = Overlay::from_mapping(desc, pixels.make_read_only().unwrap()).unwrap();
    EditorOverlay::from_overlay(source, vec![]).unwrap()
}

#[test]
fn preferences_roundtrip_and_hit_testing_follows_the_visible_toolbar() {
    use crisp_core::SessionId;
    use crisp_ipc::{Frame, Message, UiThemeDto};
    use crisp_platform::{Native, Platform};
    use crisp_ui::{editor::Tool, settings::SettingsView};
    use std::time::Duration;
    let create = || SettingsView::new(Native.capabilities(), Duration::from_secs(25));
    let mut settings = create();
    let persist = |message| {
        let frame = Frame {
            request_id: 1,
            session_id: SessionId(10),
            message,
        };
        let mut bytes = Vec::new();
        frame.write(&mut bytes).unwrap();
        let Message::UpdateUiPreferences(prefs) = Frame::read(&bytes[..]).unwrap().message else {
            panic!()
        };
        bytes.clear();
        frame
            .reply(Message::UiPreferencesState(prefs))
            .write(&mut bytes)
            .unwrap();
        let mut restored = create();
        restored.handle(Frame::read(&bytes[..]).unwrap().message);
        restored
    };
    settings.preferences.history_card_layout = true;
    settings = persist(settings.toggle_tool(Tool::Rect).unwrap());
    let mut editor = editor();
    editor.select_monitor();
    for theme in [UiThemeDto::Dark, UiThemeDto::Light, UiThemeDto::System] {
        settings = persist(settings.set_theme(theme));
        assert_eq!(settings.preferences.theme, theme);
        assert!(settings.preferences.history_card_layout);
        editor.apply_preferences(&settings.preferences);
        assert_eq!(editor.visible_tools()[1].0, Tool::Ellipse);
        let mut ctx = Context::new(Theme::light());
        ctx.set_themes(Theme::light(), Theme::dark());
        let mut screen = Offscreen::new(800., 600., 1.).unwrap();
        ctx.frame(&mut screen, &mut editor);
        assert_eq!(ctx.theme().is_dark(), theme == UiThemeDto::Dark);
        ctx.input.pointer = Some((404., 568.));
        ctx.input.pressed = true;
        ctx.input.released = true;
        ctx.frame(&mut screen, &mut editor);
        assert_eq!(editor.tool(), Tool::Ellipse);
    }
    settings = persist(settings.toggle_tool(Tool::Rect).unwrap());
    editor.apply_preferences(&settings.preferences);
    assert_eq!(editor.visible_tools()[1].0, Tool::Rect);
    settings = persist(settings.toggle_tool(Tool::Select).unwrap());
    editor.apply_preferences(&settings.preferences);
    assert_eq!(editor.visible_tools()[0].0, Tool::Rect);
    assert!(settings.preferences.hidden_tools.is_empty());
}

#[test]
fn recalled_capture_opens_selected_and_editable_without_auto_export() {
    use crisp_core::PointI32;
    use crisp_ui::editor::{CaptureIntent, Tool};
    for offset in [0, 255] {
        let mut view = editor();
        view.set_capture_intent(CaptureIntent::Recall { offset });
        assert_eq!(view.selection(), Some(view.document().canvas()));
        assert!(view.options().centered);
        assert!(!view.has_outcome());
        view.set_tool(Tool::Rect);
        view.pointer_down(PointI32 { x: 20, y: 35 });
        view.pointer_up(PointI32 { x: 80, y: 100 }).unwrap();
        assert_eq!(view.document().layers().len(), 1);
        view.undo();
        assert!(view.document().layers().is_empty());
    }
}

#[test]
fn quick_translate_uses_only_the_released_crop_and_skips_code() {
    use crisp_core::PointI32;
    use crisp_ipc::{CaptureCommitAction, TranslatedBlockDto};
    use crisp_ui::editor::{CaptureIntent, EditorOutcome};
    let mut view = editor();
    let mut ctx = Context::new(Theme::light());
    let mut screen = Offscreen::new(800., 600., 1.).unwrap();
    ctx.input.push_shortcut(cpui::Shortcut::new('c').alt());
    ctx.frame(&mut screen, &mut view);
    assert!(!view.has_outcome());
    view.pointer_down(PointI32 { x: 200, y: 150 });
    let end = PointI32 { x: 599, y: 449 };
    view.pointer_move(end);
    assert!(!view.has_outcome());
    view.pointer_up(end).unwrap();
    assert_eq!(view.take_outcome(), Some(EditorOutcome::QuickTranslate));
    let crop = view.export(CaptureCommitAction::RunOcr).unwrap();
    assert_eq!(crop.dto.crop, view.selection().unwrap());
    let path = crop.dto.sanitized_png_path.clone().unwrap();
    let file = std::io::BufReader::new(std::fs::File::open(&path).unwrap());
    let png = png::Decoder::new(file).read_info().unwrap();
    assert_eq!((png.info().width, png.info().height), (400, 300));
    drop(png);
    drop(crop);
    assert!(!std::path::Path::new(&path).exists());
    view.set_translation(
        ["hello", "```rs", "let x = 1;", "```"]
            .into_iter()
            .enumerate()
            .map(|(i, text)| TranslatedBlockDto {
                source: text.into(),
                translated: "你好".into(),
                x: 0.1,
                y: 0.1 + 0.2 * i as f64,
                w: 0.5,
                h: 0.15,
            })
            .collect(),
    );
    ctx.frame(&mut screen, &mut view);
    let pixels = &screen.snapshot().pixels;
    assert_eq!(pixels[182 * 800 + 241], 0xfffffefa);
    assert_ne!(pixels[302 * 800 + 241], 0xfffffefa);
    assert!(view.document().layers().is_empty());
    view.pointer_down(PointI32 { x: 10, y: 60 });
    ctx.input.cancel = true;
    ctx.frame(&mut screen, &mut view);
    assert_eq!(view.take_outcome(), Some(EditorOutcome::Cancel));
    let mut ordinary = editor();
    ordinary.set_capture_intent(CaptureIntent::Standard);
    ordinary.pointer_down(PointI32 { x: 10, y: 60 });
    ordinary.pointer_up(end).unwrap();
    assert!(!ordinary.has_outcome());
}

#[test]
fn quick_translate_ignores_an_unselected_display_and_can_return_to_editing() {
    use crisp_core::PointI32;
    use crisp_ui::editor::{CaptureIntent, EditorOutcome};
    let mut view = editor();
    view.set_capture_intent(CaptureIntent::QuickTranslate);
    let at = PointI32 { x: 300, y: 300 };
    view.pointer_down(at);
    view.pointer_up(at).unwrap();
    assert!(!view.has_outcome());
    assert!(view.selection().is_none());
    assert!(view.hover(at).is_some());
    view.pointer_down(at);
    view.pointer_up(PointI32 { x: 400, y: 400 }).unwrap();
    assert_eq!(view.take_outcome(), Some(EditorOutcome::QuickTranslate));
    let mut ctx = Context::new(Theme::light());
    let mut screen = Offscreen::new(800., 600., 1.).unwrap();
    ctx.input.push_shortcut(cpui::Shortcut::new('c').alt());
    ctx.frame(&mut screen, &mut view);
    view.pointer_down(at);
    view.pointer_up(PointI32 { x: 450, y: 455 }).unwrap();
    assert!(!view.has_outcome());
}

#[test]
fn toolbar_flags_respect_legacy_hides_and_keep_hidden_tools_keyboard_accessible() {
    use crisp_ui::{editor::Tool, settings::SettingsView};
    let mut settings = SettingsView::new(Default::default(), std::time::Duration::ZERO);
    let mut editor = editor();
    editor.select_monitor();
    let mut ctx = Context::new(Theme::light());
    let mut screen = Offscreen::new(800., 600., 1.).unwrap();
    ctx.frame(&mut screen, &mut editor);
    for (tool, key, id) in [
        (Tool::Line, 'l', "show:line"),
        (Tool::CurvedArrow, 'q', "show:curve"),
        (Tool::Highlighter, 'h', "show:highlight"),
        (Tool::NumberedStep, 'n', "show:step"),
        (Tool::GaussianBlur, 'b', "show:blur"),
        (Tool::Spotlight, 's', "show:spotlight"),
    ] {
        assert!(!tool.visible(&settings.preferences));
        ctx.input.push_shortcut(cpui::Shortcut::new(key));
        ctx.frame(&mut screen, &mut editor);
        assert_eq!(editor.tool(), tool);
        settings.toggle_tool(tool).unwrap();
        assert_eq!(settings.preferences.hidden_tools, [id]);
        settings.preferences.validate().unwrap();
        assert!(tool.visible(&settings.preferences));
        settings
            .preferences
            .hidden_tools
            .push(tool.label().to_ascii_lowercase());
        assert!(!tool.visible(&settings.preferences));
        settings.toggle_tool(tool).unwrap();
        assert_eq!(settings.preferences.hidden_tools, [id]);
        settings.toggle_tool(tool).unwrap();
        assert!(settings.preferences.hidden_tools.is_empty());
    }
    settings.preferences.hidden_tools = (0..crisp_ipc::MAX_HIDDEN_TOOLS)
        .map(|n| format!("other{n}"))
        .collect();
    for tool in [Tool::Rect, Tool::Line] {
        assert!(settings.toggle_tool(tool).is_none());
        settings.preferences.validate().unwrap();
    }
}
