#![forbid(unsafe_code)]

use cpui::{App, Context, Offscreen, Theme, Ui};
use crisp_core::{Availability, EventId, PlatformCapabilities};
use crisp_ipc::{
    HistoryActionDto as Action, HistoryHitDto, HistoryOriginDto, Message, SettingsRequest,
    SyncControlRequest, TranslationSettingsDto, UiLanguageDto as Language, UiThemeDto as Preset,
};
use crisp_ui::{
    collage_view::CollageView,
    draw_canvas::{DrawCanvas, InkTool},
    hud::Hud,
    i18n,
    settings::SettingsView,
    shelf::Shelf,
    theme,
};
use std::time::Duration;

fn hit(id: u64, text: &str, image: bool) -> HistoryHitDto {
    HistoryHitDto {
        event_id: EventId(id),
        origin: HistoryOriginDto::Clipboard,
        timestamp_ms: 1_735_689_600_000,
        source_app: Some("Paint".into()),
        preview_text: text.into(),
        format_names: vec!["public.text".into()],
        favorite: id == 1,
        pinned: false,
        use_count: 3,
        has_image: image,
        thumbnail_path: None,
        ocr_highlights: vec![],
    }
}

struct Panel<T> {
    view: T,
    show: fn(&mut T, &mut Ui<'_>) -> Option<Message>,
    paint: Option<fn(&T, &mut cpui::Frame<'_>, cpui::Rect)>,
    messages: Vec<Message>,
    theme: Preset,
    language: Language,
}

impl<T: 'static> App for Panel<T> {
    fn paint(&mut self, _: u32, frame: &mut cpui::Frame<'_>, rect: cpui::Rect) {
        if let Some(paint) = self.paint {
            paint(&self.view, frame, rect);
        }
    }
    fn ui(&mut self, ui: &mut Ui<'_>) {
        theme::apply_theme(ui, self.theme);
        i18n::apply_language(ui, self.language);
        if let Some(message) = (self.show)(&mut self.view, ui) {
            self.messages.push(message);
        }
    }
}

struct Screen<A> {
    ctx: Context,
    target: Offscreen,
    app: A,
}

impl<A: App> Screen<A> {
    fn new(w: f32, h: f32, app: A) -> Self {
        let mut screen = Self {
            ctx: Context::new(Theme::light()),
            target: Offscreen::new(w, h, 1.).unwrap(),
            app,
        };
        screen.frame();
        screen
    }
    fn frame(&mut self) {
        assert!(self.ctx.frame(&mut self.target, &mut self.app).drawn);
    }
    #[cfg(any(windows, target_os = "linux"))]
    fn check_captions(&self, width: f32) {
        for (name, inset) in [("Minimize", 86.), ("Maximize", 56.), ("Close", 26.)] {
            let (x, y) = self.point(name);
            assert!(
                (x - width + inset).abs() <= 0.5 && (y - 26.).abs() <= 0.5,
                "{name} at {x},{y}"
            );
        }
    }
    fn snapshot(&self, name: &str) {
        let Some(dir) = std::env::var_os("CRISP_UI_FRAMES") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let frame = self.target.snapshot();
        let out = std::fs::File::create(dir.join(format!("{name}.png"))).unwrap();
        let mut enc = png::Encoder::new(out, frame.width, frame.height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let rgba: Vec<_> = frame
            .pixels
            .iter()
            .flat_map(|pixel| {
                let [a, r, g, b] = pixel.to_be_bytes();
                [r, g, b, a]
            })
            .collect();
        enc.write_header().unwrap().write_image_data(&rgba).unwrap();
    }
    fn has(&self, text: &str) -> bool {
        self.ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some(text) || n.value() == Some(text))
    }
    #[cfg(unix)]
    fn copied(&mut self, name: &str) -> Option<String> {
        self.ctx.input.pointer = Some(self.point(name));
        self.ctx.input.pressed = true;
        self.ctx.input.released = true;
        self.ctx.frame(&mut self.target, &mut self.app).clipboard
    }
    fn point(&self, name: &str) -> (f32, f32) {
        let tree = self.ctx.accessibility();
        let bounds = tree
            .nodes
            .iter()
            .rev()
            // Prefer an interactive control over matching static text in the content pane.
            .find(|(_, n)| n.label() == Some(name))
            .or_else(|| {
                tree.nodes
                    .iter()
                    .rev()
                    .find(|(_, n)| n.value() == Some(name))
            })
            .unwrap_or_else(|| {
                panic!(
                    "missing {name}: {:?}",
                    tree.nodes
                        .iter()
                        .filter_map(|(_, n)| n.label())
                        .collect::<Vec<_>>()
                )
            })
            .1
            .bounds()
            .unwrap();
        (
            ((bounds.x0 + bounds.x1) / 2.) as f32,
            ((bounds.y0 + bounds.y1) / 2.) as f32,
        )
    }
    fn advance(&mut self, ms: u64) {
        let start = self.ctx.input.time.unwrap_or_else(std::time::Instant::now);
        for i in 1..=ms.div_ceil(20) {
            self.ctx.input.time = Some(start + Duration::from_millis((i * 20).min(ms)));
            self.frame();
        }
    }
    fn click(&mut self, name: &str) {
        let (x, y) = self.point(name);
        let frame = self.target.snapshot();
        assert!(
            x >= 0. && x < frame.width as f32 && y >= 0. && y < frame.height as f32,
            "offscreen {name} at {x}, {y}"
        );
        self.ctx.input.pointer = Some((x, y));
        self.ctx.input.pressed = true;
        self.ctx.input.released = true;
        self.frame();
        self.frame();
    }
}

fn panel<T>(view: T, show: fn(&mut T, &mut Ui<'_>) -> Option<Message>) -> Panel<T> {
    Panel {
        view,
        show,
        paint: None,
        messages: vec![],
        theme: Preset::Light,
        language: Language::En,
    }
}

fn settings(h: f32) -> Screen<Panel<SettingsView>> {
    let mut view = SettingsView::new(
        PlatformCapabilities {
            screen_capture: Availability::NeedsPermission,
            ..Default::default()
        },
        Duration::from_secs(25),
    );
    view.preferences.language = Language::En;
    Screen::new(780., h, panel(view, SettingsView::show))
}

// Sample logical coordinates from the native CPUI surface, including Retina.
fn settings_pixel(s: &Screen<Panel<SettingsView>>, x: f32, y: f32) -> u32 {
    let frame = s.target.snapshot();
    let scale = frame.width as f32 / 780.;
    frame.pixels[(y * scale) as usize * frame.width as usize + (x * scale) as usize]
}

#[test]
fn shortcut_row_highlight_and_input_use_the_same_full_width() {
    use cpui::{Key, Shortcut};
    for (theme, scale) in [(Preset::Light, 1.), (Preset::Dark, 2.)] {
        let mut s = settings(560.);
        s.ctx = Context::new(if theme == Preset::Dark {
            theme::night_flight()
        } else {
            theme::daylight()
        });
        s.app.theme = theme;
        s.app.view.preferences.theme = theme;
        s.target = Offscreen::new(780., 560., scale).unwrap();
        s.frame();
        s.click("Shortcuts");
        s.app.view.handle(default_hotkeys());
        s.frame();
        s.app.messages.clear();

        let y = s.point("Capture Region").1;
        assert!(!s.has("Edit") && !s.has("Reset"));
        let cap = s.point("Record shortcut for Capture Region");
        assert_eq!(s.point("Capture Full Display").1 - y, 34.);
        let (left, mid, right) = (220., 440., 760.);
        let sample = |s: &Screen<_>| [left + 2., mid, right - 3.].map(|x| settings_pixel(s, x, y));
        let base = settings_pixel(&s, mid, y);
        let sheet = settings_pixel(&s, right + 1., y);
        assert_eq!(sample(&s), [base; 3]);
        assert_ne!(base, sheet);
        s.ctx.input.pointer = Some((mid, y));
        s.frame();
        let hover = settings_pixel(&s, mid, y);
        assert_ne!(hover, base);
        assert_eq!(sample(&s), [hover; 3]);
        // Both arcs change with the center. The outside corners remain clear.
        for x in [left + 4., right - 5.] {
            assert_eq!(settings_pixel(&s, x, y - 13.), hover);
        }
        // Winc's shortcut groups use a 10 pt radius. A regular 12 pt
        // settings group would clip the highlight at these Retina pixels.
        if scale == 2. {
            for x in [left + 2., right - 3.] {
                assert_eq!(settings_pixel(&s, x, y - 13.), hover);
            }
        }
        for x in [left, right - 1. / scale] {
            assert_eq!(settings_pixel(&s, x, y - 17.), sheet);
        }
        // Dividers are inset and never change the row height.
        assert_eq!(settings_pixel(&s, left + 12., y + 17.), base);
        assert_ne!(settings_pixel(&s, left + 14., y + 17.), base);
        assert_ne!(settings_pixel(&s, right - 15., y + 17.), base);
        assert_eq!(settings_pixel(&s, right - 13., y + 17.), base);
        s.snapshot(if scale == 1. { "hover" } else { "hover-dark" });

        assert!(s.has("Edit") && !s.has("Reset"));
        let edit = s.point("Edit");
        assert!(edit.0 < cap.0 && (edit.1 - cap.1).abs() < 0.51);
        let before = settings_pixel(&s, edit.0, edit.1 - 8.);
        s.ctx.input.pointer = Some(edit);
        s.frame();
        assert_ne!(before, settings_pixel(&s, edit.0, edit.1 - 8.));
        assert_eq!(sample(&s), [hover; 3]);
        // Moving onto the child button must not drop the parent's hover.
        s.ctx.input.pointer = Some(cap);
        s.frame();
        assert_eq!(sample(&s), [hover; 3]);
        s.ctx.input.pointer = Some((right + 1., y));
        s.frame();
        assert_eq!(sample(&s), [base; 3]);
        for (x, key) in [(left + 2., Key::Escape), (right - 3., Key::F7)] {
            s.ctx.input.pointer = Some((x, y));
            s.ctx.input.pressed = true;
            s.ctx.input.released = true;
            s.frame();
            s.ctx.input.pointer = None;
            s.frame();
            s.advance(200);
            assert_eq!(s.point("Capture Full Display").1 - y, 108.);
            let selected = settings_pixel(&s, mid, y);
            assert_ne!(selected, base);
            assert_eq!(sample(&s), [selected; 3]);
            assert_eq!(s.point("Capture Region").1, y);
            if key == Key::Escape {
                s.snapshot(if scale == 1. {
                    "editing"
                } else {
                    "editing-dark"
                });
                s.ctx.input.push_key(key);
                s.frame();
                s.advance(200);
                assert!(s.app.messages.is_empty());
                assert_eq!(sample(&s), [base; 3]);
            } else {
                s.ctx.input.push_shortcut(Shortcut::new(key));
                s.frame();
                assert!(s.app.messages.is_empty());
                assert!(s.has("F7"));
                s.click("Save");
                assert!(
                    matches!(s.app.messages.pop(), Some(Message::HotkeysUpdate(bindings))
                    if bindings[0].shortcut.as_deref().is_some_and(|v|v.ends_with("Alt+A || F7")))
                );
            }
        }
    }
}

#[test]
fn winc_inline_links_change_only_the_selected_command_and_cancel_does_not_write() {
    use cpui::{Key, Shortcut};
    let mut s = settings(560.);
    s.target = Offscreen::new(800., 560., 2.).unwrap();
    s.app.view.preferences.language = Language::ZhCn;
    s.frame();
    s.click("快捷键");
    s.app.view.handle(default_hotkeys());
    s.frame();
    s.app.messages.clear();
    let title = s.point("区域截屏");
    assert!(!s.has("编辑") && !s.has("恢复默认"));
    s.ctx.input.pointer = Some(title);
    s.frame();
    let edit = s.point("编辑");
    assert!(edit.0 > title.0 && edit.0 < s.point("录制 区域截屏").0);
    assert!(!s.has("恢复默认"));
    s.snapshot("keys-hover-cn");
    s.ctx.input.pointer = Some(edit);
    s.advance(600);
    assert!(
        !s.ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.role() == cpui::accesskit::Role::Tooltip)
    );
    s.click("编辑");
    s.advance(60);
    let distance = s.point("全屏截屏").1 - title.1;
    assert!((34.0..108.0).contains(&distance), "{distance}");
    s.snapshot("keys-opening-cn");
    s.advance(140);
    assert_eq!(s.point("全屏截屏").1 - title.1, 108.);
    assert_eq!(s.point("区域截屏"), title);
    s.snapshot("keys-edit-cn");
    let original = Shortcut::command('a').alt();
    let remove = format!("移除 {original}");
    s.click(&remove);
    assert!(!s.has(&remove));
    s.ctx.input.push_shortcut(Shortcut::new(Key::F8));
    s.frame();
    s.click("取消");
    s.advance(200);
    assert!(s.app.messages.is_empty());
    s.ctx.input.pointer = Some(title);
    s.frame();
    assert!(!s.has("恢复默认"));
    s.click("编辑");
    s.advance(200);
    assert!(s.has(&remove));
    s.ctx.input.push_shortcut(Shortcut::new(Key::F7));
    s.frame();
    assert!(s.app.messages.is_empty());
    s.snapshot("keys-draft-cn");
    s.click("保存");
    let Some(Message::HotkeysUpdate(changed)) = s.app.messages.pop() else {
        panic!()
    };
    assert!(
        changed[0]
            .shortcut
            .as_deref()
            .unwrap()
            .ends_with("Alt+A || F7")
    );
    s.ctx.input.pointer = Some(title);
    s.advance(200);
    assert!(s.has("已修改") && s.has("已修改 1 个命令的快捷键"));
    assert!(s.point("恢复默认").0 < s.point("编辑").0);
    s.snapshot("keys-reset-cn");
    s.click("恢复默认");
    s.advance(200);
    assert!(!s.has("已修改") && !s.has("恢复默认"));
    let Some(Message::HotkeysUpdate(restored)) = s.app.messages.pop() else {
        panic!()
    };
    assert!(restored[0].shortcut.as_deref().unwrap().ends_with("Alt+A"));
    assert_eq!(restored[1..], changed[1..]);
    assert!(s.app.messages.is_empty());
}

#[test]
fn minimum_window_keeps_four_long_shortcuts_and_both_edit_actions_reachable() {
    use cpui::Shortcut;
    let mut s = settings(460.);
    s.target = Offscreen::new(640., 460., 1.).unwrap();
    let aliases = [
        "mod-alt-shift-f1 mod-alt-shift-f2",
        "mod-alt-shift-f3 mod-alt-shift-f4",
        "mod-alt-shift-f5 mod-alt-shift-f6",
        "mod-alt-shift-f7 mod-alt-shift-f8",
    ];
    s.app.view.preferences.controls.shortcuts =
        vec![("capture.action:save".into(), Some(aliases.join(" || ")))];
    s.frame();
    s.click("Shortcuts");
    s.app.view.handle(default_hotkeys());
    s.frame();
    s.app.messages.clear();
    s.click("Search commands");
    s.ctx.input.text = "Save PNG".into();
    s.frame();
    s.frame();
    let name = s.point("Save PNG");
    s.ctx.input.pointer = Some(name);
    s.frame();
    assert!(s.point("Reset").0 > name.0 && s.point("Edit").0 > s.point("Reset").0);
    s.snapshot("keys-min-hover");
    s.click("Edit");
    s.advance(200);
    s.snapshot("keys-min-edit");
    let removes = aliases.map(|chord| {
        let (a, b) = chord.split_once(' ').unwrap();
        format!(
            "Remove {} {}",
            Shortcut::parse(a).unwrap(),
            Shortcut::parse(b).unwrap()
        )
    });
    let mut last = 220.;
    for label in removes.iter().map(String::as_str).chain(["Cancel", "Save"]) {
        let (x, y) = s.point(label);
        assert!(
            (last + 12. ..620.).contains(&x) && (0. ..460.).contains(&y),
            "{label} @ {x}, {y} after {last}"
        );
        last = x;
    }
    s.click(&removes[3]);
    assert!(!s.has(&removes[3]));
    s.click("Cancel");
    s.advance(200);
    assert!(s.app.messages.is_empty());
    s.click("Save PNG");
    s.advance(200);
    assert!(s.has(&removes[3]));
    s.click(&removes[0]);
    s.click("Save");
    let Some(Message::UpdateUiPreferences(changes)) = s.app.messages.pop() else {
        panic!("no persisted changes");
    };
    let remaining = changes.controls.shortcuts[0].1.as_ref().unwrap();
    assert_eq!(remaining.split(" || ").count(), 3);
    assert!(!remaining.contains("f1"));
}

#[test]
fn keyboard_button_finds_actual_bound_sequences_and_third_stroke_restarts() {
    use cpui::{Key, Shortcut};
    let mut s = settings(560.);
    s.app
        .view
        .preferences
        .controls
        .shortcuts
        .push(("capture.action:save".into(), Some("f7 || f8 f9".into())));
    s.click("Shortcuts");
    s.app.view.handle(default_hotkeys());
    s.frame();
    s.app.messages.clear();
    s.click("Record keys");
    s.ctx.input.push_shortcut(Shortcut::new(Key::F8));
    s.frame();
    assert!(s.has("No command uses this shortcut"));
    s.ctx.input.push_shortcut(Shortcut::new(Key::F9));
    s.frame();
    assert!(s.has("Record shortcut for Save PNG"));
    assert!(!s.has("Record shortcut for Capture Region"));
    s.snapshot("keys-query");
    s.ctx.input.push_shortcut(Shortcut::command('a').alt());
    s.frame();
    assert!(s.has("Record shortcut for Capture Region"));
    assert!(!s.has("Record shortcut for Save PNG"));
    s.click("Record keys");
    assert!(s.has("Record shortcut for Capture Region"));
    s.ctx.input.push_key(Key::Escape);
    s.frame();
    assert!(s.has("Record shortcut for Save PNG"));
    assert!(s.app.messages.is_empty());
}

#[test]
fn saving_a_two_stroke_chord_moves_only_the_conflict_and_opens_the_real_export_picker() {
    use cpui::{Key, Shortcut};
    use crisp_ui::editor::EditorOverlay;
    let mut s = settings(560.);
    s.app.view.preferences.controls.shortcuts =
        vec![("capture.Rect".into(), Some("f6 || f7 f8".into()))];
    s.click("Shortcuts");
    s.app.view.handle(default_hotkeys());
    s.frame();
    s.app.messages.clear();
    s.click("Search commands");
    s.ctx.input.text = "Save PNG".into();
    s.frame();
    s.frame();
    s.click("Record shortcut for Save PNG");
    s.advance(200);
    s.ctx.input.push_shortcut(Shortcut::new(Key::F7));
    s.frame();
    s.ctx.input.push_shortcut(Shortcut::new(Key::F8));
    s.frame();
    assert!(s.app.messages.is_empty());
    s.snapshot("keys-chord");
    s.click("Save");
    let Some(Message::UpdateUiPreferences(prefs)) = s.app.messages.pop() else {
        panic!()
    };
    let bindings = &prefs.controls.shortcuts;
    assert!(bindings.contains(&("capture.action:save".into(), Some("mod-s || f7 f8".into()))));
    assert!(bindings.contains(&("capture.Rect".into(), Some("f6".into()))));
    let mut overlay =
        EditorOverlay::from_overlay(crisp_ui::overlay::Overlay::fixture().unwrap(), vec![])
            .unwrap();
    overlay.apply_preferences(&prefs);
    overlay.select_monitor();
    let mut editor = Screen::new(800., 560., overlay);
    for (key, opens) in [
        (Shortcut::new(Key::F8), false),
        (Shortcut::new(Key::F7), false),
        (Shortcut::new(Key::F8), true),
        (Shortcut::command('s'), true),
    ] {
        editor.ctx.input.push_shortcut(key);
        let dialog = editor
            .ctx
            .frame(&mut editor.target, &mut editor.app)
            .file_dialog;
        assert_eq!(dialog.is_some(), opens, "{key}");
        if let Some((id, dialog)) = dialog {
            assert_eq!(dialog.kind, cpui::FileDialogKind::SaveFile);
            editor.ctx.input.file_dialog = Some((id, vec![]));
            editor.frame();
        }
        assert!(!editor.app.has_outcome());
    }
}

#[test]
fn settings_repaints_hover_and_rounded_ends_on_rotating_buffers() {
    // A full redraw can hide stale ends left behind on an older window surface.
    let prepare = || {
        let mut s = settings(560.);
        s.click("Shortcuts");
        s.app.view.handle(default_hotkeys());
        s.frame();
        s
    };
    let (mut a, mut b) = (prepare(), prepare());
    let y = a.point("Capture Region").1;
    let nav = a.point("General");
    let cap = a.point("Record shortcut for Capture Region");
    let mut retained = cpui::MappedOffscreen::new(780, 560, 3).unwrap();
    let mut full = cpui::MappedOffscreen::new(780, 560, 1).unwrap();
    let start = std::time::Instant::now();
    for (i, point) in [
        nav,
        (222., y),
        cap,
        (757., y + 34.),
        (440., y),
        nav,
        (757., y),
        (761., y),
        (222., y + 34.),
        nav,
    ]
    .into_iter()
    .enumerate()
    {
        for s in [&mut a, &mut b] {
            s.ctx.input.time = Some(start + Duration::from_millis(i as u64 * 20));
            s.ctx.input.pointer = Some(point);
        }
        full.invalidate();
        assert!(retained.frame(&mut a.ctx, &mut a.app).drawn);
        assert!(full.frame(&mut b.ctx, &mut b.app).drawn);
        if let Some(index) = retained
            .pixels()
            .iter()
            .zip(full.pixels())
            .position(|(a, b)| a != b)
        {
            panic!(
                "stale settings pixel at ({}, {}) on frame {i}",
                index % 780,
                index / 780
            );
        }
    }
}

#[test]
fn settings_mode_slides_one_rounded_selection_across_different_widths() {
    let mut s = settings(560.);
    s.app.view.preferences.theme = Preset::System;
    s.app.view.preferences.language = Language::ZhCn;
    s.app.theme = Preset::System;
    s.app.language = Language::ZhCn;
    let start = std::time::Instant::now() + Duration::from_secs(1);
    let draw = |s: &mut Screen<Panel<SettingsView>>, ms| {
        s.ctx.input.time = Some(start + Duration::from_millis(ms));
        s.frame();
    };
    for t in [0, 200, 400] {
        draw(&mut s, t);
    }
    let (auto, y) = s.point("跟随系统");
    let (light, _) = s.point("浅色");
    let (dark, _) = s.point("深色");
    // Noto CJK can reach eight pixels above the center. Check uninterrupted
    // fill in both margins so glyph ink cannot be mistaken for a split card.
    let fill = settings_pixel(&s, auto, y - 9.);
    let bounds = |s: &Screen<_>| {
        let scan = |row| {
            let xs: Vec<_> = (auto as i32 - 35..dark as i32 + 23)
                .filter(|x| settings_pixel(s, *x as f32, row) == fill)
                .collect();
            assert!(
                xs.len() > 28 && xs.windows(2).all(|pair| pair[0] + 1 == pair[1]),
                "unexpected selection fill at y={row}: {xs:?}"
            );
            [xs[0] as f32, *xs.last().unwrap() as f32]
        };
        let top = scan(y - 9.);
        let bottom = scan(y + 9.);
        for edge in 0..2 {
            assert!(
                (top[edge] - bottom[edge]).abs() <= 2.,
                "{top:?} / {bottom:?}"
            );
        }
        top
    };
    let from = bounds(&s);
    assert!(((from[0] + from[1]) / 2. - auto).abs() <= 1.);
    s.snapshot("mode-before");
    s.ctx.input.pointer = Some((light, y));
    s.ctx.input.pressed = true;
    s.ctx.input.released = true;
    for t in [410, 425, 460] {
        draw(&mut s, t);
    }
    let moving = bounds(&s);
    s.snapshot("mode-slide");
    for t in [475, 500, 525, 550, 575] {
        draw(&mut s, t);
    }
    let to = bounds(&s);
    s.snapshot("mode-light");
    assert!(((to[0] + to[1]) / 2. - light).abs() <= 1.);
    assert!(to[1] - to[0] < from[1] - from[0]);
    // 50 ms into Winc's 150 ms cubic ease-out, both edges travel ~70%.
    for edge in 0..2 {
        let expected = from[edge] + (to[edge] - from[edge]) * (1. - (2_f32 / 3.).powi(3));
        assert!(
            (moving[edge] - expected).abs() <= 2.,
            "{from:?} -> {moving:?} -> {to:?}"
        );
    }
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.theme == Preset::Light)
    );
    s.ctx.input.push_key(cpui::Key::Right);
    draw(&mut s, 591);
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.theme == Preset::Dark)
    );
}

#[test]
fn settings_theme_caption_and_thumbnail_share_the_ring_and_action() {
    let mut s = settings(560.);
    let (x, y) = s.point("Rice Paper");
    let (first, _) = s.point("Daylight");
    let left = x - (x - first) / 2. + 6.;
    let thumb = (x, y - 40.);
    let ring =
        |s: &Screen<_>| [-3., -2., -1., 0., 1.].map(|dx| settings_pixel(s, left + dx, thumb.1));
    let base = ring(&s);
    s.ctx.input.pointer = Some((x, y));
    s.frame();
    let hover = ring(&s);
    s.snapshot("theme-hover");
    assert_ne!(base, hover);
    s.ctx.input.pointer = Some(thumb);
    s.frame();
    assert_eq!(ring(&s), hover);
    s.ctx.input.pressed = true;
    s.ctx.input.released = true;
    s.frame();
    s.frame();
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.theme == Preset::RicePaper)
    );
    s.click("Daylight");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.theme == Preset::Light)
    );
}

#[test]
fn settings_nav_keeps_selection_and_does_not_repeat_visible_labels() {
    let mut s = settings(560.);
    let start = std::time::Instant::now();
    let mut elapsed = 0;
    let mut rest_on = |s: &mut Screen<Panel<SettingsView>>, label: &str| {
        s.ctx.input.pointer = Some(s.point(label));
        let has_hint = |s: &Screen<Panel<SettingsView>>| {
            s.ctx
                .accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.role() == cpui::accesskit::Role::Tooltip)
        };
        for ms in [0, 200, 499, 500] {
            s.ctx.input.time = Some(start + Duration::from_millis(elapsed + ms));
            s.frame();
            if ms < 500 {
                assert!(!has_hint(s), "early tooltip for {label} at {ms}ms");
            }
        }
        elapsed += 1000;
        has_hint(s)
    };
    assert!(!rest_on(&mut s, "Light"));
    let nav = s.point("Appearance").1;
    let other = s.point("General").1;
    let row = |s: &Screen<_>, y| [12., 140., 181.].map(|x| settings_pixel(s, x, y));
    let unselected = row(&s, other);
    let selected = row(&s, nav);
    assert_ne!(selected, unselected);
    assert_eq!(selected, [selected[1]; 3]);
    assert!(!rest_on(&mut s, "Appearance"));
    assert_eq!(row(&s, nav), selected);
    assert!(!rest_on(&mut s, "General"));
    assert_eq!(row(&s, nav), selected);
    assert_ne!(row(&s, other), unselected);
    s.snapshot("navigation-hover");
    s.click("General");
    assert_eq!(row(&s, other), selected);
    assert_eq!(row(&s, nav), unselected);
    s.click("Shortcuts");
    s.app.view.handle(default_hotkeys());
    s.frame();
    assert!(!rest_on(&mut s, "Keymap"));
    assert!(!rest_on(&mut s, "Record shortcut for Capture Region"));
    assert!(s.has("Shortcuts"));
    s.click("About");
    assert!(!rest_on(&mut s, "Copy version"));
    // A real icon-only button still has an accessible hint.
    s.click("Clipboard");
    assert!(rest_on(&mut s, "Open clipboard history"));
}

#[test]
fn auto_snap_edits_the_same_preference_in_capture_and_search() {
    use crisp_ipc::UiSnapMode;
    let mut s = settings(560.);
    s.click("Capture & markup");
    assert!(s.has("Auto snap"));
    assert_eq!(s.app.view.preferences.controls.snap_mode, UiSnapMode::Smart);
    s.click("Windows only");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p))
        if p.controls.snap_mode == UiSnapMode::Window)
    );
    s.click("Search settings");
    s.ctx.input.text = "仅窗口".into();
    s.frame();
    s.frame();
    assert!(s.has("Auto snap"));
    s.click("Windows only");
    assert!(s.app.messages.is_empty());
    s.click("Off");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p))
        if p.controls.snap_mode == UiSnapMode::Off)
    );
    s.click("Capture & markup");
    s.click("Smart");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p))
        if p.controls.snap_mode == UiSnapMode::Smart)
    );
}

#[test]
fn search_fields_keep_their_full_height_for_clicks_and_accessibility() {
    let mut s = settings(560.);
    s.click("Shortcuts");
    s.app.view.handle(default_hotkeys());
    s.frame();
    for dy in [-13., 13.] {
        for name in ["Search settings", "Search commands"] {
            let tree = s.ctx.accessibility();
            let (id, node) = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(name))
                .unwrap();
            let bounds = node.bounds().unwrap();
            assert_eq!(bounds.y1 - bounds.y0, 28., "{name}");
            let (x, y) = s.point(name);
            s.ctx.input.pointer = Some((x, y + dy));
            s.ctx.input.pressed = true;
            s.ctx.input.released = true;
            s.frame();
            assert_eq!(s.ctx.accessibility().focus, *id, "{name} at {dy}");
        }
    }
}

#[test]
fn settings_search_keeps_the_rail_and_edits_the_real_startup_preference() {
    let mut s = settings(560.);
    let rail = ["General", "Clipboard", "About"].map(|name| s.point(name));
    let search = "Search settings";
    s.click(search);
    s.ctx.input.text = "startup".into();
    s.frame();
    s.frame();
    assert_eq!(
        rail,
        ["General", "Clipboard", "About"].map(|name| s.point(name))
    );
    assert!(s.has("Record clipboard on startup") && !s.has("Light"));
    assert!(s.has("Launch at login"));
    s.snapshot("search-startup");
    assert!(s.app.messages.is_empty());
    s.click("Pause history on startup");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.controls.pause_on_start)
    );
    let enabled = |s: &Screen<Panel<SettingsView>>, name| {
        s.ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == cpui::accesskit::Role::Switch && node.label() == Some(name)
            })
            .unwrap()
            .1
            .toggled()
    };
    assert_eq!(
        enabled(&s, "Record clipboard on startup"),
        Some(cpui::accesskit::Toggled::False)
    );
    s.click(search);
    s.ctx.input.push_key(cpui::Key::Escape);
    s.frame();
    s.frame();
    s.snapshot("search-esc");
    assert!(s.has("Light") && !s.has("Pause history on startup"));
    s.click("General");
    assert_eq!(
        enabled(&s, "Pause history on startup"),
        Some(cpui::accesskit::Toggled::True)
    );
    assert!(s.app.messages.is_empty());
}

#[test]
fn settings_search_only_opens_services_and_matching_commands_on_request() {
    let mut s = settings(560.);
    let search = |s: &mut Screen<Panel<SettingsView>>, text: &str| {
        s.click("Search settings");
        s.ctx.input.text = text.into();
        s.frame();
        s.frame();
        assert!(s.app.messages.is_empty(), "{text} caused a request");
    };
    search(&mut s, "no-results-9732");
    assert!(s.has("No matching settings") && !s.has("Mode"));
    s.click("Clear search");
    assert!(s.has("Light"));
    search(&mut s, "Rice Paper");
    s.click("Rice Paper");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.theme == Preset::RicePaper)
    );
    s.ctx.input.push_key(cpui::Key::Escape);
    s.frame();
    s.frame();
    search(&mut s, "provider");
    s.click("OCR and translation service");
    assert_eq!(s.app.messages.pop(), Some(Message::TranslationStatus));
    search(&mut s, "Save PNG");
    s.click("View matching commands");
    assert_eq!(s.app.messages.pop(), Some(Message::HotkeysRequest));
    s.app.view.handle(default_hotkeys());
    s.frame();
    assert!(s.has("Save PNG"));
    assert!(s.has("Record shortcut for Save PNG"));
    assert!(!s.has("Record shortcut for Capture Region"));
    s.click("Record shortcut for Save PNG");
    s.ctx.input.push_key(cpui::Key::Escape);
    s.frame();
    assert!(s.has("Record shortcut for Save PNG") && s.app.messages.is_empty());
}

#[test]
fn switches_move_one_inset_thumb_and_leave_the_option_in_place() {
    let mut s = settings(560.);
    s.click("General");
    let name = "Pause history on startup";
    let (x, y) = s.point(name);
    let start = std::time::Instant::now() + Duration::from_secs(1);
    let draw = |s: &mut Screen<_>, ms| {
        s.ctx.input.time = Some(start + Duration::from_millis(ms));
        s.frame();
    };
    let thumb = |s: &Screen<_>| {
        let pixels: Vec<i32> = (-16..16)
            .filter(|dx| settings_pixel(s, x + *dx as f32, y) == 0xffffffff)
            .collect();
        assert!(
            (12..=14).contains(&pixels.len()),
            "thumb at {x} {y}: {pixels:?}"
        );
        assert!(pixels.windows(2).all(|a| a[1] == a[0] + 1));
        (pixels[0] + pixels.last().unwrap() + 1) as f32 / 2.
    };
    draw(&mut s, 0);
    let at_rest = thumb(&s);
    assert!((at_rest + 7.).abs() <= 1.);
    let before = s.target.snapshot().pixels.clone();
    s.ctx.input.pointer = Some((x, y));
    draw(&mut s, 610);
    draw(&mut s, 1260);
    assert!(
        before == s.target.snapshot().pixels,
        "hover changed a switch"
    );
    s.ctx.input.pressed = true;
    s.ctx.input.released = true;
    for t in [1300, 1310, 1325, 1350] {
        draw(&mut s, t);
    }
    let moving = thumb(&s);
    s.snapshot("switch-slide");
    for t in [1375, 1400, 1425, 1450, 1460] {
        draw(&mut s, t);
    }
    let at_end = thumb(&s);
    assert!((at_end - 7.).abs() <= 1.);
    assert!(
        (moving - (at_rest + 14. * (1. - (2_f32 / 3.).powi(3)))).abs() <= 1.,
        "{at_rest} -> {moving} -> {at_end}"
    );
    assert_eq!(s.point(name), (x, y));
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.controls.pause_on_start)
    );
    s.ctx.input.push_key(cpui::Key::Space);
    draw(&mut s, 1480);
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if !p.controls.pause_on_start)
    );
}

#[test]
fn keymap_menu_paints_one_active_band_and_executes_the_keyboard_target() {
    let mut s = settings(560.);
    s.click("Shortcuts");
    s.app.view.handle(default_hotkeys());
    s.frame();
    s.click("Keymap");
    let first = "Use window shortcuts only";
    let next = "Reset global shortcuts";
    let (x, y) = s.point(first);
    let (_, other) = s.point(next);
    let start = std::time::Instant::now() + Duration::from_secs(1);
    s.ctx.input.pointer = Some((x, y));
    for ms in [0, 60, 120, 240, 380, 700] {
        s.ctx.input.time = Some(start + Duration::from_millis(ms));
        s.frame();
    }
    let band = |s: &Screen<_>, y| {
        (x as i32 - 48..x as i32 + 48)
            .filter(|x| settings_pixel(s, *x as f32, y) == 0xff2b66d2)
            .count()
    };
    s.snapshot("keymap-menu");
    assert!(band(&s, y) > 30 && band(&s, other) == 0);
    assert!(
        !s.ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.role() == cpui::accesskit::Role::Tooltip)
    );
    s.ctx.input.push_key(cpui::Key::Down);
    s.frame();
    s.frame();
    s.snapshot("keymap-menu-down");
    assert!(
        band(&s, y) == 0 && band(&s, other) > 30,
        "first {}, second {}",
        band(&s, y),
        band(&s, other)
    );
    s.ctx.input.push_key(cpui::Key::Enter);
    s.frame();
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::HotkeysUpdate(Vec::new()))
    );
}

#[test]
fn permission_checks_and_status_messages_do_not_resize_settings_or_setup() {
    let mut s = settings(560.);
    s.click("Permissions");
    let permission = s.point("Check again");
    s.click("Check again");
    assert_eq!(permission, s.point("Check again"));
    assert!(!s.has("View status details") && !s.has("View error details"));
    let long_message = "A long response which should only be visible on request. ".repeat(8);
    s.app
        .view
        .handle(Message::SettingsResponse(crisp_ipc::SettingsResponse::Ack(
            long_message.clone(),
        )));
    s.frame();
    assert_eq!(permission, s.point("Check again"));
    assert!(!s.has(&long_message));
    s.click("View status details");
    assert!(s.has(&long_message));
    s.ctx.input.push_key(cpui::Key::Escape);
    s.frame();
    s.frame();
    assert!(!s.has(&long_message));
    assert_eq!(permission, s.point("Check again"));
    s.app.view.begin_setup();
    s.frame();
    s.frame();
    assert!(s.has("Screen recording"));
    assert!(!s.has("Accessibility") && !s.has("Open Settings · Accessibility"));
    assert!(!s.has("Control snapping (optional)"));
    let actions = (s.point("Continue"), s.point("Check again"));
    s.click("Check again");
    assert!(!s.has("View status details") && !s.has("View error details"));
    s.app
        .view
        .handle(Message::Error(crisp_ipc::ErrorCode::Busy));
    s.frame();
    assert_eq!(actions, (s.point("Continue"), s.point("Check again")));
    assert!(!s.has("Request failed (Busy)"));
}

#[test]
fn permissions_respects_the_installed_build_and_disabled_controls() {
    let mut window = settings(560.);
    let view = &mut window.app.view;
    view.capabilities.offline_ocr = Availability::Available;
    view.capabilities.global_hotkeys = Availability::Available;
    view.preferences.controls.disable_capture = true;
    view.preferences.controls.disable_global_shortcuts = true;
    window.click("Permissions");
    window.frame();
    assert!(window.has("Disabled"));
    assert!(!window.has("Needs permission"));
    if cfg!(feature = "vision") {
        assert_eq!(
            window.app.view.capabilities.offline_ocr,
            Availability::Available
        );
        assert!(!window.has("Not included in this build"));
    } else {
        assert_eq!(
            window.app.view.capabilities.offline_ocr,
            Availability::Unsupported
        );
        assert!(window.has("Not included in this build"));
    }
}

fn default_hotkeys() -> Message {
    use crisp_ipc::{HotkeyActionDto::*, HotkeyBindingDto as Binding, HotkeysStateDto};
    let modifier = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    let bindings = [
        CaptureRegion,
        CaptureFullDisplay,
        ClipboardHistory,
        ScrollCapture,
        RecordRegion,
    ]
    .map(|action| Binding {
        action,
        shortcut: Some(format!(
            "{modifier}+Alt+{}",
            action.default_letter().unwrap()
        )),
    })
    .into();
    Message::HotkeysState(HotkeysStateDto {
        bindings,
        errors: vec![],
    })
}

#[test]
fn native_window_layouts_fit_the_default_size() {
    let mut view = SettingsView::new(
        PlatformCapabilities {
            screen_capture: Availability::Available,
            ..Default::default()
        },
        Duration::from_secs(25),
    );
    view.preferences.language = Language::ZhCn;
    let mut s = Screen::new(800., 560., panel(view, SettingsView::show));
    if std::env::var_os("CRISP_UI_FRAMES").is_some() {
        s.target = Offscreen::new(800., 560., 2.).unwrap();
    }
    s.frame();
    s.frame();
    s.snapshot("appearance");
    s.app.view.begin_setup();
    s.frame();
    s.snapshot("welcome");
    s.click("继续");
    s.snapshot("features");
    s.click("继续");
    s.snapshot("ready");
    s.click("完成设置");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(prefs)) if prefs.controls.setup_complete)
    );
    for (label, name) in [
        ("截图与标注", "toolbar"),
        ("快捷键", "keys"),
        ("通用", "general"),
        ("剪贴板", "clipboard"),
        ("识别与翻译", "translation"),
        ("动作规则", "rules"),
        ("设备同步", "sync"),
        ("权限与诊断", "permissions"),
        ("关于", "about"),
    ] {
        s.click(label);
        if name == "clipboard" {
            s.app.view.handle(Message::ClipboardStatusResponse(
                crisp_ipc::ClipboardStatusDto {
                    paused: false,
                    total_events: 270,
                    smart_paste_owned: false,
                    projection: Default::default(),
                    last_app: None,
                },
            ));
            s.frame();
        }
        if name == "keys" {
            s.app.view.handle(default_hotkeys());
            s.frame();
            s.frame();
        }
        s.snapshot(name);
        assert!(s.point("搜索设置").0 < 200.);
    }
}

#[cfg(unix)]
#[test]
fn about_is_searchable_and_copies_the_actual_build_version_without_requesting_agent_data() {
    let mut s = settings(460.);
    s.click("Search settings");
    s.ctx.input.text = "version".into();
    s.frame();
    s.frame();
    s.click("About");
    let tree = s.ctx.accessibility();
    let button = |label| {
        tree.nodes
            .iter()
            .find_map(|(_, n)| {
                (n.role() == cpui::accesskit::Role::Button && n.label() == Some(label)).then_some(n)
            })
            .unwrap()
    };
    let version = button("Copy version");
    assert_eq!(version.description(), Some(env!("CARGO_PKG_VERSION")));
    let bounds = version.bounds().unwrap();
    assert_eq!(bounds.y1 - bounds.y0, 24.);
    // The product is centered on the settings pane, not the full window.
    assert!(((bounds.x0 + bounds.x1) / 2. - (780. + 200.) / 2.).abs() <= 1.);
    assert!(s.has(std::env::consts::ARCH));
    assert_eq!(
        button("License").description(),
        Some(env!("CARGO_PKG_LICENSE"))
    );
    assert_eq!(
        s.copied("Copy version").as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert!(s.app.messages.is_empty());
}

#[test]
fn clipboard_settings_keep_the_running_monitor_separate_from_startup_and_list_preferences() {
    let mut s = settings(560.);
    s.click("Clipboard");
    assert_eq!(s.app.messages.pop(), Some(Message::ClipboardStatusRequest));
    s.app.view.handle(Message::ClipboardStatusResponse(
        crisp_ipc::ClipboardStatusDto {
            total_events: 271,
            paused: false,
            smart_paste_owned: false,
            projection: Default::default(),
            last_app: None,
        },
    ));
    s.frame();
    s.point("271 entries");
    assert!(!s.has("Refresh clipboard status"));
    s.click("Open clipboard history");
    assert_eq!(s.app.messages.pop(), Some(Message::HistoryOpen));
    s.click("Record clipboard history");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::HistoryAction(Action::SetPaused(true)))
    );
    s.app.view.handle(Message::HistoryActionResult(
        crisp_ipc::HistoryActionResultDto {
            ok: true,
            paused: true,
            message: String::new(),
        },
    ));
    s.frame();
    s.click("History density");
    s.click("Compact");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.controls.compact_history && !p.controls.pause_on_start)
    );
    s.click("Record clipboard on startup");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.controls.compact_history && p.controls.pause_on_start)
    );
    s.click("Record clipboard history");
    assert_eq!(
        s.app.messages,
        [Message::HistoryAction(Action::SetPaused(false))]
    );
}

#[test]
fn first_run_skip_is_private_and_reopening_does_not_commit_partial_changes() {
    let mut s = settings(560.);
    s.app.view.begin_setup();
    s.frame();
    s.click("Skip setup");
    let Some(Message::UpdateUiPreferences(skipped)) = s.app.messages.pop() else {
        panic!()
    };
    assert!(skipped.controls.setup_complete && skipped.controls.pause_on_start);
    s.click("Open setup");
    s.click("Continue");
    s.click("Screenshots");
    s.click("Record clipboard on startup");
    s.click("Global shortcuts");
    s.click("Back");
    assert!(s.app.messages.is_empty());
    s.click("Continue");
    s.click("Continue");
    s.point("Screenshots are off");
    s.click("Finish setup");
    let Some(Message::UpdateUiPreferences(saved)) = s.app.messages.pop() else {
        panic!()
    };
    assert!(
        saved.controls.disable_capture
            && saved.controls.setup_complete
            && !saved.controls.pause_on_start
            && saved.controls.disable_global_shortcuts
    );
    s.click("Capture & markup");
    s.click("Enable screenshots");
    let Some(Message::UpdateUiPreferences(enabled)) = s.app.messages.pop() else {
        panic!()
    };
    let mut expected = saved;
    expected.controls.disable_capture = false;
    assert_eq!(enabled, expected);
}

#[test]
fn shortcut_groups_keep_launch_actions_with_their_window_commands() {
    let mut s = settings(580.);
    s.click("Shortcuts");
    assert_eq!(s.app.messages.pop(), Some(Message::HotkeysRequest));
    s.app.view.handle(Message::HotkeysState(Default::default()));
    s.frame();
    let recording = s.point("Record shortcut for Record Region").1;
    assert!(s.point("Record shortcut for Scroll Capture").1 < recording);
    let tool = s.point("Record shortcut for Curved arrow").1;
    assert!(s.point("Record shortcut for Capture Region").1 < tool && tool < recording);
    assert!(recording < s.point("Record shortcut for Live ink").1);
    assert!(s.point("Search commands").1 < s.point("Keymap").1);
    // The whole row works, including the label away from the keycap.
    let search = s.point("Search commands");
    s.click("Capture Region");
    s.ctx
        .input
        .push_shortcut(cpui::Shortcut::new(cpui::Key::F7));
    s.frame();
    assert!(s.app.messages.is_empty());
    s.ctx.input.push_key(cpui::Key::Enter);
    s.frame();
    s.advance(200);
    let keymap = s.point("Keymap");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::HotkeysUpdate(bindings)) if bindings[0].shortcut.as_deref()==Some("F7"))
    );
    // CPUI keeps offscreen actions in the accessibility tree with empty bounds.
    let visible = |ctx: &Context, name: &str| {
        let tree = ctx.accessibility();
        let (_, node) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some(name))
            .unwrap();
        !node.bounds().unwrap().is_empty()
    };
    let first = "Record shortcut for Capture Region";
    let last = "Record shortcut for Discard";
    assert!(visible(&s.ctx, first) && !visible(&s.ctx, last));
    s.ctx.input.pointer = Some((450., 360.));
    s.ctx.input.scroll = 10000.;
    s.frame();
    s.frame();
    assert_eq!(s.point("Search commands"), search);
    assert_eq!(s.point("Keymap"), keymap);
    assert!(!visible(&s.ctx, first) && visible(&s.ctx, last));
    s.click("Search commands");
    s.ctx.input.text = "Live ink".into();
    s.frame();
    s.frame();
    let row = s.point("Record shortcut for Live ink");
    s.click("Record shortcut for Live ink");
    s.ctx
        .input
        .push_shortcut(cpui::Shortcut::new(cpui::Key::F7));
    s.frame();
    s.frame();
    s.advance(200);
    let error = s.point("Already assigned to 「Capture Region」");
    assert!(error.1 > row.1 && error.1 < row.1 + 92.);
    assert_eq!(search, s.point("Search commands"));
    s.click("Save");
    assert!(s.app.messages.is_empty());
    s.click("Cancel");
    s.advance(200);
    s.click("Record shortcut for Live ink");
    s.ctx
        .input
        .push_shortcut(cpui::Shortcut::new(cpui::Key::F8));
    s.advance(200);
    s.click("Save");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.controls.shortcuts.contains(&("record.ink".into(),Some("f8".into()))))
    );
    assert!(
        !s.ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Record shortcut for Curved arrow"))
    );
    assert!(s.app.messages.is_empty());
}

#[test]
fn numbered_clipboard_shortcuts_warn_before_reassignment_even_in_filtered_settings() {
    use cpui::Shortcut;
    let mut s = settings(580.);
    s.click("Shortcuts");
    assert_eq!(s.app.messages.pop(), Some(Message::HotkeysRequest));
    s.app.view.handle(Message::HotkeysState(Default::default()));
    s.frame();
    s.click("Search commands");
    s.ctx.input.text = "Toggle sidebar".into();
    s.frame();
    s.frame();
    for (key, owner) in [
        (Shortcut::command('1'), "Copy visible item 1"),
        (Shortcut::command('9').shift(), "Copy as plain text 9"),
    ] {
        s.click("Record shortcut for Toggle sidebar");
        s.ctx.input.push_shortcut(key);
        s.frame();
        s.frame();
        s.point(&format!(
            "Saving moves {key} from “{owner}” to this command"
        ));
        assert!(s.app.messages.is_empty());
        s.ctx.input.push_key(cpui::Key::Escape);
        s.frame();
        s.advance(200);
        assert!(s.app.messages.is_empty());
    }
}

#[test]
fn shortcut_search_keeps_recording_context_and_workspace_conflicts() {
    use cpui::{Key, Shortcut};
    for (query, label, id, reserved, owner) in [
        (
            "workspace",
            "Save workspace",
            "pin.workspace-save",
            Shortcut::command('s'),
            "Save pin as PNG",
        ),
        (
            "select next image",
            "Select next image",
            "collage.next",
            Shortcut::new(Key::F4),
            "Add PNGs",
        ),
        (
            "start recording",
            "Start recording",
            "capture.record-start",
            Shortcut::command('s'),
            "Save PNG",
        ),
    ] {
        let mut s = settings(580.);
        s.click("Shortcuts");
        assert_eq!(s.app.messages.pop(), Some(Message::HotkeysRequest));
        s.app.view.handle(Message::HotkeysState(Default::default()));
        s.frame();
        if id == "collage.next" {
            s.click("Search commands");
            s.ctx.input.text = "Add PNGs".into();
            s.frame();
            s.frame();
            s.click("Record shortcut for Add PNGs");
            s.ctx.input.push_shortcut(reserved);
            s.advance(200);
            s.click("Save");
            s.advance(200);
            assert!(matches!(
                s.app.messages.pop(),
                Some(Message::UpdateUiPreferences(_))
            ));
        }
        s.click("Search commands");
        if id == "collage.next" {
            s.ctx.input.push_key(Key::SelectAll);
            s.frame();
        }
        s.ctx.input.text = query.into();
        s.frame();
        s.frame();
        let record = format!("Record shortcut for {label}");
        s.click(&record);
        s.ctx.input.push_shortcut(reserved);
        s.frame();
        s.frame();
        assert!(s.has(&format!(
            "Saving moves {reserved} from “{owner}” to this command"
        )));
        assert!(s.app.messages.is_empty());
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        s.advance(200);
        s.click(&record);
        s.ctx.input.push_shortcut(Shortcut::new(Key::F8));
        s.advance(200);
        s.click("Save");
        assert!(
            matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(prefs)) if prefs.controls.shortcuts.contains(&(id.into(),Some("f8".into()))))
        );
    }
}

#[test]
fn save_uses_the_platform_chord_until_reassigned_or_cleared() {
    use cpui::Shortcut;
    use crisp_ui::{editor::EditorOverlay, overlay::Overlay};
    let mut editor = EditorOverlay::from_overlay(Overlay::fixture().unwrap(), vec![]).unwrap();
    editor.select_monitor();
    let mut editor = Screen::new(800., 560., editor);
    let mut preferences = crisp_ipc::UiPreferencesDto::default();
    for (override_key, should_open) in [
        (vec![], true),
        (
            vec![("capture.action:save".into(), Some("f9".into()))],
            false,
        ),
        (vec![("capture.action:save".into(), None)], false),
        // A binding saved before the new default must win.
        (
            vec![("capture.action:style".into(), Some("mod-s".into()))],
            false,
        ),
    ] {
        preferences.controls.shortcuts = override_key;
        editor.app.apply_preferences(&preferences);
        editor.ctx.input.push_shortcut(Shortcut::command('s'));
        let dialog = editor
            .ctx
            .frame(&mut editor.target, &mut editor.app)
            .file_dialog;
        assert_eq!(dialog.is_some(), should_open);
        if let Some((id, choice)) = dialog {
            assert_eq!(choice.kind, cpui::FileDialogKind::SaveFile);
            editor.ctx.input.file_dialog = Some((id, vec![]));
            editor.frame();
        }
        assert!(!editor.app.has_outcome());
    }
}

#[test]
fn recording_a_hidden_save_action_survives_ipc_and_dispatches_only_in_the_editor() {
    use cpui::Shortcut;
    use crisp_ipc::{CaptureCommitAction, Frame, ToolbarPosition};
    use crisp_ui::editor::{EditorOutcome, EditorOverlay};
    let mut s = settings(580.);
    s.click("Capture & markup");
    s.click("Hidden");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.controls.toolbar.contains(&("action:save".into(),ToolbarPosition::Hidden)))
    );
    s.click("Shortcuts");
    assert_eq!(s.app.messages.pop(), Some(Message::HotkeysRequest));
    s.app.view.handle(Message::HotkeysState(Default::default()));
    s.frame();
    s.click("Search commands");
    s.ctx.input.text = "Save PNG".into();
    s.frame();
    s.click("Record shortcut for Save PNG");
    // The existing rectangle shortcut is reserved even when the list is filtered.
    s.ctx.input.push_shortcut(Shortcut::new('r'));
    s.frame();
    assert!(s.app.messages.is_empty());
    s.advance(200);
    s.click("Cancel");
    s.advance(200);
    let key = Shortcut::command('s').shift();
    s.click("Record shortcut for Save PNG");
    s.advance(200);
    s.click(&format!("Remove {}", Shortcut::command('s')));
    s.ctx.input.push_shortcut(key);
    s.frame();
    assert!(s.app.messages.is_empty());
    s.click("Save");
    s.advance(200);
    let frame = Frame {
        request_id: 4,
        session_id: crisp_core::SessionId(1),
        message: s.app.messages.pop().unwrap(),
    };
    let mut bytes = vec![];
    frame.write(&mut bytes).unwrap();
    let Message::UpdateUiPreferences(prefs) = Frame::read(&bytes[..]).unwrap().message else {
        panic!()
    };
    assert!(
        prefs
            .controls
            .shortcuts
            .iter()
            .any(|(id, spec)| id == "capture.action:save" && spec == &key.to_text())
    );
    let mut editor =
        EditorOverlay::from_overlay(crisp_ui::overlay::Overlay::fixture().unwrap(), vec![])
            .unwrap();
    editor.apply_preferences(&prefs);
    editor.select_monitor();
    let mut editor = Screen::new(800., 560., editor);
    editor.ctx.input.preedit = "正在输入".into();
    editor.ctx.input.push_shortcut(key);
    editor.frame();
    assert!(!editor.app.has_outcome());
    editor.ctx.input.preedit.clear();
    editor.ctx.input.push_shortcut(key);
    let dialog = editor
        .ctx
        .frame(&mut editor.target, &mut editor.app)
        .file_dialog
        .unwrap();
    assert_eq!(dialog.1.kind, cpui::FileDialogKind::SaveFile);
    assert!(!editor.app.has_outcome());
    let selection = editor.app.selection();
    editor.ctx.input.file_dialog_unavailable = Some(dialog.0);
    editor.frame();
    assert!(!editor.app.has_outcome());
    assert_eq!(editor.app.selection(), selection);
    let chosen = tempfile::tempdir().unwrap();
    let file = chosen.path().join("我的截图.png");
    let taken = chosen.path().join("已有.png");
    std::fs::write(&taken, b"existing").unwrap();
    for invalid in [taken, chosen.path().join("文稿.pdf")] {
        editor.ctx.input.push_shortcut(key);
        let (id, _) = editor
            .ctx
            .frame(&mut editor.target, &mut editor.app)
            .file_dialog
            .unwrap();
        editor.ctx.input.file_dialog = Some((id, vec![invalid]));
        editor.frame();
        assert!(!editor.app.has_outcome());
        assert_eq!(editor.app.selection(), selection);
    }
    editor.ctx.input.push_shortcut(key);
    let (id, _) = editor
        .ctx
        .frame(&mut editor.target, &mut editor.app)
        .file_dialog
        .unwrap();
    editor.ctx.input.file_dialog = Some((id, vec![file.with_extension("")]));
    editor.frame();
    assert_eq!(
        editor.app.take_outcome(),
        Some(EditorOutcome::Commit(CaptureCommitAction::SavePng(Some(
            file.to_str().unwrap().into()
        ))))
    );
    s.click("Record shortcut for Save PNG");
    s.advance(200);
    s.click(&format!("Remove {key}"));
    assert!(s.app.messages.is_empty());
    s.click("Save");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.controls.shortcuts.contains(&("capture.action:save".into(),None)))
    );
}

#[test]
fn settings_navigate_all_sections_and_only_send_requested_changes() {
    let mut s = settings(1100.);
    s.click("Rice Paper");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.theme==Preset::RicePaper)
    );
    s.click("Shortcuts");
    assert_eq!(s.app.messages.pop(), Some(Message::HotkeysRequest));
    s.app.view.handle(Message::HotkeysState(Default::default()));
    s.frame();
    s.click("Capture & markup");
    s.click("Curved arrow");
    s.click("Toolbar");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.controls.toolbar.contains(&("Curve".into(), crisp_ipc::ToolbarPosition::Bar)))
    );
    s.click("Select");
    s.click("Hidden");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.controls.toolbar.contains(&("Select".into(),crisp_ipc::ToolbarPosition::Hidden)))
    );
    assert!(
        !s.ctx
            .accessibility()
            .nodes
            .iter()
            .any(|(_, n)| n.label() == Some("Show history as a card grid"))
    );
    s.click("Save PNG");
    s.click("Toolbar");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.controls.toolbar.contains(&("action:save".into(),crisp_ipc::ToolbarPosition::Bar)))
    );
    s.click("Reset toolbar");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::UpdateUiPreferences(p)) if p.controls.toolbar.is_empty())
    );
    s.click("Clipboard");
    assert_eq!(s.app.messages.pop(), Some(Message::ClipboardStatusRequest));
    s.click("General");
    s.click("Interface language");
    s.click("简体中文");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::UpdateUiPreferences(p)) if p.language==Language::ZhCn)
    );
    assert_eq!(s.ctx.locale(), cpui::Locale::zh_cn());
    s.click("界面语言");
    s.click("English");
    s.app.messages.clear();
    s.click("Shortcuts");
    s.click("Translation");
    s.click("Action rules");
    s.click("Load rules");
    s.click("Device sync");
    assert!(s.app.view.status.is_none());
    s.click("Refresh status");
    s.click("List peers");
    assert!(s.app.view.status.is_none());
    s.click("Permissions");
    for action in [
        "Open Screen Recording Settings",
        "Control snapping (optional)",
        "Open Accessibility Settings",
    ] {
        assert_eq!(s.has(action), cfg!(target_os = "macos"), "{action}");
    }
    s.click("About");
    assert!(s.point("Copy version").0 > 184.);
    assert_eq!(
        s.app.messages,
        [
            Message::HotkeysRequest,
            Message::TranslationStatus,
            Message::SettingsRequest(SettingsRequest::ListActionRules),
            Message::SyncControlRequest(SyncControlRequest::Status),
            Message::SyncControlRequest(SyncControlRequest::ListPeers),
            Message::ClipboardStatusRequest,
        ]
    );
}

const AUTOMATIC: &str = r#"{"config":{"provider":"auto"},"providers":{"apple":"NeedsUserGesture","bergamot":"Unsupported","glossary":"Available"},"pair":["en","zh"]}"#;

fn translation(h: f32, info: &str) -> Screen<Panel<SettingsView>> {
    let mut s = settings(h);
    s.click("Translation");
    assert_eq!(s.app.messages.pop(), Some(Message::TranslationStatus));
    s.app.view.handle(Message::TranslationInfo(info.into()));
    s.frame();
    s
}

fn service(s: &mut Screen<Panel<SettingsView>>, name: &str) {
    let choice = match name {
        "/chat/completions" => "Chat Completions",
        "/messages" => "Messages",
        "/responses" => "Responses",
        "/api/chat" => "Ollama Chat",
        "/translate" => "DeepL Translate",
        _ => name,
    };
    let custom = name.starts_with('/');
    if !custom || !s.has("API protocol") {
        s.click("Translation service");
        assert!(!s.has("/messages"));
        s.click(if custom { "Custom service" } else { name });
        s.frame();
        let other = if name == "Always offline" {
            "Bilibili (free)"
        } else {
            "Always offline"
        };
        assert!(!s.has(other), "service menu stayed open");
    }
    if custom {
        s.click("API protocol");
        s.click(choice);
        s.frame();
        assert!(!s.has("DeepL Translate"), "protocol menu stayed open");
    }
}

fn type_field(s: &mut Screen<Panel<SettingsView>>, name: &str, value: &str) {
    s.click(name);
    s.ctx.input.text.push_str(value);
    s.frame();
}

#[cfg(feature = "vision")]
#[test]
fn built_in_qr_and_managed_model_status_are_independent_of_system_ocr() {
    let info = AUTOMATIC.replace(
        r#""providers":{"#,
        r#""bergamot_directions":{"en-zh":"Available"},"providers":{"ppocr":"Available","#,
    );
    let s = translation(930., &info);
    assert!(s.has("QR scanning") && s.has("Built in"));
    assert!(s.has("Chinese and English OCR") && s.has("Installed"));
    assert!(s.has("Bergamot · Chinese ↔ English") && !s.has("Offline model not installed"));
    assert!(s.app.messages.is_empty());
}

#[test]
fn first_translation_can_be_decided_in_settings_without_an_implicit_save() {
    let first = AUTOMATIC.replacen('{', r#"{"needs_choice":true,"#, 1);
    let mut s = translation(670., &first);
    s.snapshot("translation-first-use");
    assert!(s.has("Recommended · Bilibili (free)"));
    assert!(s.has("Choose now or when you first translate."));
    assert!(!s.has("Save") && s.app.messages.is_empty());
    service(&mut s, "Bilibili (free)");
    s.click("Discard");
    assert!(s.has("Choose now or when you first translate.") && s.app.messages.is_empty());
    service(&mut s, "Always offline");
    s.click("Save");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::TranslationConfig(TranslationSettingsDto {
            provider: Some("auto".into()),
            ..Default::default()
        }))
    );
    s.app
        .view
        .handle(Message::TranslationInfo(AUTOMATIC.into()));
    s.frame();
    assert!(
        s.has("Use an offline service on this device.")
            && !s.has("Choose now or when you first translate.")
    );
    assert!(!s.has("Save"));
}

#[test]
fn bilibili_needs_explicit_selection_and_save_without_a_connection_form() {
    let mut s = translation(670., AUTOMATIC);
    service(&mut s, "Bilibili (free)");
    assert!(s.has("Bilibili receives the text you translate. Images stay on this device."));
    assert!(!s.has("API Key") && !s.has("Base URL") && !s.has("Model"));
    assert!(s.app.messages.is_empty());
    s.click("Discard");
    assert!(s.has("Offline model not installed") && !s.has("Save") && s.app.messages.is_empty());
    service(&mut s, "Bilibili (free)");
    s.click("Save");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::TranslationConfig(TranslationSettingsDto {
            provider: Some("bilibili".into()),
            ..Default::default()
        }))
    );
    let active = r#"{"config":{"provider":"bilibili"},"providers":{"bilibili":"Available"}}"#;
    s.app.view.handle(Message::TranslationInfo(active.into()));
    s.frame();
    assert!(s.has("Index-Translate-9B") && !s.has("Save"));
    assert!(s.app.messages.is_empty());
}

#[test]
fn a_translation_override_keeps_the_online_disclosure_visible_while_editing() {
    let mut s = translation(
        670.,
        r#"{"config":{"provider":"bilibili"},"saved_config":{"provider":"auto"}}"#,
    );
    service(&mut s, "Bergamot · Chinese ↔ English");
    assert!(s.has("An override sends translation text to Bilibili."));
    assert!(s.has("Environment settings still take priority after saving."));
    assert!(!s.has("Save to apply. Text stays on this device."));
    let mut s = translation(
        670.,
        r#"{"config":{"provider":"auto"},"saved_config":{"provider":"apple"}}"#,
    );
    service(&mut s, "Bilibili (free)");
    assert!(s.has("An override is active. Bilibili receives only text when used."));
    assert!(s.app.messages.is_empty());
}

#[cfg(feature = "vision")]
#[test]
fn choosing_a_service_never_installs_a_pack_and_each_install_is_independent() {
    // Settings windows share the active OCR job. Keep this mock and the
    // refresh it triggers out of concurrently running window tests.
    if std::env::var_os("CRISP_TEST_SETTINGS_INSTALL").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", std::thread::current().name().unwrap()])
            .env("CRISP_TEST_SETTINGS_INSTALL", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }
    static REQUESTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    crisp_ui::settings::install_ocr_probes(|| Availability::Unsupported, || true);
    crisp_ui::settings::install_pack_manager(|kind| {
        REQUESTS.lock().unwrap().push(kind.into());
        Ok(())
    });
    let mut s = translation(950., AUTOMATIC);
    assert!(s.has("Not installed"));
    assert!(s.has("Install OCR below or on first use for screen translation."));
    let ocr = "Install Chinese and English OCR 20.5 MiB";
    let translate = "Install English → Simplified Chinese 35.0 MiB";
    let reverse = "Install Simplified Chinese → English 47.6 MiB";
    assert!(s.has("Optional offline models") && s.has(ocr) && s.has(translate));
    service(&mut s, "Bergamot · Chinese ↔ English");
    s.click("Discard");
    service(&mut s, "Bilibili (free)");
    s.click("Discard");
    assert!(REQUESTS.lock().unwrap().is_empty());
    s.click(ocr);
    let wait = |s: &mut Screen<Panel<SettingsView>>| {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while s.app.messages.is_empty() {
            assert!(std::time::Instant::now() < deadline);
            s.frame();
        }
        // CPUI can run several passes per click. This offscreen panel has no
        // host to mark the refresh in flight between passes. Consume every
        // refresh for this install before starting the next one.
        for message in s.app.messages.drain(..) {
            assert_eq!(message, Message::TranslationStatus);
        }
    };
    wait(&mut s);
    assert_eq!(*REQUESTS.lock().unwrap(), ["ocr"]);
    let installed = AUTOMATIC.replace(r#""glossary":"Available""#, r#""ppocr":"Available""#);
    s.app.view.handle(Message::TranslationInfo(installed));
    s.frame();
    assert!(!s.has("Install OCR below or on first use for screen translation."));
    assert!(!s.has(ocr) && s.has(translate) && s.has("Offline model not installed"));
    s.click(translate);
    wait(&mut s);
    assert_eq!(*REQUESTS.lock().unwrap(), ["ocr", "en-zh"]);
    s.app
        .view
        .handle(Message::TranslationInfo(AUTOMATIC.replace(
            r#""providers":{"#,
            r#""bergamot_directions":{"en-zh":"Available"},"providers":{"ppocr":"Available","#,
        )));
    s.frame();
    assert!(!s.has(translate) && s.has(reverse));
    s.click(reverse);
    wait(&mut s);
    assert_eq!(*REQUESTS.lock().unwrap(), ["ocr", "en-zh", "zh-en"]);
}

#[test]
fn automatic_distinguishes_missing_from_installed_translation_without_exposing_json() {
    let mut s = translation(560., AUTOMATIC);
    assert!(s.has("Offline model not installed"));
    assert!(!s.has("Base URL") && !s.has("Save") && !s.has("Variable name"));
    assert!(!s.has(AUTOMATIC));
    let refresh = s.point("Refresh translation status");
    s.click("Refresh translation status");
    assert_eq!(s.app.messages.pop(), Some(Message::TranslationStatus));
    s.app.view.handle(Message::TranslationInfo(
        AUTOMATIC.replace("NeedsUserGesture", "Available"),
    ));
    s.frame();
    assert_eq!(refresh, s.point("Refresh translation status"));
    assert!(s.has("Apple Translation") && !s.has("Offline model not installed"));
    assert!(s.has("Screenshot OCR"));
    assert!(s.app.messages.is_empty());
}

#[test]
fn model_picker_queries_only_on_open_searches_locally_and_keeps_selection_in_the_draft() {
    let mut s = translation(460., AUTOMATIC);
    service(&mut s, "/messages");
    type_field(&mut s, "Base URL", "https://gateway.test/prefix/v1/");
    type_field(&mut s, "API Key", "sk-test-demo");
    assert!(s.app.messages.is_empty());
    s.click("Choose model");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::TranslationModelsRequest(
            crisp_ipc::TranslationModelsRequestDto {
                provider: "messages".into(),
                endpoint: "https://gateway.test/prefix/v1/messages".into(),
                use_saved_key: false,
                key: Some("sk-test-demo".into())
            }
        ))
    );
    assert!(s.has("Loading models…"));
    s.app.view.handle(Message::TranslationModels(
        crisp_ipc::TranslationModelsDto {
            ids: vec!["alpha".into(), "org/beta:3".into(), "gamma".into()],
            truncated: false,
        },
    ));
    s.frame();
    assert!(s.has("alpha"));
    type_field(&mut s, "Search models", "BeTA");
    assert!(!s.has("alpha") && s.has("org/beta:3"));
    s.click("org/beta:3");
    s.frame();
    assert!(!s.has("Search models") && s.app.messages.is_empty());
    s.click("Save");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::TranslationKey(crisp_ipc::TranslationKeyDto {
            provider: "messages".into(),
            endpoint: "https://gateway.test/prefix/v1/messages".into(),
            model: Some("org/beta:3".into()),
            key: "sk-test-demo".into(),
        }))
    );
}

#[test]
fn model_picker_never_persists_the_list_and_allows_retry_and_manual_entry() {
    let mut s = translation(
        560.,
        r#"{"config":{"provider":"responses","endpoint":"https://gateway.test/v1/responses","model":"mine","api_key_file":"private-path"}}"#,
    );
    let expected = Message::TranslationModelsRequest(crisp_ipc::TranslationModelsRequestDto {
        provider: "responses".into(),
        endpoint: "https://gateway.test/v1/responses".into(),
        use_saved_key: true,
        key: None,
    });
    s.click("Choose model");
    assert_eq!(s.app.messages.pop().as_ref(), Some(&expected));
    s.app.view.handle(Message::TranslationError(
        "server refused secret-with-contents".into(),
    ));
    s.frame();
    assert!(
        !s.has("secret-with-contents") && s.has("Could not load models. Enter an ID manually.")
    );
    s.click("Refresh models");
    assert_eq!(s.app.messages.pop().as_ref(), Some(&expected));
    s.app.view.handle(Message::TranslationModels(
        crisp_ipc::TranslationModelsDto {
            ids: vec![],
            truncated: false,
        },
    ));
    s.frame();
    assert!(s.has("No models found. Enter an ID manually."));
    s.click("Choose model");
    s.frame();
    assert!(!s.has("Search models") && !s.has("Save") && s.app.messages.is_empty());
    s.click("Choose model");
    assert_eq!(s.app.messages.pop(), Some(expected));
    s.ctx.input.keys.push(cpui::Key::Escape);
    s.frame();
    s.app.view.handle(Message::TranslationModels(
        crisp_ipc::TranslationModelsDto {
            ids: vec!["stale".into()],
            truncated: false,
        },
    ));
    s.frame();
    assert!(!s.has("stale") && !s.has("Save"));
    type_field(&mut s, "Model", "2");
    s.click("Save");
    let Some(Message::TranslationConfig(options)) = s.app.messages.pop() else {
        panic!("model-only patch missing")
    };
    assert!(
        options
            .model
            .as_deref()
            .is_some_and(|m| m == "mine2" || m == "2mine")
    );
    assert!(options.api_key_env.is_none() && options.api_key_file.is_none());
}

#[test]
fn model_picker_filters_and_accepts_a_result_with_the_keyboard_without_saving() {
    for (keys, model) in [
        (vec![cpui::Key::Enter], "beta:one"),
        (
            vec![cpui::Key::Down, cpui::Key::Down, cpui::Key::Enter],
            "beta:two",
        ),
    ] {
        let mut s = translation(460., AUTOMATIC);
        service(&mut s, "/api/chat");
        type_field(&mut s, "Base URL", "http://127.0.0.1:11434");
        s.click("Choose model");
        let Some(Message::TranslationModelsRequest(list)) = s.app.messages.pop() else {
            panic!("expected model list")
        };
        assert!(!list.use_saved_key && list.key.is_none());
        s.app.view.handle(Message::TranslationModels(
            crisp_ipc::TranslationModelsDto {
                ids: vec![
                    "alpha".into(),
                    "beta:one".into(),
                    "beta:two".into(),
                    "gamma".into(),
                ],
                truncated: false,
            },
        ));
        s.frame();
        s.ctx.input.text.push_str("beta");
        s.frame();
        assert!(!s.has("alpha") && s.has("beta:two"));
        for key in keys {
            s.ctx.input.keys.push(key);
            s.frame();
        }
        s.advance(200);
        assert!(!s.has("Search models") && s.app.messages.is_empty());
        s.click("Save");
        let Some(Message::TranslationConfig(options)) = s.app.messages.pop() else {
            panic!("save missing")
        };
        assert_eq!(options.model.as_deref(), Some(model));
    }
}

#[test]
fn model_picker_surfaces_the_current_model_even_in_a_large_list() {
    let mut s = translation(
        460.,
        r#"{"config":{"provider":"ollama","model":"z-last:latest"}}"#,
    );
    s.click("Choose model");
    assert!(matches!(
        s.app.messages.pop(),
        Some(Message::TranslationModelsRequest(_))
    ));
    let mut ids: Vec<_> = (0..400).map(|i| format!("model-{i:03}")).collect();
    ids.push("z-last:latest".into());
    s.app.view.handle(Message::TranslationModels(
        crisp_ipc::TranslationModelsDto {
            ids,
            truncated: false,
        },
    ));
    s.frame();
    s.frame();
    assert!(s.point("z-last:latest").1 < s.point("model-000").1);
    type_field(&mut s, "Search models", "399");
    assert!(s.has("model-399") && !s.has("model-000"));
    s.ctx.input.keys.push(cpui::Key::Escape);
    s.frame();
    s.frame();
    assert!(!s.has("Search models") && !s.has("Save") && s.app.messages.is_empty());
}

#[test]
fn model_picker_never_contacts_an_unconfigured_service_or_reuses_an_old_key() {
    let mut s = translation(560., AUTOMATIC);
    service(&mut s, "/responses");
    s.click("Choose model");
    assert!(s.has("Enter a Base URL.") && s.app.messages.is_empty());
    s.click("Choose model");
    s.frame();
    type_field(&mut s, "Base URL", "https://gateway.test/prefix/v1");
    s.click("Choose model");
    assert!(s.has("Enter your API key first.") && s.app.messages.is_empty());
    s.click("Choose model");
    s.frame();
    type_field(&mut s, "API Key", "sk-demo-credential");
    service(&mut s, "/messages");
    s.click("Choose model");
    assert!(s.has("Enter your API key first.") && s.app.messages.is_empty());
    s.click("Choose model");
    s.frame();
    service(&mut s, "/translate");
    assert!(!s.has("Choose model"));
}

#[test]
fn translation_accepts_a_single_masked_key_preserves_the_draft_and_retries() {
    let mut s = translation(460., AUTOMATIC);
    service(&mut s, "/chat/completions");
    for legacy in [
        "Variable name",
        "Key file",
        "Key file path",
        "Key source",
        "Endpoint",
        "Pack directory",
    ] {
        assert!(!s.has(legacy), "{legacy}");
    }
    assert!(s.has("API Key") && s.app.messages.is_empty());
    type_field(&mut s, "Base URL", "https://gateway.test/prefix/v1/");
    type_field(&mut s, "Model", "org/translator");
    type_field(&mut s, "API Key", "sk-demo-credential");
    assert!(!s.has("sk-demo-credential"));
    s.click("Refresh translation status");
    assert_eq!(s.app.messages.pop(), Some(Message::TranslationStatus));
    s.app
        .view
        .handle(Message::TranslationInfo(AUTOMATIC.into()));
    s.frame();
    s.click("Save");
    let request = Message::TranslationKey(crisp_ipc::TranslationKeyDto {
        provider: "openai".into(),
        endpoint: "https://gateway.test/prefix/v1/chat/completions".into(),
        model: Some("org/translator".into()),
        key: "sk-demo-credential".into(),
    });
    assert_eq!(s.app.messages.pop(), Some(request.clone()));
    assert!(!format!("{request:?}").contains("sk-demo-credential"));
    s.app
        .view
        .handle(Message::TranslationError("Provider unavailable".into()));
    s.frame();
    assert_eq!(s.app.view.notice, "Provider unavailable");
    s.click("Save");
    assert_eq!(s.app.messages.pop(), Some(request));
    s.app.view.handle(Message::TranslationInfo(
        r#"{"provider":"openai","api_key_file":"managed"}"#.into(),
    ));
    s.frame();
    assert_eq!(s.app.messages.pop(), Some(Message::TranslationStatus));
    s.app.view.handle(Message::TranslationInfo(r#"{"config":{"provider":"openai","api_key_file":"managed"},"providers":{"openai":"Available"}}"#.into()));
    s.frame();
    assert!(!s.has("Save") && !s.has("sk-demo-credential") && !s.has("managed"));
    assert!(s.has("Clear API key"));
    s.click("Clear API key");
    assert!(s.app.messages.is_empty());
    s.click("Discard");
    assert!(s.has("Clear API key") && !s.has("Save"));
    s.click("Clear API key");
    s.click("Save");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::TranslationConfig(TranslationSettingsDto {
            api_key_env: Some(String::new()),
            ..Default::default()
        }))
    );
}

#[test]
fn translation_never_sends_invalid_keys_or_reuses_a_draft_for_another_service() {
    let mut s = translation(560., AUTOMATIC);
    service(&mut s, "/translate");
    assert!(!s.has("Model") && s.has("Base URL") && !s.has("Key source"));
    type_field(&mut s, "Base URL", "https://gateway.test/api");
    type_field(&mut s, "API Key", "two words");
    s.click("Save");
    assert!(s.app.messages.is_empty() && !s.app.view.notice.is_empty());
    service(&mut s, "/chat/completions");
    assert!(s.app.messages.is_empty());
    type_field(&mut s, "API Key", "fresh-test");
    s.click("Save");
    assert!(
        matches!(s.app.messages.pop(),Some(Message::TranslationKey(k)) if k.provider=="openai" && k.key=="fresh-test" && k.endpoint=="https://gateway.test/api/chat/completions")
    );
}

#[test]
fn translation_channels_append_a_path_once_and_drop_keys_after_base_url_changes() {
    for (choice, provider, base) in [
        ("/responses", "responses", "https://gateway.test/v1/"),
        ("/messages", "messages", "https://gateway.test/v1/messages"),
    ] {
        let mut s = translation(460., AUTOMATIC);
        service(&mut s, choice);
        assert!(s.has("Model") && s.has("API Key") && s.has("Base URL"));
        type_field(&mut s, "API Key", "stale-key");
        type_field(&mut s, "Base URL", base);
        type_field(&mut s, "Model", "org/translator");
        assert!(s.has(&format!("Send text to https://gateway.test/v1{choice}")));
        type_field(&mut s, "API Key", "fresh-key");
        s.click("Save");
        let Some(Message::TranslationKey(config)) = s.app.messages.pop() else {
            panic!("missing credential write")
        };
        assert_eq!(config.provider, provider);
        assert_eq!(config.endpoint, format!("https://gateway.test/v1{choice}"));
        assert_eq!(config.model.as_deref(), Some("org/translator"));
        assert_eq!(config.key, "fresh-key");
    }
}

#[test]
fn offline_pack_and_ollama_show_only_their_own_configuration() {
    let mut s = translation(460., AUTOMATIC);
    service(&mut s, "Custom offline pack");
    assert!(!s.has("Model") && !s.has("Base URL") && !s.has("Key source"));
    let pack = std::env::temp_dir();
    type_field(&mut s, "Pack directory", pack.to_str().unwrap());
    s.click("Save");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::TranslationConfig(TranslationSettingsDto {
            provider: Some("bergamot".into()),
            pack_dir: Some(pack.to_str().unwrap().into()),
            ..Default::default()
        }))
    );
    s.app
        .view
        .handle(Message::TranslationError("try again".into()));
    s.frame();
    s.click("Discard");
    service(&mut s, "/api/chat");
    assert!(s.has("Base URL") && s.has("Model"));
    assert!(!s.has("Pack directory") && !s.has("Key source"));
    type_field(&mut s, "Base URL", "http://remote.test/chat");
    s.click("Save");
    assert!(s.app.messages.is_empty() && s.app.view.notice.contains("HTTPS"));
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn settings_places_window_controls_in_the_title_row() {
    assert!(!SettingsView::options().decorations);
    let mut settings = settings(560.);
    settings.check_captions(780.);
    assert_eq!(settings.point("Search settings").1, 26.);
    settings.click("Shortcuts");
    assert!(settings.point("Search commands").0 < settings.point("Minimize").0);
    settings.app.view.begin_setup();
    settings.frame();
    settings.check_captions(780.);
}

#[test]
fn mask_swatches_preview_their_exact_color_and_hex_input_never_draws_on_the_capture() {
    use crisp_core::{Generation, PointI32};
    use crisp_ui::{
        editor::{EditorOverlay, Tool},
        overlay::Overlay,
    };
    for (theme, scale) in [
        (Preset::Light, 1),
        (Preset::Dark, 2),
        (Preset::RicePaper, 2),
        (Preset::DistantHills, 1),
    ] {
        let mut d = crisp_ipc::probe::descriptor(Generation(1));
        d.width = 800 * scale;
        d.height = 560 * scale;
        d.stride = d.width * 4;
        d.byte_len = u64::from(d.height * d.stride);
        let mut pixels = memmap2::MmapMut::map_anon(d.validate().unwrap()).unwrap();
        for px in pixels.as_chunks_mut::<4>().0 {
            *px = [0x75, 0x54, 0x37, 0xff];
        }
        let source = Overlay::from_mapping(d, pixels.make_read_only().unwrap()).unwrap();
        let mut view = EditorOverlay::from_overlay(source, vec![]).unwrap();
        view.apply_preferences(&crisp_ipc::UiPreferencesDto {
            theme,
            language: Language::En,
            ..Default::default()
        });
        view.select_monitor();
        view.set_tool(Tool::RedactBox);
        let mut s = Screen::new(800., 560., view);
        s.target = Offscreen::new(800., 560., scale as f32).unwrap();
        s.frame();
        let pixel = |s: &Screen<EditorOverlay>, x: u32, y: u32| {
            s.target.snapshot().pixels[((y * d.width + x) * scale) as usize]
        };
        // The 800-point default layout puts the six swatches directly above
        // the primary toolbar. Sample actual painted centers, including hover.
        for (x, expected) in [
            (396, 0xff000000),
            (428, 0xffffffff),
            (460, 0xfff24955),
            (556, 0xff3686ff),
        ] {
            s.ctx.input.pointer = Some((x as f32, 482.));
            s.frame();
            assert_eq!(pixel(&s, x, 482), expected, "{theme:?} {x}");
        }
        s.snapshot(&format!("mask-tools-{theme:?}"));
        s.ctx.input.pointer = Some((588., 482.));
        s.ctx.input.pressed = true;
        s.ctx.input.released = true;
        s.frame();
        s.frame();
        s.ctx.input.text = "1445a0".into();
        s.frame();
        s.snapshot(&format!("mask-color-{theme:?}"));
        s.click("Apply mask color");
        assert!(s.app.document().layers().is_empty());
        assert!(!s.app.has_outcome());
        s.app.pointer_down(PointI32 { x: 100, y: 100 });
        s.app.pointer_up(PointI32 { x: 260, y: 180 }).unwrap();
        s.frame();
        assert_eq!(s.app.document().layers()[0].style.color, [160, 69, 20, 255]);
        assert_eq!(pixel(&s, 588, 482), 0xff1445a0);
    }
}

#[test]
fn color_controls_show_their_own_pixels_in_every_theme() {
    for theme in [
        Preset::Light,
        Preset::Dark,
        Preset::RicePaper,
        Preset::DistantHills,
    ] {
        let mut view = panel(CollageView::default(), |view, ui| view.show(ui, 0));
        view.theme = theme;
        let mut s = Screen::new(980., 650., view);
        for (label, rgb) in [
            ("Sunset", 0xfff89473),
            ("Ocean", 0xff5285df),
            ("Slate", 0xff768297),
            ("Emerald", 0xff35a884),
            ("Clean light", 0xffffffff),
            ("Clean dark", 0xff26272d),
        ] {
            let (x, y) = s.point(label);
            let pixel =
                |s: &Screen<_>| s.target.snapshot().pixels[y as usize * 980 + x as usize - 8];
            assert_eq!(pixel(&s), rgb, "{theme:?} {label}");
            s.ctx.input.pointer = Some((x, y));
            s.frame();
            assert_eq!(pixel(&s), rgb, "{theme:?} tinted a hovered {label}");
        }
        s.click("Ocean");
        assert_eq!(
            s.app.view.backdrop,
            Some(crisp_document::BeautifyPreset::Ocean)
        );
    }
}

#[test]
fn collage_sliders_accept_single_pixel_changes_and_switch_layout() {
    let mut s = Screen::new(
        980.,
        650.,
        panel(CollageView::default(), |view, ui| view.show(ui, 0)),
    );
    s.snapshot("collage");
    #[cfg(any(windows, target_os = "linux"))]
    {
        assert!(!CollageView::options().decorations);
        s.check_captions(980.);
    }
    for label in ["Gap", "Padding", "Corner radius"] {
        let point = s.point(label);
        s.ctx.input.pointer = Some(point);
        s.ctx.input.pressed = true;
        s.ctx.input.down = true;
        s.frame();
        s.ctx.input.down = false;
        s.ctx.input.released = true;
        s.frame();
        s.ctx.input.push_key(cpui::Key::Right);
        s.frame();
    }
    let view = &s.app.view;
    assert_eq!([view.gap, view.padding, view.radius], [49; 3]);
    s.click("Bento");
    assert_eq!(
        s.app.view.layout,
        crisp_document::CollageLayout::BentoHeroLeft
    );
    s.click("Split first");
    assert_eq!(s.app.view.split, Some((2, false)));
    s.click("Vertical cuts");
    assert_eq!(s.app.view.split, Some((2, true)));
    s.click("Horizontal");
    assert!(s.app.view.split.is_none());
}

#[test]
fn shelf_capsule_uses_confirmed_items_and_only_collages_images() {
    let mut shelf = Shelf::default();
    shelf.set_state(vec![hit(1, "#f0a", false), hit(2, "Photo", true)]);
    let mut s = Screen::new(780., 112., panel(shelf, Shelf::show));
    s.snapshot("shelf");
    s.click("Copy");
    s.click("Pin");
    s.click("Collage");
    s.click("Clear");
    assert_eq!(s.app.messages.len(), 3);
    s.snapshot("shelf-confirm");
    s.click("Cancel");
    assert_eq!(s.app.messages.len(), 3);
    s.click("Clear");
    s.click("Confirm clear");
    assert_eq!(s.app.view.items().len(), 2);
    assert_eq!(
        s.app.messages,
        [
            Message::HistoryAction(Action::Copy {
                event_id: EventId(2)
            }),
            Message::HistoryAction(Action::TogglePin {
                event_id: EventId(2)
            }),
            Message::CollageOpen(vec![EventId(2)]),
            Message::ShelfClear,
        ]
    );
}

#[test]
fn clearing_the_shelf_cannot_include_new_items_staged_after_the_prompt() {
    let mut shelf = Shelf::default();
    shelf.set_state(vec![hit(1, "First", false)]);
    let mut s = Screen::new(480., 112., panel(shelf, Shelf::show));
    s.click("Clear");
    s.ctx.input.push_key(cpui::Key::Enter);
    s.frame();
    assert!(s.app.messages.is_empty());
    s.click("Clear");
    s.ctx.input.push_key(cpui::Key::Escape);
    s.frame();
    s.click("Clear");
    let old_confirm = s.point("Confirm clear");
    s.app
        .view
        .set_state(vec![hit(1, "First", false), hit(2, "Added", false)]);
    s.ctx.input.pointer = Some(old_confirm);
    s.ctx.input.pressed = true;
    s.ctx.input.released = true;
    s.frame();
    assert!(s.app.messages.is_empty());
    assert_eq!(s.app.view.items().len(), 2);
    s.click("Clear");
    s.click("Confirm clear");
    assert_eq!(s.app.messages, [Message::ShelfClear]);
}

#[test]
fn shelf_reorders_with_the_grip_and_reconciles_selection_with_agent_refreshes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("photo.png");
    thumbnail_file(&file, [19, 39, 232], 64);
    let mut image = hit(1, "Photo", true);
    image.thumbnail_path = Some(file.to_str().unwrap().into());
    let items = vec![image, hit(2, "B", true), hit(3, "C", true)];
    let mut shelf = Shelf::default();
    shelf.set_state(items.clone());
    let mut s = Screen::new(780., 112., panel(shelf, Shelf::show));
    s.click("Image thumbnail");
    let start = s.point("Reorder 1");
    let end = s.point("Reorder 3");
    s.ctx.input.pointer = Some(start);
    s.ctx.input.pressed = true;
    s.ctx.input.down = true;
    s.frame();
    s.ctx.input.pointer = Some(end);
    assert!(s.ctx.frame(&mut s.target, &mut s.app).drag_out.is_none());
    s.ctx.input.down = false;
    s.ctx.input.released = true;
    s.frame();
    assert!(s.app.messages.is_empty());
    s.app.view.set_state(items.clone());
    s.frame();
    assert_eq!(s.app.view.items()[2].event_id, EventId(1));
    s.snapshot("shelf-selection");
    s.click("Collage");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::CollageOpen(vec![EventId(1)]))
    );
    s.click("Image thumbnail");
    s.click("Collage");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::CollageOpen(vec![
            EventId(2),
            EventId(3),
            EventId(1)
        ]))
    );
    s.click("Image thumbnail");
    s.app.view.set_state(items[1..].to_vec());
    s.frame();
    s.click("Collage");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::CollageOpen(vec![EventId(2), EventId(3)]))
    );
}

#[test]
fn recording_and_scroll_capsules_send_one_stop_and_ink_remains_local() {
    let hud = Hud::new(&Message::RecordStatus {
        active: true,
        frames: 120,
        duration_ms: 2000,
        output_path: None,
    })
    .unwrap();
    let mut s = Screen::new(704., 54., panel(hud, Hud::show));
    s.snapshot("record");
    s.click("Arrow");
    assert_eq!(s.app.view.ink, Some(InkTool::Arrow));
    s.click("Turn off live ink");
    assert!(s.app.view.ink.is_none());
    s.click("Turn on live ink");
    assert_eq!(s.app.view.ink, Some(InkTool::Arrow));
    s.click("Trim");
    s.click("Start");
    s.ctx.input.text.push_str("100");
    s.frame();
    s.click("Stop");
    s.click("Stopping…");
    assert_eq!(
        s.app.messages,
        [Message::RecordStop {
            trim_start_ms: Some(100),
            trim_end_ms: None
        }]
    );
    let hud = Hud::new(&Message::ScrollCaptureStatus {
        active: true,
        frames: 6,
        height: 900,
        output_path: None,
    })
    .unwrap();
    let mut s = Screen::new(380., 54., panel(hud, Hud::show));
    s.frame();
    assert!(!s.has("6 frames"));
    assert!(s.point("Scroll manually · 900 px").0 < s.point("Stop").0);
    assert!(s.app.messages.is_empty());
    s.click("Stop");
    assert_eq!(s.app.messages, [Message::ScrollCaptureStop]);
}

#[test]
fn hidden_trim_is_ignored_and_unfocused_fields_do_not_reactivate() {
    for start in ["invalid", "100"] {
        let hud = Hud::new(&Message::RecordStatus {
            active: true,
            frames: 120,
            duration_ms: 2000,
            output_path: None,
        })
        .unwrap();
        let mut s = Screen::new(704., 54., panel(hud, Hud::show));
        s.click("Trim");
        s.click("Start");
        s.ctx.input.text.push_str(start);
        s.frame();
        s.ctx.set_window_focused(false);
        assert!(!s.ctx.frame(&mut s.target, &mut s.app).focus_window);
        s.click("Trim");
        s.click("Stop");
        assert_eq!(
            s.app.messages,
            [Message::RecordStop {
                trim_start_ms: None,
                trim_end_ms: None
            }]
        );
    }
}

#[test]
fn canvas_capsule_preserves_each_strokes_color() {
    let mut s = Screen::new(800., 480., DrawCanvas::default());
    s.click("2 Whiteboard");
    s.click("Arrow");
    assert_eq!(s.app.tool, InkTool::Arrow);
    for (y, color) in [(40., "Blue"), (90., "Green")] {
        s.click(color);
        s.app.begin((30., y));
        s.app.extend((200., y));
        s.app.end();
        s.frame();
    }
    let pixels = &s.target.snapshot().pixels;
    assert_eq!(pixels[40 * 800 + 80], 0xff2388ed);
    assert_eq!(pixels[90 * 800 + 80], 0xff21b589);
    s.click("Undo");
    assert_eq!(s.app.stroke_count(), 1);
    s.snapshot("board");
    s.click("Clear");
    assert_eq!(s.app.stroke_count(), 1);
    s.click("Confirm clear");
    assert_eq!(s.app.stroke_count(), 0);
}

#[cfg(unix)]
mod workbench {
    use super::*;
    use cpui::{Key, Shortcut};
    use crisp_core::{ClipboardProjectionMode, SessionId};
    use crisp_ipc::{
        Channel, ClipboardStatusDto, Frame, HistoryCursorDto, HistoryOrgRequest as Request,
        HistoryOrgResponse as Reply, HistoryScopeDto as Scope, HistorySearchResultsDto,
    };
    use crisp_ui::history_view::HistoryView;

    fn page(hits: Vec<HistoryHitDto>, next_cursor: Option<HistoryCursorDto>) -> Message {
        Message::HistorySearchResults(HistorySearchResultsDto {
            hits,
            next_cursor,
            total_events: 270,
            paused: false,
        })
    }

    fn history_with_sidebar() -> (Channel, Panel<HistoryView>) {
        let (agent, mut app) = picker();
        app.view.set_sidebar_visible(true);
        (agent, app)
    }

    fn picker() -> (Channel, Panel<HistoryView>) {
        let (agent, client) = Channel::pair().unwrap();
        crisp_ipc::set_timeout(&agent, Some(Duration::from_secs(2))).unwrap();
        let mut view = HistoryView::new(&client, SessionId(9)).unwrap();
        let status = Frame::read(&agent).unwrap();
        view.handle(
            status.reply(Message::ClipboardStatusResponse(ClipboardStatusDto {
                smart_paste_owned: true,
                projection: ClipboardProjectionMode::ImageOnly,
                last_app: None,
                total_events: 270,
                paused: false,
            })),
        )
        .unwrap();
        let search = Frame::read(&agent).unwrap();
        view.handle(search.reply(page(
            vec![
                hit(1, "#f0a", false),
                hit(2, "微信截图", true),
                hit(3, "notes\nImportant", false),
                hit(4, "rgb(30, 192, 42)", false),
            ],
            None,
        )))
        .unwrap();
        view.organize(Request::ListTags).unwrap();
        let tags = Frame::read(&agent).unwrap();
        view.handle(tags.reply(Message::HistoryOrgResponse(Reply::Tags(vec![
            ("Design".into(), 18),
            ("OCR".into(), 6),
            ("工作".into(), 12),
            ("稍后处理".into(), 3),
        ]))))
        .unwrap();
        view.organize(Request::QueueStatus).unwrap();
        let request = Frame::read(&agent).unwrap();
        view.handle(request.reply(Message::HistoryOrgResponse(Reply::Queue(vec![EventId(2)]))))
            .unwrap();
        let mut app = panel(view, |view, ui| {
            view.show(ui).unwrap();
            None
        });
        app.paint = Some(HistoryView::draw_preview);
        (agent, app)
    }

    impl Screen<Panel<HistoryView>> {
        fn preview_row(&mut self, row: &str) {
            self.click(row);
            assert!(!self.has("Hide preview") && !self.has("收起预览"));
            self.ctx.input.push_shortcut(Shortcut::new(Key::Space));
            self.frame();
            self.frame();
            assert!(
                self.has("Hide preview")
                    || self.has("收起预览")
                    || self.has("Back to list")
                    || self.has("返回列表"),
                "preview {row}"
            );
        }

        fn context(&mut self, name: &str) {
            self.ctx.input.pointer = Some(self.point(name));
            self.ctx.input.secondary = true;
            self.frame();
            self.frame();
        }
    }

    #[test]
    fn the_default_picker_shows_icon_filters_and_restores_the_same_row_after_a_preview() {
        let options = HistoryView::options();
        assert_eq!(options.size, (448., 480.));
        let lines = [
            "周五下午两点，三楼会议室讨论新版设计。\n请带上评审记录。",
            "https://example.org/design/review",
            "#3067CA",
            "cargo test --workspace --locked",
            "设计笔记 · 交互细节",
            "会议纪要.png",
            "Capture once. Paste anywhere.",
            "更新快捷键后重新打开剪贴板",
            "~/Desktop/Crisp",
            "结算清单 · 十二月",
            "rgb(46, 165, 139)",
            "明天上午十点前发送修改稿",
            "let theme = Theme::daylight();",
            "完成同步",
        ];
        for preset in [
            Preset::Light,
            Preset::Dark,
            Preset::RicePaper,
            Preset::DistantHills,
        ] {
            let (agent, mut app) = picker();
            app.theme = preset;
            app.language = Language::ZhCn;
            app.view.refresh().unwrap();
            let request = Frame::read(&agent).unwrap();
            let items = lines
                .iter()
                .enumerate()
                .map(|(i, line)| {
                    let mut item = hit(10 + i as u64, line, i == 5);
                    item.favorite = i == 4;
                    item
                })
                .collect();
            app.view.handle(request.reply(page(items, None))).unwrap();
            let mut s = Screen::new(options.size.0, options.size.1, app);
            #[cfg(target_os = "macos")]
            s.ctx
                .set_title_bar_insets(cpui::TitleBarInsets::new(80., 0., 28.));
            s.frame();
            s.advance(240);
            for name in [
                "剪贴板菜单",
                "更早",
                "今天",
                "内容",
                "详情",
                "收起侧栏",
                "分组",
                "收起预览",
                "更多操作",
                "设置",
                "复制并关闭 ↵",
            ] {
                assert!(!s.has(name), "unexpected default action {name}");
            }
            let title = lines[0].lines().next().unwrap();
            let second = s.point(lines[1]);
            assert_eq!(second.1 - s.point(title).1, 34.);
            assert!(s.has(lines[10]));
            let toggle = s.point("展开侧栏");
            assert!(!s.has("剪贴板"));
            let search = s.point("搜索剪贴板、OCR 文字或代码…");
            assert!(toggle.0 < search.0);
            assert_eq!(toggle.1, 26.);
            assert!((toggle.1 - search.1).abs() <= 1.);
            for name in ["全部", "图片", "文本", "收藏", "快捷片段", "粘贴队列"] {
                let (x, y) = s.point(name);
                assert!(x < 44. && y > 52., "{name} must be an icon in the rail");
            }
            s.snapshot(&format!("picker-{preset:?}"));
            s.preview_row(title);
            assert!(s.has(lines[0]) && !s.has(lines[1]));
            s.snapshot(&format!("picker-preview-{preset:?}"));
            s.ctx.input.push_key(Key::Escape);
            s.frame();
            s.frame();
            assert_eq!(s.point(lines[1]), second);
            assert_eq!(s.app.view.selected().unwrap().event_id, EventId(10));
            s.click("展开侧栏");
            s.advance(180);
            assert!(s.has("全部") && s.has("工作") && s.has(title));
            assert_eq!(toggle, s.point("收起侧栏"));
            let expanded = s.point("搜索剪贴板、OCR 文字或代码…");
            assert!(expanded.0 > search.0 && expanded.1 == search.1);
            s.snapshot(&format!("picker-rail-{preset:?}"));
            s.click("工作");
            assert!(
                matches!(Frame::read(&agent).unwrap().message, Message::HistorySearch(q) if q.tag.as_deref()==Some("工作"))
            );
            assert!(s.has("工作 ×") && s.has("展开侧栏") && !s.has("工作"));
        }
    }

    #[test]
    fn compact_preview_preserves_the_scroll_anchor_and_never_uses_space_during_ime() {
        let (agent, mut app) = picker();
        app.view.refresh().unwrap();
        let first = Frame::read(&agent).unwrap();
        let rows = (1..=64)
            .map(|id| hit(id, &format!("row {id}"), false))
            .collect();
        app.view.handle(first.reply(page(rows, None))).unwrap();
        let mut s = Screen::new(448., 480., app);
        s.ctx.input.pointer = Some((129., 191.));
        s.ctx.input.scroll = 34. * 19.;
        s.frame();
        s.frame();
        let before = s.point("row 22");
        s.click("row 22");
        s.ctx.input.preedit = "拼".into();
        s.ctx.input.push_shortcut(Shortcut::new(Key::Space));
        s.frame();
        assert!(!s.has("Back to list"));
        s.ctx.input.preedit.clear();
        s.ctx.input.push_shortcut(Shortcut::new(Key::Space));
        s.frame();
        s.frame();
        assert!(s.has("Back to list") && !s.has("row 21"));
        s.click("Back to list");
        s.advance(200);
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(22));
        assert_eq!(s.point("row 22"), before);
        s.ctx.input.push_shortcut(Shortcut::command('1'));
        s.frame();
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Paste {
                event_id: EventId(20),
                plain_text: false
            })
        );
    }

    #[test]
    fn live_updates_keep_the_viewport_and_numbered_keys_when_the_selection_is_offscreen() {
        let (agent, mut app) = picker();
        let rows = |start| {
            page(
                (start..start + 64)
                    .map(|id| hit(id, &format!("row {id}"), false))
                    .collect(),
                None,
            )
        };
        app.view.refresh().unwrap();
        let first = Frame::read(&agent).unwrap();
        app.view.handle(first.reply(rows(2))).unwrap();
        let mut s = Screen::new(448., 480., app);
        s.ctx.input.pointer = Some((129., 191.));
        s.ctx.input.scroll = 34. * 19. + 7.;
        s.advance(180);
        let before = s.point("row 22");
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(2));
        s.app
            .view
            .handle(first.reply(Message::HistoryChanged))
            .unwrap();
        let status = Frame::read(&agent).unwrap();
        assert_eq!(status.message, Message::ClipboardStatusRequest);
        let request = Frame::read(&agent).unwrap();
        s.app.view.handle(request.reply(rows(1))).unwrap();
        s.advance(180);
        assert_eq!(s.point("row 22"), before);
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(2));
        s.click("row 22");
        s.ctx.input.push_shortcut(Shortcut::new(Key::Space));
        s.frame();
        s.frame();
        s.click("Back to list");
        s.advance(180);
        assert_eq!(s.point("row 22"), before);
        s.ctx.input.push_shortcut(Shortcut::command('1'));
        s.frame();
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Paste {
                event_id: EventId(21),
                plain_text: false
            })
        );
    }

    #[test]
    fn live_updates_keep_the_viewport_on_later_pages() {
        let (agent, mut app) = picker();
        let rows = |start: u64, last: bool| {
            let cursor = (!last).then_some(HistoryCursorDto {
                quality: 0,
                uses: 0,
                recency: 1,
                id: EventId(start + 63),
            });
            page(
                (start..start + 64)
                    .map(|id| hit(id, &format!("row {id}"), false))
                    .collect(),
                cursor,
            )
        };
        let answer = |app: &mut Panel<HistoryView>, start, last| {
            let request = Frame::read(&agent).unwrap();
            assert!(matches!(request.message, Message::HistorySearch(_)));
            app.view.handle(request.reply(rows(start, last))).unwrap();
        };
        app.view.refresh().unwrap();
        answer(&mut app, 2, false);
        app.view.load_more().unwrap();
        answer(&mut app, 66, true);
        let mut s = Screen::new(448., 480., app);
        s.ctx.input.pointer = Some((129., 191.));
        s.ctx.input.scroll = 34. * 82. + 11.;
        s.advance(180);
        let before = s.point("row 87");
        for start in [1, 2] {
            s.app.view.refresh().unwrap();
            answer(&mut s.app, start, false);
            s.frame();
            answer(&mut s.app, start + 64, true);
            s.advance(180);
            assert_eq!(s.point("row 87"), before);
            s.click("row 87");
        }
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(87));
    }

    #[test]
    fn clipboard_changes_replace_the_list_while_search_is_being_edited() {
        let (agent, app) = picker();
        let mut s = Screen::new(448., 480., app);
        s.ctx.input.text = "notes".into();
        s.frame();
        let search = Frame::read(&agent).unwrap();
        assert!(matches!(&search.message,Message::HistorySearch(q) if q.query=="notes"));
        let previous = hit(3, "notes from last week", false);
        s.app
            .view
            .handle(search.reply(page(vec![previous.clone()], None)))
            .unwrap();
        s.frame();
        s.app
            .view
            .handle(search.reply(Message::HistoryChanged))
            .unwrap();
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::ClipboardStatusRequest
        );
        s.frame();
        assert!(
            s.has("notes from last week"),
            "an in-flight reload blanked the list"
        );
        let next = Frame::read(&agent).unwrap();
        assert!(matches!(&next.message,Message::HistorySearch(q) if q.query=="notes"));
        s.app
            .view
            .handle(next.reply(page(
                vec![hit(6, "notes from today", false), previous],
                None,
            )))
            .unwrap();
        s.frame();
        assert!(s.has("notes from today") && s.has("notes from last week"));
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(3));
        s.ctx.input.text = " from".into();
        s.frame();
        assert!(
            matches!(Frame::read(&agent).unwrap().message,Message::HistorySearch(q) if q.query=="notes from")
        );
    }

    #[test]
    fn background_updates_follow_live_selection_until_the_new_page_arrives() {
        let (agent, app) = picker();
        let mut s = Screen::new(448., 480., app);
        let update = Frame {
            request_id: 0,
            session_id: SessionId(9),
            message: Message::HistoryChanged,
        };
        s.app.view.handle(update.clone()).unwrap();
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::ClipboardStatusRequest
        );
        let next = Frame::read(&agent).unwrap();
        s.frame();
        s.preview_row("notes");
        s.click("Info");
        for detail in [
            Request::GetFormats(EventId(3)),
            Request::GetTimeline(EventId(3)),
        ] {
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistoryOrgRequest(detail)
            );
        }
        s.app
            .view
            .handle(next.reply(page(
                vec![hit(1, "#f0a", false), hit(3, "notes\nImportant", false)],
                None,
            )))
            .unwrap();
        s.frame();
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(3));
        assert!(s.has("Provenance timeline") && s.has("Back to list"));
        s.app.view.handle(update).unwrap();
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::ClipboardStatusRequest
        );
        let removal = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(removal.reply(page(vec![hit(1, "#f0a", false)], None)))
            .unwrap();
        s.frame();
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(1));
        assert!(!s.has("Provenance timeline") && s.has("HEX"));
    }

    #[test]
    fn double_clicking_a_snippet_only_copies_its_original() {
        let (agent, app) = picker();
        let mut s = Screen::new(448., 480., app);
        s.click("Snippets");
        let list = Frame::read(&agent).unwrap();
        assert_eq!(
            list.message,
            Message::HistoryOrgRequest(Request::ListSnippets)
        );
        let event_id = EventId(72);
        s.app
            .view
            .handle(list.reply(Message::HistoryOrgResponse(Reply::Snippets(vec![
                crisp_ipc::SnippetDto {
                    event_id,
                    shortcut: "signed".into(),
                    preview: "abbreviated text".into(),
                },
            ]))))
            .unwrap();
        s.advance(250);
        s.click("signed");
        assert!(!s.has("Back to list") && !s.has("Remove snippet"));
        s.advance(80);
        s.click("signed");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Copy { event_id })
        );
        assert!(!s.app.view.closed());
    }

    #[test]
    fn small_picker_preserves_native_captions_and_a_single_stable_toggle() {
        let options = HistoryView::options();
        for (w, h) in [
            options.min_size.unwrap(),
            options.size,
            (605., 410.),
            (606., 410.),
        ] {
            let (_agent, app) = picker();
            let mut s = Screen::new(w, h, app);
            #[cfg(target_os = "macos")]
            s.ctx
                .set_title_bar_insets(cpui::TitleBarInsets::new(84., 0., 28.));
            s.frame();
            #[cfg(any(windows, target_os = "linux"))]
            s.check_captions(w);
            let (x, y) = s.point("Search clipboard, OCR text, or code…");
            let toggle = s.point("Expand sidebar");
            assert!(x < w - 80. && x > toggle.0 && y < 32.);
            assert!(!s.has("Clipboard"));
            #[cfg(any(windows, target_os = "linux"))]
            assert_eq!(toggle, (28., 26.));
            assert!(!s.has("Clipboard menu") && !s.has("Groups"));
            s.snapshot(&format!("picker-en-{w}"));
            s.click("Expand sidebar");
            s.advance(180);
            assert!(s.has("Groups") && !s.has("Expand sidebar"));
            assert_eq!(toggle, s.point("Collapse sidebar"));
            let field = s.point("Search clipboard, OCR text, or code…");
            assert!(field.0 > x && field.1 == y);
            #[cfg(any(windows, target_os = "linux"))]
            s.check_captions(w);
            s.snapshot(&format!("picker-en-expanded-{w}"));
            s.click("Collapse sidebar");
            s.advance(180);
            assert!(!s.has("Groups") && !s.app.view.closed());
            s.preview_row("notes");
            assert!(s.has("notes\nImportant"));
            s.snapshot(&format!("picker-preview-en-{w}"));
            s.click(if w < 606. {
                "Back to list"
            } else {
                "Hide preview"
            });
            assert!(s.has("notes") && !s.has("Content"));
        }
    }

    #[test]
    fn compact_filters_apply_directly_and_preserve_the_search_position() {
        for (name, scope) in [
            ("Images", Some(Scope::Images)),
            ("Text", Some(Scope::Text)),
            ("Favorites", None),
            ("Paste queue", Some(Scope::Queue)),
        ] {
            let (agent, app) = picker();
            let mut s = Screen::new(448., 480., app);
            let field = s.point("Search clipboard, OCR text, or code…");
            let button = s.point("Expand sidebar");
            s.click(name);
            let request = Frame::read(&agent).unwrap();
            match &request.message {
                Message::HistoryBrowse {
                    scope: collection, ..
                } => assert_eq!(scope.as_ref(), Some(collection)),
                Message::HistorySearch(q) => assert!(scope.is_none() && q.favorites_only),
                _ => panic!("wrong query for {name}"),
            }
            s.app
                .view
                .handle(request.reply(page(vec![], None)))
                .unwrap();
            s.frame();
            assert_eq!(field, s.point("Search clipboard, OCR text, or code…"));
            assert_eq!(button, s.point("Expand sidebar"));
            assert!(!s.has("Groups") && !s.has("Collapse sidebar"));
            s.click("All");
            assert!(
                matches!(Frame::read(&agent).unwrap().message,Message::HistorySearch(q) if !q.favorites_only && q.tag.is_none())
            );
        }
    }

    #[test]
    fn single_click_leaves_the_list_still_and_double_click_copies_the_complete_original() {
        let (agent, app) = picker();
        let mut s = Screen::new(448., 480., app);
        let row = s.point("notes");
        let first = s.point("微信截图");
        s.click("notes");
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(3));
        assert_eq!((s.point("notes"), s.point("微信截图")), (row, first));
        assert!(!s.has("Content") && !s.has("More actions") && !s.has("notes\nImportant"));
        s.click("notes");
        let request = Frame::read(&agent).unwrap();
        assert_eq!(
            request.message,
            Message::HistoryAction(Action::Copy {
                event_id: EventId(3)
            })
        );
        s.app
            .view
            .handle(request.reply(Message::HistoryActionResult(
                crisp_ipc::HistoryActionResultDto {
                    ok: true,
                    paused: false,
                    message: String::new(),
                },
            )))
            .unwrap();
        s.frame();
        assert!(s.has("Copied") && !s.app.view.closed() && !s.has("Content"));
        s.snapshot("history-quick-copy");
        // A third click is not the start of another copy.
        s.click("notes");
        s.ctx.input.push_key(Key::Enter);
        s.frame();
        assert!(matches!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Paste {
                event_id: EventId(3),
                plain_text: false
            })
        ));
    }

    #[test]
    fn double_click_never_copies_an_item_that_replaced_the_first_click() {
        let (agent, mut s) = with_hits(vec![hit(81, "original", false)]);
        s.click("original");
        let at = s.point("original");
        s.app.view.refresh().unwrap();
        let request = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(request.reply(page(vec![hit(92, "replaced", false)], None)))
            .unwrap();
        s.frame();
        s.frame();
        assert_eq!(at, s.point("replaced"));
        s.click("replaced");
        assert!(!s.has("Content"));
        s.app.view.refresh().unwrap();
        assert!(matches!(
            Frame::read(&agent).unwrap().message,
            Message::HistorySearch(_)
        ));
    }

    #[test]
    fn context_commands_follow_the_pointer_and_space_is_reserved_for_editing() {
        let (agent, app) = history_with_sidebar();
        let mut s = Screen::new(920., 600., app);
        s.ctx.input.push_shortcut(Shortcut::new(Key::Space));
        s.frame();
        let request = Frame::read(&agent).unwrap();
        assert!(matches!(&request.message,Message::HistorySearch(q) if q.query==" "));
        s.app
            .view
            .handle(request.reply(page(vec![hit(4, "one", false), hit(5, "two", false)], None)))
            .unwrap();
        s.frame();
        s.frame();
        assert!(!s.has("Hide preview"));
        s.context("two");
        s.advance(220);
        s.snapshot("history-context");
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(5));
        assert!(s.has("Preview") && s.has("Copy") && s.has("Transform"));
        s.click("Preview");
        s.frame();
        assert!(s.has("Hide preview") && s.has("Content"));
        s.ctx.input.push_shortcut(Shortcut::new(Key::Space));
        s.frame();
        s.frame();
        assert!(!s.has("Hide preview"));
        s.snapshot("history-before-context");
        s.advance(240);
        s.context("one");
        s.advance(220);
        s.snapshot("history-context-one");
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(4));
        s.click("Copy");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Copy {
                event_id: EventId(4)
            })
        );
        assert!(!s.app.view.closed() && !s.has("Content"));
    }

    #[test]
    fn launcher_keeps_shortcuts_when_escaping_a_pending_gallery_request() {
        let (agent, mut app) = history_with_sidebar();
        app.language = Language::ZhCn;
        let mut s = Screen::new(920., 600., app);
        if std::env::var_os("CRISP_UI_FRAMES").is_some() {
            s.target = Offscreen::new(920., 600., 2.).unwrap();
            s.frame();
        }
        s.ctx.input.push_shortcut(Shortcut::command('l'));
        s.frame();
        s.frame();
        let bindings = Frame::read(&agent).unwrap();
        assert_eq!(bindings.message, Message::HotkeysRequest);
        s.app
            .view
            .handle(bindings.reply(default_hotkeys()))
            .unwrap();
        s.frame();
        let history_key = if cfg!(target_os = "macos") {
            "⌥⌘V"
        } else {
            "Ctrl+Alt+V"
        };
        assert!(s.has(history_key));
        assert!(s.point("全屏截图").0 < s.point("最近截图").0);
        s.snapshot("launcher-zh");
        s.click("最近截图");
        let request = Frame::read(&agent).unwrap();
        assert_eq!(request.message, Message::RecentCaptures);
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        s.app
            .view
            .handle(request.reply(page(vec![], None)))
            .unwrap();
        s.frame();
        assert!(s.has(history_key) && !s.has("暂无截图"));
        // A click on the keycap itself must activate the whole tile.
        s.click(history_key);
        assert!(
            s.has("搜索剪贴板、OCR 文字或代码…") && s.has("notes") && !s.has("启动器 · 最近截图")
        );
    }

    #[test]
    fn launcher_reopens_the_selected_capture_and_returns_to_the_same_preview() {
        let (agent, app) = history_with_sidebar();
        let dir = tempfile::tempdir().unwrap();
        let thumb = dir.path().join("capture.png");
        thumbnail_file(&thumb, [24, 97, 209], 64);
        let mut s = Screen::new(920., 600., app);
        #[cfg(target_os = "linux")]
        {
            assert!(!HistoryView::options().decorations);
            s.check_captions(920.);
        }
        s.preview_row("notes");
        assert!(s.has("Hide preview"));
        s.ctx.input.push_shortcut(Shortcut::command('l'));
        s.frame();
        s.frame();
        #[cfg(target_os = "linux")]
        s.check_captions(920.);
        let bindings = Frame::read(&agent).unwrap();
        assert_eq!(bindings.message, Message::HotkeysRequest);
        s.app
            .view
            .handle(
                bindings.reply(Message::HotkeysState(crisp_ipc::HotkeysStateDto {
                    bindings: vec![crisp_ipc::HotkeyBindingDto {
                        action: crisp_ipc::HotkeyActionDto::CaptureRegion,
                        shortcut: Some("F8".into()),
                    }],
                    errors: vec![],
                })),
            )
            .unwrap();
        s.frame();
        assert!(s.has("F8"));
        let (left, top) = s.point("Capture Region");
        let (right, row) = s.point("Clipboard History");
        let (_, bottom) = s.point("Scroll Capture");
        assert!(left < 460. && right > 460. && (top - row).abs() < 1. && bottom > top);
        assert!(!s.has("Refresh recent captures"));
        s.snapshot("launcher");
        s.click("Recent captures");
        let first = Frame::read(&agent).unwrap();
        assert_eq!(first.message, Message::RecentCaptures);
        let capture = |id, app: &str| {
            let mut image = hit(id, "", true);
            image.origin = HistoryOriginDto::Capture;
            image.thumbnail_path = Some(thumb.to_string_lossy().into_owned());
            image.source_app = Some(app.into());
            image
        };
        s.app
            .view
            .handle(first.reply(page(
                vec![capture(40, "Design app"), capture(38, "Editor")],
                None,
            )))
            .unwrap();
        s.frame();
        s.frame();
        assert!(!s.has("notes") && s.has("Editor"));
        s.snapshot("recent-captures");
        assert!(!s.has("Refresh recent captures"));
        s.app
            .view
            .handle(first.reply(Message::HistoryChanged))
            .unwrap();
        let refresh = Frame::read(&agent).unwrap();
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::ClipboardStatusRequest
        );
        let entries = Frame::read(&agent).unwrap();
        assert!(matches!(entries.message, Message::HistorySearch(_)));
        s.app
            .view
            .handle(entries.reply(page(vec![hit(3, "notes\nImportant", false)], None)))
            .unwrap();
        assert_eq!(refresh.message, Message::RecentCaptures);
        s.app
            .view
            .handle(refresh.reply(page(
                vec![capture(45, "Newer"), capture(38, "Editor")],
                None,
            )))
            .unwrap();
        s.app
            .view
            .handle(first.reply(page(vec![capture(99, "Stale")], None)))
            .unwrap();
        s.frame();
        assert!(s.has("Newer") && !s.has("Stale"));
        // Press and release on different frames, in the thumbnail's own hover region.
        s.ctx.input.pointer = Some(s.point("Edit capture"));
        s.ctx.input.down = true;
        s.ctx.input.pressed = true;
        s.frame();
        s.ctx.input.down = false;
        s.ctx.input.released = true;
        s.frame();
        let thumb_click = Frame::read(&agent).unwrap();
        assert_eq!(thumb_click.message, Message::ReopenCapture(EventId(38)));
        s.app
            .view
            .handle(thumb_click.reply(Message::Error(crisp_ipc::ErrorCode::Busy)))
            .unwrap();
        s.frame();
        s.click("Editor");
        let edit = Frame::read(&agent).unwrap();
        assert_eq!(edit.message, Message::ReopenCapture(EventId(38)));
        s.app
            .view
            .handle(edit.reply(Message::Error(crisp_ipc::ErrorCode::Busy)))
            .unwrap();
        s.frame();
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        s.frame();
        assert!(s.has("Capture Region") && !s.has("Editor"));
        s.click("Clipboard History");
        assert!(s.has("Hide preview") && s.has("notes\nImportant"));
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(3));
    }

    #[test]
    fn a_history_page_cannot_turn_an_offline_monitor_green() {
        let (agent, mut app) = history_with_sidebar();
        let mut prefs = settings(560.);
        prefs.click("Permissions");
        assert_eq!(
            prefs.app.messages.pop(),
            Some(Message::ClipboardStatusRequest)
        );
        for (disabled, label) in [
            (true, "Monitoring disabled"),
            (false, "Monitor unavailable"),
        ] {
            app.view
                .handle(Frame {
                    session_id: SessionId(9),
                    request_id: 0,
                    message: Message::HistoryChanged,
                })
                .unwrap();
            let status = Frame::read(&agent).unwrap();
            let search = Frame::read(&agent).unwrap();
            assert_eq!(status.message, Message::ClipboardStatusRequest);
            let offline = Message::ClipboardMonitorOffline {
                disabled,
                status: ClipboardStatusDto {
                    total_events: 270,
                    paused: false,
                    smart_paste_owned: false,
                    projection: ClipboardProjectionMode::ImageOnly,
                    last_app: None,
                },
            };
            prefs.app.view.handle(offline.clone());
            prefs.frame();
            assert!(prefs.has(label));
            app.view.handle(status.reply(offline)).unwrap();
            app.view
                .handle(search.reply(page(vec![hit(1, "Saved text", false)], None)))
                .unwrap();
            let mut screen = Screen::new(760., 480., app);
            screen
                .ctx
                .set_title_bar_insets(cpui::TitleBarInsets::new(0., 138., 32.));
            screen.frame();
            assert!(screen.point(label).1 < 46.);
            assert!(screen.point("Search clipboard, OCR text, or code…").0 < 760. - 138.);
            assert!(!screen.has("Settings") && !screen.has("Pause history"));
            assert!(!screen.has(&format!("{label} · 270 entries")));
            app = screen.app;
        }
        // Read the next request, ensuring no offline status emitted SetPaused.
        app.view.refresh().unwrap();
        assert!(matches!(
            Frame::read(&agent).unwrap().message,
            Message::HistorySearch(_)
        ));
    }

    #[test]
    fn numbered_paste_skips_headers_and_uses_the_first_visible_item() {
        for split in [false, true] {
            let (agent, mut app) = history_with_sidebar();
            app.view.set_preview_visible(split);
            app.view.refresh().unwrap();
            let search = Frame::read(&agent).unwrap();
            let hits = (101..=130)
                .map(|id| hit(id, &format!("match {id}"), false))
                .collect();
            app.view.handle(search.reply(page(hits, None))).unwrap();
            let mut s = Screen::new(1100., 950., app);
            for plain_text in [false, true] {
                for (i, digit) in ('1'..='9').enumerate() {
                    let key = Shortcut::command(digit);
                    s.ctx
                        .input
                        .push_shortcut(if plain_text { key.shift() } else { key });
                    s.frame();
                    let request = Frame::read(&agent).unwrap();
                    assert_eq!(
                        request.message,
                        Message::HistoryAction(Action::Paste {
                            event_id: EventId(101 + i as u64),
                            plain_text
                        })
                    );
                    // Keep this page open for the next shortcut.
                    s.app
                        .view
                        .handle(request.reply(Message::Error(crisp_ipc::ErrorCode::Busy)))
                        .unwrap();
                }
            }
            s.ctx.input.pointer = Some((350., 330.));
            let expected = if split { 103 } else { 102 };
            let title = format!("match {expected}");
            // Scroll the target row to the top, accounting for the date header.
            // The selected first row also appears in the preview. Measure only list rows.
            let stride = s.point("match 103").1 - s.point("match 102").1;
            s.ctx.input.scroll = if split {
                stride * 2. + 4.
            } else {
                s.point(&title).1 - s.point("Earlier").1 + 4.
            };
            s.frame();
            s.frame();
            let keycap = if cfg!(target_os = "macos") {
                "⌘1"
            } else {
                "Ctrl+1"
            };
            assert!(
                (s.point(keycap).1 - s.point(&title).1).abs() < stride / 2.,
                "title {title} at {:?}, first key at {:?}",
                s.point(&title),
                s.point(keycap)
            );
            s.ctx.input.push_shortcut(Shortcut::command('1'));
            s.frame();
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistoryAction(Action::Paste {
                    event_id: EventId(expected),
                    plain_text: false
                })
            );
        }
    }

    #[test]
    fn find_and_navigate_without_losing_the_edited_query() {
        let id = EventId(22);
        for (key, action) in [
            (
                Shortcut::new(Key::Enter),
                Action::Paste {
                    event_id: id,
                    plain_text: false,
                },
            ),
            (
                Shortcut::new(Key::Enter).shift(),
                Action::Paste {
                    event_id: id,
                    plain_text: true,
                },
            ),
            (Shortcut::command('p'), Action::TogglePin { event_id: id }),
            (
                Shortcut::command('d'),
                Action::ToggleFavorite { event_id: id },
            ),
        ] {
            let (agent, app) = history_with_sidebar();
            let mut s = Screen::new(1100., 690., app);
            s.preview_row("#f0a");
            s.click("More actions");
            s.click("Tag & Folder");
            s.ctx.input.push_shortcut(Shortcut::command('f'));
            s.frame();
            s.ctx.input.text.push('图');
            s.frame();
            let search = Frame::read(&agent).unwrap();
            assert!(matches!(&search.message, Message::HistorySearch(q) if q.query == "图"));
            let hits = (21..=24).map(|id| hit(id, "图", false)).collect();
            s.app.view.handle(search.reply(page(hits, None))).unwrap();
            for k in [Key::Down, Key::Down, Key::Up] {
                s.ctx.input.push_key(k);
                s.frame();
            }
            assert_eq!(s.app.view.selected().unwrap().event_id, id);
            s.ctx.input.push_shortcut(key);
            s.frame();
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistoryAction(action)
            );
        }
    }

    #[test]
    fn find_after_filtering_returns_delete_and_backspace_to_the_empty_search_field() {
        let (agent, app) = picker();
        let mut s = Screen::new(448., 480., app);
        s.click("Expand sidebar");
        s.click("Images");
        let images = Frame::read(&agent).unwrap();
        s.app.view.handle(images.reply(page(vec![], None))).unwrap();
        s.frame();
        assert!(s.has("Expand sidebar"));
        s.click("All");
        let all = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(all.reply(page(vec![hit(17, "keep me", false)], None)))
            .unwrap();
        s.frame();
        s.ctx.input.push_shortcut(Shortcut::command('f'));
        s.frame();
        for key in [Key::Delete, Key::Backspace] {
            s.ctx.input.push_key(key);
            s.frame();
            s.frame();
            assert!(!s.has("Confirm delete"));
            assert_eq!(s.app.view.selected().unwrap().event_id, EventId(17));
        }
        s.ctx.input.text.push('k');
        s.frame();
        assert!(
            matches!(Frame::read(&agent).unwrap().message, Message::HistorySearch(q) if q.query == "k")
        );
    }

    #[test]
    fn editing_and_ime_take_precedence_over_deleting_an_entry() {
        for key in [Key::Backspace, Key::Delete] {
            let (agent, app) = history_with_sidebar();
            let mut s = Screen::new(1100., 690., app);
            s.ctx.input.preedit = "图".into();
            s.ctx.input.push_key(Key::Escape);
            s.ctx.input.push_shortcut(Shortcut::command('1'));
            s.frame();
            assert!(!s.app.view.closed());
            s.ctx.input.preedit.clear();
            s.ctx.input.text.push('a');
            s.frame();
            let search = Frame::read(&agent).unwrap();
            assert!(matches!(&search.message, Message::HistorySearch(q) if q.query == "a"));
            s.app
                .view
                .handle(search.reply(page(vec![hit(2, "a", false)], None)))
                .unwrap();
            if key == Key::Delete {
                s.ctx.input.push_key(Key::Home);
                s.frame();
            }
            s.ctx.input.push_key(key);
            s.frame();
            let cleared = Frame::read(&agent).unwrap();
            assert!(matches!(&cleared.message, Message::HistorySearch(q) if q.query.is_empty()));
            s.app
                .view
                .handle(cleared.reply(page(vec![hit(3, "b", false)], None)))
                .unwrap();
            s.ctx.input.push_key(key);
            s.frame();
            assert!(!s.has("Confirm delete"));
            assert_eq!(s.app.view.selected().unwrap().event_id, EventId(3));
            // The next request must still be a search, with no intervening deletion.
            s.ctx.input.text.push('b');
            s.frame();
            assert!(
                matches!(Frame::read(&agent).unwrap().message, Message::HistorySearch(q) if q.query == "b")
            );
        }
    }

    #[test]
    fn deleting_requires_confirmation_for_the_original_entry_even_after_a_refresh() {
        let (agent, app) = history_with_sidebar();
        let mut s = Screen::new(920., 600., app);
        s.preview_row("#f0a");
        s.click("More actions");
        s.click("Delete");
        assert!(s.has("Confirm delete"));
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        s.frame();
        assert!(!s.app.view.closed() && s.has("Hide preview"));
        s.click("More actions");
        s.click("Delete");
        s.click("Cancel");
        s.click("More actions");
        s.click("Delete");
        s.ctx.input.push_shortcut(Shortcut::command('2'));
        s.frame();
        s.app.view.refresh().unwrap();
        let search = Frame::read(&agent).unwrap();
        assert!(matches!(search.message, Message::HistorySearch(_)));
        s.app
            .view
            .handle(search.reply(page(vec![hit(5, "New", false)], None)))
            .unwrap();
        s.frame();
        s.click("Confirm delete");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Delete {
                event_id: EventId(1)
            })
        );
    }

    #[test]
    fn delete_key_on_a_row_prompts_and_defaults_to_cancel() {
        let (agent, mut app) = history_with_sidebar();
        app.language = Language::ZhCn;
        let mut s = Screen::new(920., 600., app);
        s.click("notes");
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(3));
        s.ctx.input.push_key(Key::Delete);
        s.frame();
        s.frame();
        assert!(s.has("确认删除"));
        s.ctx.input.push_key(Key::Enter);
        s.frame();
        assert!(!s.app.view.closed());
        assert!(!s.has("确认删除"));
        s.ctx.input.push_key(Key::Backspace);
        s.frame();
        s.frame();
        s.click("确认删除");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Delete {
                event_id: EventId(3)
            })
        );
    }

    #[test]
    fn expanded_clipboard_uses_labelled_navigation_and_dated_groups_in_all_themes() {
        for (preset, frame, card, elev) in [
            (Preset::Light, 0xffe9ebef, 0xfffbfbfc, 0xffffffff),
            (Preset::Dark, 0xff15171c, 0xff1b1e24, 0xff23272e),
            (Preset::RicePaper, 0xffeae6de, 0xfff7f4ee, 0xfffcfaf6),
            (Preset::DistantHills, 0xff1e2127, 0xff252930, 0xff2c3038),
        ] {
            for lang in [Language::ZhCn, Language::En] {
                let (agent, mut app) = history_with_sidebar();
                app.theme = preset;
                app.language = lang;
                app.view.set_card_layout(true);
                let mut s = Screen::new(920., 600., app);
                assert!(!s.app.view.history_card_layout());
                if lang == Language::ZhCn {
                    s.snapshot(&format!("history-{preset:?}"));
                }
                let [all, images, text, favorites, groups, organize, enqueue] =
                    if lang == Language::En {
                        [
                            "All",
                            "Images",
                            "Text",
                            "Favorites",
                            "Groups",
                            "Tag & Folder",
                            "Enqueue",
                        ]
                    } else {
                        [
                            "全部",
                            "图片",
                            "文本",
                            "收藏",
                            "分组",
                            "归档与标签",
                            "加入粘贴队列",
                        ]
                    };
                let nav = [all, images, text, favorites].map(|name| s.point(name));
                assert!(
                    nav.windows(2)
                        .all(|pair| pair[0].1 < pair[1].1 && pair[0].0 < 166.)
                );
                assert!(s.point("OCR").1 > nav[3].1 && s.point("OCR").0 < 166.);
                assert!(s.point(groups).0 < 210. && !s.has(organize));
                let pixels = &s.target.snapshot().pixels;
                // Winc uses 6 pt of background around and between two
                // equally colored cards. Corner pixels belong to the frame.
                for (x, y, color) in [
                    (3, 6, frame),
                    (6, 6, frame),
                    (3, 480, frame),
                    (6, 480, card),
                    (185, 588, card),
                    (215, 480, card),
                    (216, 480, frame),
                    (221, 480, frame),
                    (222, 480, card),
                    (234, 480, card),
                    (543, 480, card),
                    (913, 480, card),
                    (914, 480, frame),
                    (415, 593, card),
                    (415, 594, frame),
                    (917, 480, frame),
                ] {
                    assert_eq!(pixels[y * 920 + x], color, "({x}, {y}) {lang:?}");
                }
                assert!(pixels.contains(&0xff1ec02a));
                s.preview_row("#f0a");
                if lang == Language::ZhCn {
                    s.snapshot(&format!("history-expanded-{preset:?}"));
                }
                let pixels = &s.target.snapshot().pixels;
                assert!(pixels.contains(&elev));
                // The internal divider ends with the main card.
                let divider = 222 + (692_f32 * 0.41).round() as usize;
                assert_ne!(pixels[170 * 920 + divider], card);
                assert_eq!(pixels[593 * 920 + divider], pixels[170 * 920 + divider]);
                assert_eq!(pixels[594 * 920 + divider], frame);
                assert!(!s.has(organize));
                s.click(if lang == Language::En {
                    "More actions"
                } else {
                    "更多操作"
                });
                assert!(s.point(organize).0 > 500.);
                assert_eq!(s.point(images), nav[1]);
                assert!(s.point("微信截图").0 < 500. && s.point("HEX").0 > 500.);
                s.click(enqueue);
                assert_eq!(
                    Frame::read(&agent).unwrap().message,
                    Message::HistoryOrgRequest(Request::QueueEnqueue(EventId(1)))
                );
            }
        }
    }

    fn with_hits(items: Vec<HistoryHitDto>) -> (Channel, Screen<Panel<HistoryView>>) {
        let (agent, mut app) = history_with_sidebar();
        app.view.refresh().unwrap();
        let search = Frame::read(&agent).unwrap();
        app.view.handle(search.reply(page(items, None))).unwrap();
        (agent, Screen::new(920., 600., app))
    }

    #[test]
    fn feed_has_grouped_days_no_ids_and_only_the_active_count() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let mut today = hit(1, "current", false);
        today.timestamp_ms = now;
        let mut yesterday = hit(2, "yesterday", true);
        yesterday.timestamp_ms = now - 86_400_000;
        let earlier = hit(3, "first line\nsecond line", false);
        let items = vec![earlier, today, yesterday];
        let (agent, mut s) = with_hits(items.clone());
        assert!(
            s.ctx
                .accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("All") && n.description() == Some("270"))
        );
        for name in ["Today", "Yesterday", "Earlier", "first line"] {
            assert!(s.has(name), "{name}");
        }
        for name in [
            "second line",
            "Hide preview",
            "Show preview",
            "#1",
            "#2",
            "#3",
            "Formats & Info",
            "Organize",
            "Card grid",
            "Recall latest",
            "Pin file…",
            "Images & media",
            "Words",
            "Semantic",
            "Substring",
            "Terminal path",
            "Image only",
        ] {
            assert!(!s.has(name), "{name}");
        }
        assert!(
            s.point("Today").1 < s.point("Yesterday").1
                && s.point("Yesterday").1 < s.point("Earlier").1
        );
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(1));
        s.click("Text");
        let request = Frame::read(&agent).unwrap();
        assert!(
            matches!(&request.message,Message::HistoryBrowse { scope: Scope::Text, search: query } if !query.substring && !query.favorites_only)
        );
        s.app.view.handle(request.reply(page(items, None))).unwrap();
        s.frame();
        assert!(!s.has("270") && !s.has("2"));
        assert_eq!(s.app.view.hits().len(), 2);
        assert!(!s.has("Yesterday"));
        assert!(s.app.view.hits().iter().all(|h| !h.has_image));
        s.preview_row("first line");
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(3));
        assert!(s.has("first line\nsecond line") && s.has("Hide preview") && !s.has("Earlier"));
        assert!(!s.has("List") && !s.has("Split"));
        s.click("Hide preview");
        assert!(s.has("Earlier") && !s.has("first line\nsecond line"));
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(3));
    }

    #[test]
    fn switching_layouts_keeps_a_scrolled_selection_and_pastes_only_the_visible_original() {
        let (agent, mut app) = history_with_sidebar();
        app.language = Language::ZhCn;
        app.view.refresh().unwrap();
        let request = Frame::read(&agent).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let description = "周五下午两点，三楼会议室讨论新版设计。\n\n议程\n核对剪贴板列表和分栏预览，检查窄窗口下的操作。\n\n请带上最近一次评审的反馈和修改记录。";
        let items = (1..=60)
            .map(|id| {
                let text = match id {
                    28 => "let theme = Theme::daylight();".to_owned(),
                    29 => "#3067CA".to_owned(),
                    30 => description.to_owned(),
                    31 => "设计笔记 · 交互细节".to_owned(),
                    32 => "Capture once. Paste anywhere.".to_owned(),
                    33 => "修改默认快捷键，确认保存后可以从任意窗口唤起剪贴板记录。".to_owned(),
                    34 => "渲染耗时 · 周报".to_owned(),
                    35 => "~/Desktop/Crisp".to_owned(),
                    36 => "归档设计稿".to_owned(),
                    37 => "界面细节评审记录".to_owned(),
                    _ => format!("备忘录 {id}"),
                };
                let mut item = hit(id, &text, false);
                item.source_app = Some(
                    match id {
                        28 | 32 => "Winc",
                        29 | 31 => "Figma",
                        34 => "Safari",
                        35 => "Finder",
                        _ => "备忘录",
                    }
                    .into(),
                );
                item.timestamp_ms = now - (id as i64 - 28).max(0) * 180_000;
                item.favorite = id == 30;
                item
            })
            .collect();
        app.view.handle(request.reply(page(items, None))).unwrap();
        let mut s = Screen::new(920., 600., app);
        let stride = s.point("备忘录 3").1 - s.point("备忘录 2").1;
        s.ctx.input.pointer = Some((430., 330.));
        s.ctx.input.scroll = 28. + stride * 27.;
        s.frame();
        s.frame();
        let title = description.lines().next().unwrap();
        s.preview_row(title);
        s.frame();
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(30));
        assert!(s.has(description) && s.point(description).0 > 500.);
        s.snapshot("history-expanded-text");
        s.ctx.input.push_key(Key::Down);
        s.frame();
        assert!(!s.has(description) && s.has("收起预览"));
        s.ctx.input.push_key(Key::Up);
        s.frame();
        s.click("更多操作");
        s.click("文本处理");
        s.click("单行压缩");
        let preview = Frame::read(&agent).unwrap();
        assert_eq!(
            preview.message,
            Message::HistoryOrgRequest(Request::ApplyTransform {
                event_id: EventId(30),
                transform: crisp_ipc::TextTransformKind::SingleLine,
            })
        );
        assert!(s.has("复制处理结果并关闭 ↵"));
        assert!(!s.has("列表") && !s.has("分栏"));
        s.click("收起预览");
        s.app
            .view
            .handle(
                preview.reply(Message::HistoryOrgResponse(Reply::Transformed {
                    event_id: EventId(30),
                    preview: "late".into(),
                })),
            )
            .unwrap();
        s.frame();
        assert!(s.has(title) && !s.has(description));
        assert!((46. ..575.).contains(&s.point(title).1));
        assert!(s.app.view.organization().transformed.is_none());
        s.snapshot("history-list-text");
        s.ctx.input.push_key(Key::Enter);
        s.frame();
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Paste {
                event_id: EventId(30),
                plain_text: false
            })
        );
    }

    #[test]
    fn long_unbroken_preview_wraps_and_only_the_active_transform_can_be_copied() {
        use crisp_ipc::TextTransformKind as Tx;
        let text = "a".repeat(512);
        let event_id = EventId(7);
        let (agent, mut s) = with_hits(vec![hit(7, &text, false)]);
        s.preview_row(&"a".repeat(120));
        let body = s
            .ctx
            .accessibility()
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.value() == Some(text.as_str()) || node.label() == Some(text.as_str()))
                    .then(|| node.bounds().unwrap())
            })
            .unwrap();
        assert!(
            body.x0 >= 500.0 && body.x1 <= 920.0 && body.y1 - body.y0 > 30.0,
            "text must wrap inside the preview: {body:?}"
        );
        for label in ["More actions", "Copy & close ↵", "Hide preview"] {
            let (x, y) = s.point(label);
            assert!(
                (500.0..920.0).contains(&x) && (0.0..600.0).contains(&y),
                "{label} at {x}, {y}"
            );
        }
        assert!(s.has("Paint · Preview up to 512 characters · Copies full text"));
        s.snapshot("history-unbroken");
        s.click("More actions");
        s.click("Transform");
        s.click("Single line");
        let first = Frame::read(&agent).unwrap();
        s.click("UPPER");
        let second = Frame::read(&agent).unwrap();
        for (request, kind) in [(&first, Tx::SingleLine), (&second, Tx::Uppercase)] {
            assert_eq!(
                request.message,
                Message::HistoryOrgRequest(Request::ApplyTransform {
                    event_id,
                    transform: kind,
                })
            );
        }
        let preview = "A".repeat(crisp_ipc::MAX_PREVIEW_BYTES);
        for (request, value) in [(second, preview.clone()), (first, "late".into())] {
            s.app
                .view
                .handle(
                    request.reply(Message::HistoryOrgResponse(Reply::Transformed {
                        event_id,
                        preview: value,
                    })),
                )
                .unwrap();
        }
        assert_eq!(
            s.app.view.organization().transformed.as_ref().unwrap().1,
            preview
        );
        s.frame();
        assert!(s.has("Paint · Preview up to 16 KiB · Copies full result"));
        s.snapshot("history-unbroken-transform");
        for (button, ok, closed) in [
            ("Copy result", true, false),
            ("Copy result & close ↵", false, false),
            ("Copy result & close ↵", true, true),
        ] {
            if button == "Copy result" {
                s.click("More actions");
            }
            s.click(button);
            assert!(!s.app.view.closed());
            let write = Frame::read(&agent).unwrap();
            assert_eq!(
                write.message,
                Message::HistoryAction(Action::CopyTransformed {
                    event_id,
                    transform: Tx::Uppercase,
                })
            );
            let response = if ok {
                Message::HistoryActionResult(crisp_ipc::HistoryActionResultDto {
                    ok,
                    paused: false,
                    message: "ok".into(),
                })
            } else {
                Message::Error(crisp_ipc::ErrorCode::PermissionDenied)
            };
            s.app.view.handle(write.reply(response)).unwrap();
            assert_eq!(s.app.view.closed(), closed);
            if !closed {
                s.frame();
                assert!(s.has("Copy result & close ↵"));
                assert!(s.has(if ok {
                    "Copied"
                } else {
                    "Copy failed (PermissionDenied)"
                }));
            }
        }
    }

    #[test]
    fn transform_preview_is_explicit_and_rejects_stale_results() {
        use crisp_ipc::TextTransformKind as Tx;
        let (agent, mut s) = with_hits(vec![
            hit(7, "  hello\n world   ", false),
            hit(8, "next", false),
        ]);
        let event_id = EventId(7);
        s.preview_row("  hello");
        assert!(!s.has("Transform") && !s.has("Original"));
        s.click("More actions");
        s.click("Transform");
        for chip in [
            "Original",
            "Format JSON",
            "Trim",
            "Single line",
            "URL encode",
            "URL decode",
            "Base64",
            "Decode B64",
            "UPPER",
            "lower",
        ] {
            assert!(s.has(chip), "{chip}");
        }
        assert!(s.app.view.organization().transformed.is_none());
        s.click("Single line");
        let read = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(read.reply(Message::HistoryOrgResponse(Reply::Transformed {
                event_id,
                preview: "hello world".into(),
            })))
            .unwrap();
        s.frame();
        assert!(s.has("hello world") && s.has("Copy result & close ↵"));
        s.click("Original");
        assert!(s.app.view.organization().transformed.is_none());
        s.click("Format JSON");
        let invalid = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(invalid.reply(Message::Error(crisp_ipc::ErrorCode::InvalidRequest)))
            .unwrap();
        s.frame();
        assert!(s.has("Transform failed. Original unchanged.") && s.has("Copy & close ↵"));
        s.click("UPPER");
        let read = Frame::read(&agent).unwrap();
        assert_eq!(
            read.message,
            Message::HistoryOrgRequest(Request::ApplyTransform {
                event_id,
                transform: Tx::Uppercase
            })
        );
        s.click("Original");
        s.app
            .view
            .handle(read.reply(Message::HistoryOrgResponse(Reply::Transformed {
                event_id,
                preview: "late".into(),
            })))
            .unwrap();
        assert!(s.app.view.organization().transformed.is_none());
        s.click("Trim");
        let read = Frame::read(&agent).unwrap();
        s.ctx.input.push_key(Key::Down);
        s.frame();
        s.app
            .view
            .handle(read.reply(Message::HistoryOrgResponse(Reply::Transformed {
                event_id,
                preview: "late".into(),
            })))
            .unwrap();
        assert!(s.app.view.organization().transformed.is_none());
        assert!(s.has("Copy & close ↵") && !s.has("Original"));
        s.ctx.input.push_key(Key::Up);
        s.frame();
        s.click("More actions");
        s.click("Transform");
        s.click("Trim");
        let read = Frame::read(&agent).unwrap();
        assert_eq!(
            read.message,
            Message::HistoryOrgRequest(Request::ApplyTransform {
                event_id,
                transform: Tx::Trim
            })
        );
        s.ctx.input.push_key(Key::Enter);
        s.frame();
        assert!(!s.app.view.closed());
        s.app
            .view
            .handle(read.reply(Message::HistoryOrgResponse(Reply::Transformed {
                event_id,
                preview: "hello\n world".into(),
            })))
            .unwrap();
        s.frame();
        assert_eq!(
            s.app.view.selected().unwrap().preview_text,
            "  hello\n world   "
        );
        assert!(s.has("Copy result & close ↵"));
        s.ctx.input.push_key(Key::Enter);
        assert!(s.ctx.frame(&mut s.target, &mut s.app).clipboard.is_none());
        assert!(!s.app.view.closed());
        let write = Frame::read(&agent).unwrap();
        assert_eq!(
            write.message,
            Message::HistoryAction(Action::CopyTransformed {
                event_id,
                transform: Tx::Trim,
            })
        );
        s.app
            .view
            .handle(write.reply(Message::HistoryActionResult(
                crisp_ipc::HistoryActionResultDto {
                    ok: true,
                    paused: false,
                    message: "ok".into(),
                },
            )))
            .unwrap();
        assert!(s.app.view.closed());
    }

    #[test]
    fn json_is_verbatim_until_requested_and_can_be_copied_in_chinese() {
        let (agent, mut app) = history_with_sidebar();
        app.language = Language::ZhCn;
        app.view.refresh().unwrap();
        let request = Frame::read(&agent).unwrap();
        let raw = r#"{"name":"截图"}"#;
        app.view
            .handle(request.reply(page(vec![hit(42, raw, false)], None)))
            .unwrap();
        let mut s = Screen::new(760., 480., app);
        assert!(s.has(raw));
        s.preview_row(raw);
        s.click("更多操作");
        s.click("文本处理");
        assert!(s.has(raw));
        s.click("格式化 JSON");
        let request = Frame::read(&agent).unwrap();
        assert!(matches!(
            request.message,
            Message::HistoryOrgRequest(Request::ApplyTransform {
                event_id: EventId(42),
                transform: crisp_ipc::TextTransformKind::JsonPretty
            })
        ));
        let formatted = "{\n  \"name\": \"截图\"\n}";
        s.app
            .view
            .handle(
                request.reply(Message::HistoryOrgResponse(Reply::Transformed {
                    event_id: EventId(42),
                    preview: formatted.into(),
                })),
            )
            .unwrap();
        s.frame();
        assert!(s.copied("复制处理结果并关闭 ↵").is_none());
        let write = Frame::read(&agent).unwrap();
        assert_eq!(
            write.message,
            Message::HistoryAction(Action::CopyTransformed {
                event_id: EventId(42),
                transform: crisp_ipc::TextTransformKind::JsonPretty,
            })
        );
        s.app
            .view
            .handle(write.reply(Message::HistoryActionResult(
                crisp_ipc::HistoryActionResultDto {
                    ok: true,
                    paused: false,
                    message: "ok".into(),
                },
            )))
            .unwrap();
        assert!(s.app.view.closed());
        assert_eq!(s.app.view.hits()[0].preview_text, raw);
    }

    #[test]
    fn adaptive_actions_copy_rgb_ocr_and_native_text_without_crossing_item_types() {
        let (agent, app) = history_with_sidebar();
        let mut s = Screen::new(760., 480., app);
        s.preview_row("#f0a");
        s.click("More actions");
        assert!(s.has("Copy RGB") && !s.has("Stage") && !s.has("Transform") && !s.has("Copy path"));
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        s.frame();
        for (label, fmt) in [
            ("HEX", crisp_ui::editor::ColorFormat::Hex),
            ("RGB", crisp_ui::editor::ColorFormat::Rgb),
            ("HSL", crisp_ui::editor::ColorFormat::Hsl),
            ("OKLCH", crisp_ui::editor::ColorFormat::Oklch),
        ] {
            assert_eq!(s.copied(label), Some(fmt.format([255, 0, 170])));
            s.frame();
        }
        s.ctx.input.push_shortcut(Shortcut::new(Key::Enter).shift());
        assert_eq!(
            s.ctx.frame(&mut s.target, &mut s.app).clipboard.as_deref(),
            Some("rgb(255, 0, 170)")
        );
        assert!(!s.app.view.closed());
        s.click("Copy & close ↵");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Paste {
                event_id: EventId(1),
                plain_text: false
            })
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ocr.png");
        thumbnail_file(&path, [19, 39, 232], 120);
        let mut photo = hit(8, "Shot", true);
        photo.thumbnail_path = Some(path.to_str().unwrap().to_string());
        for text in ["first", "第二行"] {
            photo.ocr_highlights.push(crisp_ipc::OcrHighlightDto {
                text: text.into(),
                x: 0.1,
                y: 0.2,
                w: 0.2,
                h: 0.1,
                confidence: 0.9,
            });
        }
        let (agent, mut s) = with_hits(vec![
            photo,
            hit(9, "no matches", true),
            hit(10, "text", false),
        ]);
        assert!(s.has("Image thumbnail") && s.target.snapshot().pixels.contains(&0xff1327e8));
        s.preview_row("Shot");
        let frame = s.target.snapshot();
        assert!(
            frame
                .pixels
                .chunks_exact(frame.width as usize)
                .any(|row| row[540..].contains(&0xff1327e8))
        );
        s.click("More actions");
        assert!(s.has("Pin") && s.has("Stage") && s.has("Copy path") && !s.has("Transform"));
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        s.frame();
        s.click("第二行");
        assert!(s.has("Show all matches"));
        s.click("Show all matches");
        assert_eq!(s.copied("Copy OCR").as_deref(), Some("first\n第二行"));
        s.frame();
        assert!(s.has("OCR text copied"));
        s.click("More actions");
        assert_eq!(s.copied("Copy text").as_deref(), Some("first\n第二行"));
        s.frame();
        s.ctx.input.push_shortcut(Shortcut::new(Key::Enter).shift());
        assert_eq!(
            s.ctx.frame(&mut s.target, &mut s.app).clipboard.as_deref(),
            Some("first\n第二行")
        );
        s.app.view.move_selection(1);
        s.frame();
        s.click("More actions");
        assert!(s.has("Copy & close ↵") && !s.has("Copy text") && !s.has("Plain text"));
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        s.frame();
        s.app.view.move_selection(1);
        s.frame();
        s.click("More actions");
        assert!(!s.has("Pin") && !s.has("Copy path") && s.has("Transform") && s.has("Stage"));
        s.click("Plain text");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Paste {
                event_id: EventId(10),
                plain_text: true
            })
        );
    }

    #[test]
    fn navigation_search_filters_only_the_rail_and_preserves_the_record_query() {
        let (agent, app) = history_with_sidebar();
        let mut s = Screen::new(920., 600., app);
        s.ctx.input.text.push_str("test");
        s.frame();
        let query = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(query.reply(page(vec![hit(7, "test file", false)], None)))
            .unwrap();
        s.frame();
        assert!(!s.has("Filter sidebar"));
        s.click("Groups");
        s.click("Filter sidebar");
        s.frame();
        assert!(s.has("Filter sidebar"));
        s.ctx.input.text.push('工');
        s.frame();
        assert!(s.has("工作") && !s.has("稍后处理") && !s.has("Favorites"));
        assert!(s.has("test file"));
        s.ctx.input.push_key(Key::Enter);
        s.frame();
        assert!(!s.app.view.closed());
        s.click("工作");
        let tagged = Frame::read(&agent).unwrap();
        assert!(
            matches!(&tagged.message, Message::HistorySearch(q) if q.tag.as_deref() == Some("工作") && q.query == "test"),
            "{:?}",
            tagged.message
        );
    }

    #[test]
    fn narrow_split_keeps_navigation_stable_as_the_preview_opens_and_closes() {
        let (agent, mut app) = history_with_sidebar();
        app.language = Language::ZhCn;
        let mut s = Screen::new(760., 480., app);
        s.frame();
        let group = s.point("图片").0;
        let tag = s.point("工作");
        let entry = s.point("微信截图");
        assert!(group < 162. && tag.0 < 162. && tag.1 < 455.);
        assert!(!s.has("HEX") && !s.has("notes\nImportant"));
        assert!((s.point("notes").1 - entry.1 - 34.).abs() < 1.);
        s.snapshot("history-minimum");
        s.preview_row("#f0a");
        let preview = s.point("HEX").0;
        assert!(s.point("微信截图").0 > 190. && s.point("微信截图").0 < preview && preview < 760.);
        assert_eq!(s.point("工作"), tag);
        assert!(s.has("内容") && !s.has("归档与标签") && s.point("复制并关闭 ↵").0 < 760.);
        s.snapshot("history-expanded-minimum");
        s.click("微信截图");
        s.click("更多操作");
        s.advance(240);
        s.snapshot("history-minimum-actions");
        for label in ["复制路径", "置顶贴图", "暂存", "收藏", "删除", "复制"] {
            let (x, y) = s.point(label);
            assert!(
                (400. ..760.).contains(&x) && (90. ..480.).contains(&y),
                "{label} at {x}, {y}"
            );
        }
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        s.frame();
        s.click("收起预览");
        assert_eq!(s.point("微信截图"), entry);
        assert!(!s.has("HEX"));
        s.click("收起侧栏");
        assert!(!s.has("工作"));
        s.target = Offscreen::new(920., 600., 1.).unwrap();
        s.frame();
        assert!(s.has("展开侧栏") && !s.has("工作"));
        s.advance(240);
        s.click("展开侧栏");
        s.target = Offscreen::new(760., 480., 1.).unwrap();
        s.frame();
        s.click("工作");
        assert!(matches!(Frame::read(&agent).unwrap().message,
            Message::HistorySearch(q) if q.tag.as_deref() == Some("工作")));
    }

    #[test]
    fn tag_dot_label_and_count_share_one_highlight_and_hit_area() {
        for x in [18., 32., 189., 201.] {
            let (agent, app) = history_with_sidebar();
            let mut s = Screen::new(920., 600., app);
            let y = s.point("工作").1;
            let row = |s: &Screen<Panel<HistoryView>>, y: f32| {
                let frame = s.target.snapshot();
                [18, 145, 201].map(|x| frame.pixels[y as usize * 920 + x])
            };
            let base = row(&s, y);
            let current = row(&s, s.point("All").1);
            assert_ne!(base, current);
            let start = std::time::Instant::now();
            s.ctx.input.pointer = Some((x, y));
            for ms in [0, 600] {
                s.ctx.input.time = Some(start + Duration::from_millis(ms));
                s.frame();
            }
            let hover = row(&s, y);
            assert_ne!(hover, base);
            assert_ne!(hover, current);
            assert_eq!(hover, [hover[1]; 3]);
            assert!(
                !s.ctx
                    .accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.role() == cpui::accesskit::Role::Tooltip)
            );
            s.ctx.input.pressed = true;
            s.ctx.input.released = true;
            s.frame();
            let tag = Frame::read(&agent).unwrap();
            assert!(
                matches!(&tag.message,Message::HistorySearch(q) if q.tag.as_deref()==Some("工作"))
            );
            s.app
                .view
                .handle(tag.reply(page(vec![hit(88, "工作记录", false)], None)))
                .unwrap();
            s.frame();
            assert_eq!(row(&s, y), current);
            s.ctx.input.pointer = None;
            s.frame();
            assert_eq!(row(&s, y), current);
            assert_eq!(row(&s, s.point("All").1), base);
        }
    }

    #[test]
    fn sidebar_filters_global_tags_and_collapses_without_losing_the_current_search() {
        let (agent, app) = history_with_sidebar();
        let mut s = Screen::new(920., 600., app);
        s.click("工作");
        let tag = Frame::read(&agent).unwrap();
        assert!(
            matches!(&tag.message,Message::HistorySearch(q) if q.tag.as_deref()==Some("工作") && q.folder_id.is_none())
        );
        s.app
            .view
            .handle(tag.reply(page(vec![hit(88, "工作记录", false)], None)))
            .unwrap();
        s.frame();
        s.click("Collapse sidebar");
        assert!(s.has("工作 ×") && s.has("工作记录") && !s.has("稍后处理"));
        assert!(s.point("Images").0 < 44.);
        s.click("Images");
        let images = Frame::read(&agent).unwrap();
        assert!(
            matches!(&images.message,Message::HistoryBrowse { scope: Scope::Images, search: q } if q.tag.is_none() && !q.favorites_only)
        );
        s.app
            .view
            .handle(images.reply(page(
                vec![hit(89, "filtered", false), hit(90, "image", true)],
                None,
            )))
            .unwrap();
        s.frame();
        assert_eq!(s.app.view.hits().len(), 1);
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(90));
        assert!(!s.has("Tag selected item"));
        s.context("image");
        s.advance(180);
        s.click("Tag & Folder");
        s.frame();
        assert!(s.has("Add tag"));
    }

    #[test]
    fn folder_and_tag_filters_reset_in_one_click_and_escape_dismisses_popover_first() {
        let (agent, mut app) = history_with_sidebar();
        app.view.organize(Request::ListFolders).unwrap();
        let request = Frame::read(&agent).unwrap();
        app.view
            .handle(
                request.reply(Message::HistoryOrgResponse(Reply::Folders(vec![
                    crisp_ipc::FolderDto {
                        id: 5,
                        parent_id: None,
                        name: "Design".into(),
                    },
                ]))),
            )
            .unwrap();
        let mut s = Screen::new(760., 480., app);
        s.click("Groups");
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        assert!(!s.app.view.closed());
        s.click("Groups");
        s.advance(240);
        s.snapshot("history-groups");
        s.click("Folder · Design");
        let request = Frame::read(&agent).unwrap();
        assert!(
            matches!(&request.message,Message::HistorySearch(q) if q.folder_id==Some(5)),
            "{:?}",
            request.message
        );
        s.app
            .view
            .handle(request.reply(page(vec![], None)))
            .unwrap();
        s.click("Design ×");
        let request = Frame::read(&agent).unwrap();
        assert!(
            matches!(&request.message,Message::HistorySearch(q) if q.folder_id.is_none() && q.tag.is_none())
        );
        s.app
            .view
            .handle(request.reply(page(vec![], None)))
            .unwrap();
        s.click("Groups");
        assert!(s.has("New folder name") && !s.has("Filter by name"));
        s.click("Filter sidebar");
        s.ctx.input.text.push_str("Rare");
        s.frame();
        s.click("Filter by tag name");
        let request = Frame::read(&agent).unwrap();
        assert!(
            matches!(&request.message,Message::HistorySearch(q) if q.tag.as_deref()==Some("Rare"))
        );
        s.app
            .view
            .handle(request.reply(page(vec![], None)))
            .unwrap();
        s.click("Rare ×");
        assert!(
            matches!(Frame::read(&agent).unwrap().message,Message::HistorySearch(q) if q.tag.is_none())
        );
    }

    #[test]
    fn copy_next_keeps_the_queue_open_on_failure_and_empty_replies() {
        let (agent, app) = history_with_sidebar();
        let mut s = Screen::new(920., 600., app);
        s.click("Paste queue");
        let search = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(search.reply(page(vec![hit(2, "queued", false)], None)))
            .unwrap();
        for (reply, notice) in [
            (
                Message::Error(crisp_ipc::ErrorCode::PermissionDenied),
                "Copy failed (PermissionDenied)",
            ),
            (
                Message::HistoryOrgResponse(Reply::QueueNext(None)),
                "Queue empty",
            ),
        ] {
            s.click("Copy next");
            let pop = Frame::read(&agent).unwrap();
            assert_eq!(
                pop.message,
                Message::HistoryOrgRequest(Request::QueuePopNext)
            );
            assert!(!s.app.view.closed() && s.has("queued"));
            s.app.view.handle(pop.reply(reply)).unwrap();
            s.frame();
            assert!(!s.app.view.closed() && s.has(notice));
        }
        assert!(s.app.view.organization().queue.is_empty());
        assert!(!s.has("queued"));
    }

    #[test]
    fn queue_keeps_repeated_rows_in_copy_order_and_snippets_support_removal() {
        let (agent, app) = history_with_sidebar();
        let mut s = Screen::new(920., 600., app);
        s.click("Paste queue");
        let request = Frame::read(&agent).unwrap();
        assert!(matches!(
            &request.message,
            Message::HistoryBrowse {
                scope: Scope::Queue,
                ..
            }
        ));
        let older = hit(2, "first", true);
        let mut newer = hit(1, "second", false);
        newer.timestamp_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        let items = vec![older.clone(), newer, older];
        s.app
            .view
            .handle(request.reply(page(items.clone(), None)))
            .unwrap();
        s.frame();
        assert_eq!(s.app.view.hits(), items);
        assert!(!s.has("Today") && !s.has("Earlier"));
        assert!(s.has("second") && s.has("Copy next") && s.has("Clear queue"));
        // Copying refreshes history. Returning to the first occurrence of
        // the same event would make the next arrow key move to the wrong row.
        s.app.view.move_selection(2);
        s.app.view.refresh().unwrap();
        let first = Frame::read(&agent).unwrap();
        let cursor = HistoryCursorDto {
            quality: 0,
            uses: 1,
            recency: 2,
            id: items[1].event_id,
        };
        s.app
            .view
            .handle(first.reply(page(items[..2].to_vec(), Some(cursor))))
            .unwrap();
        assert!(s.app.view.selected().is_none());
        let rest = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(rest.reply(page(items[2..].to_vec(), None)))
            .unwrap();
        s.app.view.move_selection(-1);
        assert_eq!(s.app.view.selected(), Some(&items[1]));
        s.click("Paste queue ×");
        let request = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(request.reply(page(vec![], None)))
            .unwrap();
        s.click("Snippets");
        let request = Frame::read(&agent).unwrap();
        assert_eq!(
            request.message,
            Message::HistoryOrgRequest(Request::ListSnippets)
        );
        s.app
            .view
            .handle(
                request.reply(Message::HistoryOrgResponse(Reply::Snippets(vec![
                    crisp_ipc::SnippetDto {
                        event_id: EventId(16),
                        shortcut: "sig".into(),
                        preview: "regards".into(),
                    },
                ]))),
            )
            .unwrap();
        s.frame();
        assert!(s.has("Snippets ×") && s.has("sig") && !s.has("Copy & close ↵"));
        s.preview_row("regards");
        assert!(s.has("Copy & close ↵"));
        assert!(!s.has("Remove snippet"));
        s.click("Hide preview");
        s.advance(230);
        s.context("sig");
        s.advance(180);
        s.click("Remove snippet");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryOrgRequest(Request::RemoveSnippet(EventId(16)))
        );
    }

    #[test]
    fn semantic_fallback_preserves_the_active_category() {
        use crisp_core::HistoryCollection;
        for (title, category) in [
            ("Images", HistoryCollection::Images),
            ("Text", HistoryCollection::Text),
            ("Favorites", HistoryCollection::Favorites),
        ] {
            let (agent, app) = history_with_sidebar();
            let mut s = Screen::new(920., 600., app);
            s.ctx.input.text.push_str("snapshot");
            s.frame();
            let query = Frame::read(&agent).unwrap();
            s.app.view.handle(query.reply(page(vec![], None))).unwrap();
            s.click(title);
            let scoped = Frame::read(&agent).unwrap();
            s.app.view.handle(scoped.reply(page(vec![], None))).unwrap();
            s.frame();
            s.click("Try semantic");
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistorySemantic {
                    collection: category,
                    query: "snapshot".into(),
                    limit: 64
                }
            );
        }
    }

    #[test]
    fn empty_fts_offers_one_shot_fallback_then_restores_word_search() {
        for semantic in [true, false] {
            let (agent, app) = history_with_sidebar();
            let mut s = Screen::new(920., 600., app);
            s.ctx.input.text.push_str("剪贴板");
            s.frame();
            let request = Frame::read(&agent).unwrap();
            assert!(matches!(&request.message,Message::HistorySearch(q) if !q.substring));
            s.app
                .view
                .handle(request.reply(page(vec![], None)))
                .unwrap();
            s.frame();
            s.click(if semantic {
                "Try semantic"
            } else {
                "Try substring"
            });
            let req = Frame::read(&agent).unwrap();
            if semantic {
                assert!(
                    matches!(&req.message,Message::HistoryOrgRequest(Request::SemanticSearch{query,..}) if query=="剪贴板")
                );
            } else {
                assert!(matches!(&req.message,Message::HistorySearch(q) if q.substring));
            }
            s.ctx.input.push_key(Key::Escape);
            s.frame();
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistorySearchCancel
            );
            assert!(
                matches!(Frame::read(&agent).unwrap().message,Message::HistorySearch(q) if !q.substring && q.query.is_empty())
            );
        }
    }

    #[test]
    fn history_keeps_search_in_the_main_card_and_the_trailing_space_draggable() {
        assert!(HistoryView::options().integrated_title_bar);
        for left in [0., 80.] {
            let (_agent, app) = history_with_sidebar();
            let mut s = Screen::new(920., 600., app);
            s.ctx
                .set_title_bar_insets(cpui::TitleBarInsets::new(left, 0., 28.));
            s.frame();
            let (x, y) = s.point("Search clipboard, OCR text, or code…");
            let (px, py) = s.point("Collapse sidebar");
            assert!(px > left && px < 210. && x > 222. && x < 920. && !s.has("Clipboard"));
            assert!((y - py).abs() < 2. && y < 28.);
            for name in [
                "Show preview",
                "Launcher · Recent captures",
                "Shortcuts",
                "Settings",
                "Refresh history",
                "More actions",
            ] {
                assert!(!s.has(name), "{name} must stay out of the title bar");
            }
            for (point, drag) in [((x, y), false), ((px, py), false), ((490., 3.), true)] {
                s.ctx.input.pointer = Some(point);
                s.ctx.input.pressed = true;
                s.ctx.input.down = true;
                s.frame();
                s.ctx.input.pointer = Some((point.0 + 5., point.1));
                assert_eq!(s.ctx.frame(&mut s.target, &mut s.app).drag_window, drag);
                s.ctx.input.down = false;
                s.ctx.input.released = true;
                s.frame();
            }
        }
    }

    #[test]
    fn copy_and_close_stays_on_the_copied_event_after_usage_reorders_history() {
        let first = hit(41, "first", false);
        let second = hit(42, "second", false);
        let (agent, mut s) = with_hits(vec![second.clone(), first.clone()]);
        s.preview_row("first");
        s.click("More actions");
        s.click("Copy");
        let request = Frame::read(&agent).unwrap();
        assert_eq!(
            request.message,
            Message::HistoryAction(Action::Copy {
                event_id: first.event_id
            })
        );
        s.app
            .view
            .handle(request.reply(Message::HistoryActionResult(
                crisp_ipc::HistoryActionResultDto {
                    ok: true,
                    paused: false,
                    message: String::new(),
                },
            )))
            .unwrap();
        s.app
            .view
            .handle(Frame {
                session_id: SessionId(9),
                request_id: 0,
                message: Message::HistoryChanged,
            })
            .unwrap();
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::ClipboardStatusRequest
        );
        let refresh = Frame::read(&agent).unwrap();
        assert!(matches!(refresh.message, Message::HistorySearch(_)));
        let mut promoted = first.clone();
        promoted.use_count += 1;
        s.app
            .view
            .handle(refresh.reply(page(vec![promoted, second], None)))
            .unwrap();
        s.frame();
        s.frame();
        assert_eq!(s.app.view.hits()[0].event_id, first.event_id);
        s.click("Copy & close ↵");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Paste {
                event_id: first.event_id,
                plain_text: false,
            })
        );
    }

    #[test]
    fn history_refresh_preserves_identity_through_cancellation_and_pagination() {
        let target = hit(31, "chosen", false);
        let previous = hit(32, "other", false);
        let (agent, mut s) = with_hits(vec![previous.clone(), target.clone()]);
        s.preview_row("chosen");
        s.app.view.refresh().unwrap();
        let stale = Frame::read(&agent).unwrap();
        s.app.view.refresh().unwrap();
        let cancel = Frame::read(&agent).unwrap();
        assert_eq!(cancel.message, Message::HistorySearchCancel);
        assert_eq!(cancel.request_id, stale.request_id);
        let fresh = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(stale.reply(page(vec![previous.clone()], None)))
            .unwrap();
        let cursor = HistoryCursorDto {
            quality: 1,
            uses: 3,
            recency: 5,
            id: previous.event_id,
        };
        s.app
            .view
            .handle(fresh.reply(page(vec![previous], Some(cursor))))
            .unwrap();
        s.frame();
        assert!(s.app.view.selected().is_none());
        s.ctx.input.push_key(Key::Enter);
        s.frame();
        let more = Frame::read(&agent).unwrap();
        assert!(matches!(&more.message, Message::HistorySearch(q) if q.cursor == Some(cursor)));
        s.app
            .view
            .handle(more.reply(page(
                vec![hit(33, "displaced", false), target.clone()],
                None,
            )))
            .unwrap();
        s.frame();
        assert_eq!(s.app.view.selected().unwrap().event_id, target.event_id);
        s.click("More actions");
        s.click("Copy");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryAction(Action::Copy {
                event_id: target.event_id
            })
        );
    }

    #[test]
    fn history_new_query_or_category_starts_at_first_match_instead_of_restoring() {
        for category in [false, true] {
            let target = hit(31, "entry chosen", false);
            let first = hit(32, "entry first", false);
            let (agent, mut s) = with_hits(vec![first.clone(), target.clone()]);
            s.click("entry chosen");
            s.app.view.refresh().unwrap();
            let stale = Frame::read(&agent).unwrap();
            if category {
                s.click("Text");
            } else {
                s.app
                    .view
                    .set_query("entry".into(), crisp_ui::history_view::Filter::All)
                    .unwrap();
            }
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistorySearchCancel
            );
            let search = Frame::read(&agent).unwrap();
            if category {
                assert!(
                    matches!(&search.message, Message::HistoryBrowse { scope: Scope::Text, search: q } if q.query.is_empty())
                );
            } else {
                assert!(matches!(&search.message, Message::HistorySearch(q) if q.query == "entry"));
            }
            s.app
                .view
                .handle(search.reply(page(vec![first.clone(), target.clone()], None)))
                .unwrap();
            s.app
                .view
                .handle(stale.reply(page(vec![target], None)))
                .unwrap();
            s.frame();
            assert_eq!(s.app.view.selected().unwrap().event_id, first.event_id);
        }
    }

    #[test]
    fn history_only_closes_after_copy_and_close_succeeds() {
        for (label, event_id) in [("notes", EventId(3)), ("rgb(30, 192, 42)", EventId(4))] {
            let (agent, app) = history_with_sidebar();
            let mut s = Screen::new(760., 480., app);
            s.preview_row(label);
            let finish = Action::Paste {
                event_id,
                plain_text: false,
            };
            for (button, expected, ok, closed) in [
                ("Copy", Action::Copy { event_id }, true, false),
                ("Copy & close ↵", finish, false, false),
                ("Copy & close ↵", finish, true, true),
            ] {
                if button == "Copy" {
                    s.click("More actions");
                }
                s.click(button);
                assert!(!s.app.view.closed());
                let request = Frame::read(&agent).unwrap();
                assert_eq!(request.message, Message::HistoryAction(expected));
                s.app
                    .view
                    .handle(request.reply(Message::HistoryActionResult(
                        crisp_ipc::HistoryActionResultDto {
                            ok,
                            paused: false,
                            message: String::new(),
                        },
                    )))
                    .unwrap();
                assert_eq!(s.app.view.closed(), closed);
                if !closed {
                    s.frame();
                    assert_eq!(s.app.view.selected().unwrap().event_id, event_id);
                }
            }
        }
    }

    #[test]
    fn history_keeps_controls_in_the_header_and_escape_dismisses_one_layer() {
        let (agent, app) = history_with_sidebar();
        let mut s = Screen::new(920., 600., app);
        assert!(!s.has("270 entries") && !s.has("Active · 270 entries"));
        assert!(!s.has("Clipboard") && s.point("Collapse sidebar").1 < 46.);
        for command in [
            "Clipboard menu",
            "Shortcuts",
            "Settings",
            "Launcher · Recent captures",
            "Refresh history",
            "Refresh queue",
            "Pause history",
            "Resume history",
        ] {
            assert!(!s.has(command));
        }
        // The Settings window controls monitoring. An open list reflects
        // its status without a second pause switch or manual refresh.
        s.app
            .view
            .handle(Frame {
                session_id: SessionId(9),
                request_id: 0,
                message: Message::HistoryChanged,
            })
            .unwrap();
        let status = Frame::read(&agent).unwrap();
        assert_eq!(status.message, Message::ClipboardStatusRequest);
        let request = Frame::read(&agent).unwrap();
        assert!(matches!(request.message, Message::HistorySearch(_)));
        s.app
            .view
            .handle(
                status.reply(Message::ClipboardStatusResponse(ClipboardStatusDto {
                    smart_paste_owned: false,
                    projection: ClipboardProjectionMode::ImageOnly,
                    last_app: None,
                    total_events: 270,
                    paused: true,
                })),
            )
            .unwrap();
        let mut records = page(vec![hit(1, "#f0a", false)], None);
        if let Message::HistorySearchResults(page) = &mut records {
            page.paused = true;
        }
        s.app.view.handle(request.reply(records)).unwrap();
        s.frame();
        assert!(s.point("Paused").1 < 46. && !s.has("Paused · 270 entries"));
        assert!(!s.has("Resume history"));
        s.preview_row("#f0a");
        s.click("Info");
        for detail in [
            Request::GetFormats(EventId(1)),
            Request::GetTimeline(EventId(1)),
        ] {
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistoryOrgRequest(detail)
            );
        }
        assert!(s.has("Provenance timeline") && !s.has("HEX"));
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        assert!(!s.app.view.closed() && !s.has("Provenance timeline") && s.has("HEX"));
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        assert!(!s.app.view.closed() && !s.has("HEX") && !s.has("Hide preview") && s.has("#f0a"));
        s.ctx.input.push_key(Key::Escape);
        s.frame();
        assert!(s.app.view.closed());
    }

    #[test]
    fn failed_image_page_does_not_trigger_a_retry_on_each_frame() {
        let (agent, app) = history_with_sidebar();
        let mut s = Screen::new(1100., 690., app);
        s.click("Images");
        let request = Frame::read(&agent).unwrap();
        let cursor = HistoryCursorDto {
            quality: 1,
            uses: 3,
            recency: 5,
            id: EventId(9),
        };
        s.app
            .view
            .handle(request.reply(page(vec![], Some(cursor))))
            .unwrap();
        s.frame();
        let more = Frame::read(&agent).unwrap();
        s.app
            .view
            .handle(more.reply(Message::Error(crisp_ipc::ErrorCode::Busy)))
            .unwrap();
        s.frame();
        s.frame();
        s.click("Favorites");
        assert!(
            matches!(Frame::read(&agent).unwrap().message,Message::HistorySearch(q) if q.favorites_only)
        );
    }

    #[test]
    fn image_pages_keep_exact_cursors_and_inspector_requests_follow_selection() {
        let (agent, app) = history_with_sidebar();
        let mut s = Screen::new(900., 500., app);
        s.click("Images");
        let request = Frame::read(&agent).unwrap();
        assert!(
            matches!(&request.message,Message::HistoryBrowse { scope: Scope::Images, search: q } if q.cursor.is_none() && !q.favorites_only)
        );
        let cursor = HistoryCursorDto {
            quality: 1,
            uses: 3,
            recency: 5,
            id: EventId(9),
        };
        s.app
            .view
            .handle(request.reply(page(vec![hit(1, "Text only", false)], Some(cursor))))
            .unwrap();
        s.frame();
        let more = Frame::read(&agent).unwrap();
        assert!(
            matches!(&more.message,Message::HistoryBrowse { scope: Scope::Images, search: q } if q.cursor==Some(cursor))
        );
        s.app
            .view
            .handle(more.reply(page(
                vec![hit(2, "Photo", true), hit(3, "More text", false)],
                None,
            )))
            .unwrap();
        s.frame();
        assert_eq!(s.app.view.hits().len(), 1);
        assert_eq!(s.app.view.selected().unwrap().event_id, EventId(2));
        s.preview_row("Photo");
        s.click("Info");
        for detail in [
            Request::GetFormats(EventId(2)),
            Request::GetTimeline(EventId(2)),
        ] {
            assert_eq!(
                Frame::read(&agent).unwrap().message,
                Message::HistoryOrgRequest(detail)
            );
        }
        s.click("Favorites");
        assert!(
            matches!(Frame::read(&agent).unwrap().message,Message::HistorySearch(q) if q.favorites_only)
        );
        s.click("Snippets");
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistorySearchCancel
        );
        assert_eq!(
            Frame::read(&agent).unwrap().message,
            Message::HistoryOrgRequest(Request::ListSnippets)
        );
    }
}

#[test]
fn sync_route_controls_are_bilingual_and_confirmation_is_bound_to_the_prompt() {
    use crisp_ipc::{
        SyncControlRequest as Request, SyncControlResponse as Reply, SyncPeerDto,
        SyncProbeRouteDto, SyncRouteDto, SyncRoutePeerDto, SyncRouteSourceDto as Source,
    };
    let id = "ab".repeat(32);
    let lan = "10.10.0.5:41738";
    let tail = "100.68.0.5:41738";
    for zh in [false, true] {
        let mut s = settings(950.);
        let label = |cn: &'static str, en: &'static str| if zh { cn } else { en };
        if zh {
            s.click("General");
            s.click("Interface language");
            s.click("简体中文");
        }
        s.app.messages.clear();
        s.click(label("设备同步", "Device sync"));
        s.click(label("启用同步", "Enable sync"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::SetEnabled(true)))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::RouteStatus {
                enabled: true,
                device_id_hex: "cd".repeat(32),
                listen_addrs: vec!["192.168.0.10:41738".into(), "100.100.0.10:41738".into()],
                paired_count: 1,
                tailscale_available: true,
            }));
        s.frame();
        s.click(label("接受配对", "Accept pairing"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::Pair {
                address: "listen".into()
            }))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::PairingChallenge {
                peer_id_hex: id.clone(),
                sas: "012345".into(),
                challenge_id: "ab".repeat(8),
            }));
        s.frame();
        assert!(s.app.messages.is_empty());
        s.click(label("数字相同，确认", "Codes match"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::ConfirmSas {
                address: "ab".repeat(8),
                accepted: true
            }))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::RoutePeers(vec![
                SyncRoutePeerDto {
                    peer: SyncPeerDto {
                        device_id_hex: id.clone(),
                        name: "Desktop".into(),
                        address: lan.into(),
                        via_tailscale: false,
                        online: true,
                        paired: true,
                    },
                    routes: vec![
                        SyncRouteDto {
                            address: lan.into(),
                            via_tailscale: false,
                            active: true,
                            source: Source::Paired,
                        },
                        SyncRouteDto {
                            address: tail.into(),
                            via_tailscale: true,
                            active: false,
                            source: Source::Learned,
                        },
                    ],
                },
            ])));
        s.frame();
        s.click(label("测试路由", "Probe"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::ProbePeer(id.clone())))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::ProbeResult {
                device_id_hex: id.clone(),
                selected_address: Some(tail.into()),
                selected_via_tailscale: Some(true),
                routes: vec![
                    SyncProbeRouteDto {
                        address: lan.into(),
                        via_tailscale: false,
                        reachable: false,
                        rtt_ms: None,
                        error: Some("timeout".into()),
                    },
                    SyncProbeRouteDto {
                        address: tail.into(),
                        via_tailscale: true,
                        reachable: true,
                        rtt_ms: Some(6),
                        error: None,
                    },
                ],
            }));
        s.frame();
        let routes = &s.app.view.peers[0].routes;
        assert!(!routes[0].active && routes[1].active);
        s.click(label("取消配对", "Unpair"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::Unpair(id.clone())))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::Ack("unpaired".into())));
        s.frame();
        assert!(s.app.view.peers.is_empty());
        s.click(label("停用同步", "Disable sync"));
        assert_eq!(
            s.app.messages.pop(),
            Some(Message::SyncControlRequest(Request::SetEnabled(false)))
        );
        s.app
            .view
            .handle(Message::SyncControlResponse(Reply::Ack("disabled".into())));
        s.frame();
        assert!(s.point(label("启用同步", "Enable sync")).0 > 184.);
    }
}

fn thumbnail_file(file: &std::path::Path, pixel: [u8; 3], width: u32) {
    let mut encoder = png::Encoder::new(std::fs::File::create(file).unwrap(), width, 1);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&pixel.repeat(width as usize))
        .unwrap();
}

#[test]
fn shelf_thumbnail_selects_for_collage_supports_file_drag_and_drops_stale_bitmaps() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preview.png");
    thumbnail_file(&file, [19, 39, 232], 1024);
    let mut item = hit(17, "Staged photo", true);
    item.thumbnail_path = Some(file.to_str().unwrap().into());
    let mut shelf = Shelf::default();
    shelf.set_state(vec![
        item.clone(),
        hit(18, "hello", false),
        hit(19, "#fa32c7", false),
    ]);
    let mut s = Screen::new(780., 112., panel(shelf, Shelf::show));
    assert!(s.target.snapshot().pixels.contains(&0xff1327e8));
    assert!(s.target.snapshot().pixels.contains(&0xfffa32c7));
    s.click("Image thumbnail");
    assert!(s.app.messages.is_empty());
    s.click("Collage");
    assert_eq!(
        s.app.messages.pop(),
        Some(Message::CollageOpen(vec![item.event_id]))
    );
    #[cfg(not(target_os = "linux"))]
    {
        let (x, y) = s.point("Image thumbnail");
        s.ctx.input.pointer = Some((x, y));
        s.ctx.input.down = true;
        s.ctx.input.pressed = true;
        s.frame();
        s.ctx.input.pointer = Some((x + 26., y));
        let out = s.ctx.frame(&mut s.target, &mut s.app);
        assert_eq!(
            out.drag_out.unwrap().as_files(),
            std::slice::from_ref(&file)
        );
        s.ctx.input.down = false;
        s.ctx.input.released = true;
        s.frame();
        assert!(s.app.messages.is_empty());
    }
    std::fs::remove_file(&file).unwrap();
    s.app.view.set_state(vec![item.clone()]);
    s.frame();
    assert!(s.target.snapshot().pixels.contains(&0xff1327e8));
    s.app.view.set_state(vec![]);
    s.app.view.set_state(vec![item.clone()]);
    s.frame();
    assert!(!s.target.snapshot().pixels.contains(&0xff1327e8));
    let second = dir.path().join("new.png");
    thumbnail_file(&second, [19, 39, 232], 1);
    item.thumbnail_path = Some(second.to_str().unwrap().into());
    s.app.view.set_state(vec![item]);
    s.frame();
    assert!(s.target.snapshot().pixels.contains(&0xff1327e8));
    std::fs::remove_file(&second).unwrap();
    s.ctx.input.push_key(cpui::Key::Escape);
    assert!(s.ctx.frame(&mut s.target, &mut s.app).close_window);
    s.frame();
    assert!(!s.target.snapshot().pixels.contains(&0xff1327e8));
}

#[test]
fn thumbnail_loader_rejects_non_files_oversized_edges_and_long_valid_png_prefixes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preview.png");
    for kind in 0..4 {
        thumbnail_file(&file, [19, 39, 232], if kind == 1 { 1025 } else { 2 });
        if kind == 2 {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&file)
                .unwrap()
                .set_len((4 << 20) + 1)
                .unwrap();
        } else if kind == 3 {
            std::fs::write(&file, b"bad PNG").unwrap();
        }
        let path = if kind == 0 { dir.path() } else { &file };
        let mut item = hit(1, "invalid", true);
        item.thumbnail_path = Some(path.to_str().unwrap().into());
        let mut shelf = Shelf::default();
        shelf.set_state(vec![item]);
        let s = Screen::new(780., 112., panel(shelf, Shelf::show));
        assert!(!s.target.snapshot().pixels.contains(&0xff1327e8));
        assert!(
            s.ctx
                .accessibility()
                .nodes
                .iter()
                .all(|(_, node)| node.label() != Some("Image thumbnail"))
        );
    }
}

#[test]
fn integrated_headers_reserve_native_controls_and_keep_a_draggable_strip() {
    assert!(SettingsView::options().integrated_title_bar);
    assert!(CollageView::options().integrated_title_bar);
    let mut s = settings(620.);
    s.ctx
        .set_title_bar_insets(cpui::TitleBarInsets::new(80., 0., 36.));
    s.frame();
    assert!(s.point("Search settings").1 > 36.);
    assert!(
        s.ctx
            .accessibility()
            .nodes
            .iter()
            .any(
                |(_, n)| (n.label() == Some("Appearance") || n.value() == Some("Appearance"))
                    && n.bounds().is_some_and(|b| b.y0 < 36. && b.x0 >= 184.)
            )
    );
    s.ctx.input.pointer = Some((400., 8.));
    s.ctx.input.pressed = true;
    s.ctx.input.down = true;
    s.frame();
    s.ctx.input.pointer = Some((412., 8.));
    assert!(s.ctx.frame(&mut s.target, &mut s.app).drag_window);
}

#[test]
fn editing_an_extended_keyboard_binding_preserves_all_existing_accelerators() {
    use cpui::Shortcut;
    let mut s = settings(560.);
    s.click("Shortcuts");
    let Message::HotkeysState(mut old) = default_hotkeys() else {
        unreachable!()
    };
    old.bindings[0].shortcut = Some("F13 || Alt+F20 || Alt+Escape".into());
    s.app.view.handle(Message::HotkeysState(old));
    s.frame();
    s.app.messages.clear();
    s.click("Capture Region");
    s.advance(200);
    assert!(s.has("Remove F13"));
    for text in ["alt-f20", "alt-escape"] {
        assert!(s.has(&format!("Remove {}", Shortcut::parse(text).unwrap())));
    }
    s.ctx.input.push_shortcut(Shortcut::parse("f19").unwrap());
    s.frame();
    s.click("Save");
    let Some(Message::HotkeysUpdate(bindings)) = s.app.messages.pop() else {
        panic!()
    };
    assert_eq!(
        bindings[0].shortcut.as_deref(),
        Some("F13 || Alt+F20 || Alt+Escape || F19")
    );
}

#[cfg(target_os = "macos")]
#[test]
fn control_and_command_survive_a_global_round_trip_as_distinct_modifiers() {
    use cpui::Shortcut;
    use crisp_ipc::HotkeysStateDto;
    let mut s = settings(560.);
    s.click("Shortcuts");
    s.app.view.handle(default_hotkeys());
    s.frame();
    s.click("Record shortcut for Capture Region");
    s.advance(200);
    s.ctx.input.push_shortcut(Shortcut::new('a').ctrl().alt());
    s.frame();
    s.click("Save");
    let Some(Message::HotkeysUpdate(bindings)) = s.app.messages.pop() else {
        panic!()
    };
    assert_eq!(
        bindings[0].shortcut.as_deref(),
        Some("Cmd+Alt+A || MacCtrl+Alt+A")
    );
    s.app.view.handle(Message::HotkeysState(HotkeysStateDto {
        bindings,
        errors: Vec::new(),
    }));
    s.advance(200);
    s.click("Capture Region");
    s.advance(200);
    assert!(s.has(&format!("Remove {}", Shortcut::command('a').alt())));
    assert!(s.has(&format!("Remove {}", Shortcut::new('a').ctrl().alt())));
}

#[test]
fn global_shortcuts_capture_only_valid_chords_and_report_registration_errors() {
    use cpui::{Key, Shortcut};
    use crisp_ipc::{HotkeyActionDto as Action, HotkeysStateDto};
    let mut s = settings(720.);
    s.click("Shortcuts");
    assert_eq!(s.app.messages.pop(), Some(Message::HotkeysRequest));
    s.app.view.handle(Message::HotkeysState(HotkeysStateDto {
        bindings: vec![],
        errors: vec!["Scroll Capture already registered".into()],
    }));
    s.frame();
    assert!(s.point("Scroll Capture already registered").0 > 184.);
    s.click("Record shortcut for Scroll Capture");
    s.ctx.input.push_shortcut(Shortcut::new('x'));
    s.frame();
    s.ctx.input.push_key(Key::Escape);
    s.frame();
    s.ctx.input.push_shortcut(Shortcut::new(Key::F4));
    s.frame();
    assert!(s.app.messages.is_empty());
    s.click("Record shortcut for Scroll Capture");
    s.ctx.input.push_shortcut(Shortcut::command('a').shift());
    s.advance(200);
    assert!(s.app.messages.is_empty());
    s.click("Save");
    s.advance(200);
    let Some(Message::HotkeysUpdate(bindings)) = s.app.messages.pop() else {
        panic!()
    };
    assert_eq!(bindings.len(), 11);
    assert_eq!(bindings[3].action, Action::ScrollCapture);
    assert_eq!(
        bindings[3].shortcut.as_deref(),
        Some(if cfg!(target_os = "macos") {
            "Cmd+Shift+A"
        } else {
            "Ctrl+Shift+A"
        })
    );
    s.frame();
    s.click("Record shortcut for Scroll Capture");
    s.advance(200);
    s.click(&format!("Remove {}", Shortcut::command('a').shift()));
    s.click("Save");
    s.advance(200);
    assert!(
        matches!(s.app.messages.pop(),Some(Message::HotkeysUpdate(b)) if b[3].shortcut.is_none())
    );
    s.click("Search commands");
    s.ctx.input.text = "Record Region".into();
    s.frame();
    s.frame();
    s.click("Record shortcut for Record Region");
    s.ctx.input.push_shortcut(Shortcut::new(Key::F12));
    s.advance(200);
    s.click("Save");
    assert!(
        matches!(s.app.messages.pop(), Some(Message::HotkeysUpdate(b)) if b[4].shortcut.as_deref()==Some("F12"))
    );
    s.click("Keymap");
    s.advance(200);
    s.click("Reset global shortcuts");
    assert_eq!(s.app.messages.pop(), Some(Message::HotkeysUpdate(vec![])));
}

#[test]
fn countdown_pause_and_resume_follow_agent_state_independently_of_live_ink() {
    use crisp_ui::hud::Job;
    let state = |paused, countdown_secs, duration_ms| Message::RecordPausedState {
        paused,
        countdown_secs,
        duration_ms,
    };
    let hud = Hud::new(&state(false, 3, 0)).unwrap();
    let mut s = Screen::new(hud.options().size.0, 54., panel(hud, Hud::show));
    s.point("Starting in 3s…");
    s.click("Pause");
    assert!(s.app.messages.is_empty());
    s.app.view.update(&state(false, 0, 1000));
    s.frame();
    s.click("Arrow");
    s.click("Pause");
    s.click("Pause");
    assert_eq!(s.app.messages, [Message::RecordPause]);
    s.app.view.update(&state(true, 0, 1350));
    s.app.view.update(&Message::RecordStatus {
        active: true,
        frames: 99,
        duration_ms: 2900,
        output_path: None,
    });
    s.frame();
    assert_eq!(s.app.view.job, Job::Recording { duration_ms: 1350 });
    assert_eq!(s.app.view.ink, Some(InkTool::Arrow));
    s.point("Paused");
    s.point("00:01.3");
    s.click("Fade after 2.6 s");
    assert!(!s.app.view.fade);
    s.click("Resume");
    assert_eq!(
        s.app.messages,
        [Message::RecordPause, Message::RecordResume]
    );
    s.app.view.update(&state(false, 0, 1350));
    s.frame();
    assert!(!s.app.view.paused);
}
