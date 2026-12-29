#![forbid(unsafe_code)]
use cpui::{App, Appearance, Color, Context, Frame, IconName, Offscreen, Rect, Theme, Ui};
use crisp_core::Availability;
use crisp_ipc::{Message, UiLanguageDto as Language, UiThemeDto as Preset};
use crisp_ui::{
    editor::{TOOLS, Tool},
    i18n::{self, Action, Locale, SettingsSection},
    settings::SettingsView,
    theme::{
        self, apply_theme, daylight, distant_hills, draw_icon, night_flight, palette_for,
        rice_paper,
    },
};

#[test]
fn winc_tokens_and_chrome_share_each_presets_colors() {
    for (preset, colors, tokens, alpha, dark) in [
        (
            Preset::Dark,
            night_flight(),
            [
                0x13151a, 0x1b1f27, 0x1e232d, 0x161920, 0x2a303d, 0x3a4254, 0xe8ecf4, 0x8c95a6,
                0x5b9cf6,
            ],
            0.16,
            true,
        ),
        (
            Preset::Light,
            daylight(),
            [
                0xf8f9fb, 0xffffff, 0xeef1f6, 0xf2f4f8, 0xe2e6ee, 0xcbd2df, 0x181c24, 0x667085,
                0x2563eb,
            ],
            0.11,
            false,
        ),
        (
            Preset::RicePaper,
            rice_paper(),
            [
                0xf7f4ec, 0xfcfaf5, 0xebe5d8, 0xf1ede3, 0xe0d8c8, 0xc9bfab, 0x26231e, 0x787166,
                0x3d6b99,
            ],
            0.13,
            false,
        ),
        (
            Preset::DistantHills,
            distant_hills(),
            [
                0x151b1b, 0x1d2626, 0x202a2a, 0x182020, 0x2b3838, 0x3b4d4d, 0xe2ece9, 0x879d99,
                0x5cb8a5,
            ],
            0.16,
            true,
        ),
    ] {
        let palette = palette_for(preset, !dark);
        assert_eq!(
            [
                colors.background,
                colors.surface,
                colors.muted,
                palette.rail_bg,
                colors.border,
                colors.border_strong,
                colors.foreground,
                colors.muted_foreground,
                colors.accent
            ],
            tokens.map(Color::hex)
        );
        assert_eq!(colors.selection, colors.accent.alpha(alpha));
        assert_ne!(colors.accent_hover, colors.accent);
        assert_ne!(colors.accent_active, colors.accent_hover);
        assert_eq!(colors.ring, colors.accent.alpha(colors.ring.a));
        assert_eq!(colors.is_dark(), dark);
        assert_eq!(palette.is_dark, dark);
        assert_eq!(palette.status_bg, palette.rail_bg);
        assert_eq!(palette.capsule_bg, colors.surface);
        assert_eq!(palette.capsule_border, colors.border_strong);
        assert_eq!(palette.hairline, colors.border);
        assert_eq!(palette.swatch, colors.background);
        assert_eq!(palette.accent, colors.accent);
        assert_eq!(
            [
                colors.radius_sm,
                colors.radius,
                colors.radius_lg,
                palette.capsule_radius
            ],
            [4., 6., 10., 9.]
        );
    }
    assert_eq!(
        palette_for(Preset::System, false),
        palette_for(Preset::Light, true)
    );
    assert_eq!(
        palette_for(Preset::System, true),
        palette_for(Preset::Dark, false)
    );
}

struct Panel(Preset);

impl App for Panel {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        apply_theme(ui, self.0);
        let palette = palette_for(self.0, ui.theme().is_dark());
        ui.column().fill().gap(0).children(|ui| {
            theme::panel_header(ui, IconName::Settings, "Crisp", "Settings", |ui| {
                theme::keycap(ui, "Esc")
            });
            ui.column().fill().children(|ui| {
                theme::capsule_surface(ui, palette, |ui| {
                    ui.icon(IconName::Copy);
                    ui.text("Copy");
                });
            });
            theme::status_bar(ui, palette, &["Ready", "20 items"], &["100%"]);
        });
    }
}

#[test]
fn appearance_uses_the_system_hint_only_in_system_mode() {
    for (preset, hint, appearance, expected, rail, hairline) in [
        (
            Preset::System,
            false,
            Appearance::System,
            daylight(),
            0xfff2f4f8,
            0xffe2e6ee,
        ),
        (
            Preset::System,
            true,
            Appearance::System,
            night_flight(),
            0xff161920,
            0xff2a303d,
        ),
        (
            Preset::Light,
            true,
            Appearance::Light,
            daylight(),
            0xfff2f4f8,
            0xffe2e6ee,
        ),
        (
            Preset::Dark,
            false,
            Appearance::Dark,
            night_flight(),
            0xff161920,
            0xff2a303d,
        ),
        (
            Preset::RicePaper,
            true,
            Appearance::Light,
            rice_paper(),
            0xfff1ede3,
            0xffe0d8c8,
        ),
        (
            Preset::DistantHills,
            false,
            Appearance::Dark,
            distant_hills(),
            0xff182020,
            0xff2b3838,
        ),
    ] {
        let mut ctx = Context::new(Theme::light());
        ctx.set_system_dark(hint);
        let mut screen = Offscreen::new(320., 160., 1.).unwrap();
        ctx.frame(&mut screen, &mut Panel(preset));
        assert_eq!(ctx.appearance(), appearance);
        assert_eq!(ctx.theme(), &expected);
        let pixels = &screen.snapshot().pixels;
        assert!(pixels[136 * 320..137 * 320].iter().all(|&c| c == hairline));
        assert!((137..160).all(|y| pixels[y * 320 + 2] == rail));
    }
}

struct Icons {
    custom: bool,
    side: f32,
}

impl Icons {
    fn each(&self, mut render: impl FnMut(IconName, Rect, Color)) {
        for (n, icon) in [
            IconName::Check,
            IconName::Circle,
            IconName::Settings,
            IconName::Copy,
            IconName::Search,
        ]
        .into_iter()
        .enumerate()
        {
            render(
                icon,
                Rect::new(3.5 + n as f32 * 32., 3.2, self.side, self.side),
                Color::hex(0x145782).alpha(0.7),
            );
        }
    }
}

impl App for Icons {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        if self.custom {
            ui.custom_area(0, 160, 32);
        } else {
            ui.canvas(160, 32)
                .paint(|p| self.each(|name, rect, color| p.icon(name, rect, color)));
        }
    }

    fn paint(&mut self, _: u32, frame: &mut Frame<'_>, _: Rect) {
        self.each(|name, rect, color| {
            let width = cpui::ICON_STROKE_WIDTH * rect.w / cpui::ICON_GRID;
            draw_icon(frame, name, rect, color, width);
        });
    }
}

#[test]
fn frame_icons_match_painter_at_fractional_origins_and_scales() {
    assert!(IconName::ALL.iter().all(|name| name.shapes().len() <= 40));
    for (scale, side) in [(1., 24.), (1.25, 18.), (2., 16.)] {
        let render = |custom| {
            let mut screen = Offscreen::new(160., 32., scale).unwrap();
            Context::new(Theme::light()).frame(&mut screen, &mut Icons { custom, side });
            screen
        };
        let actual = render(true);
        let pixels = &actual.snapshot().pixels;
        assert!(pixels.iter().any(|&p| p != 0xffffffff));
        assert_eq!(
            pixels,
            &render(false).snapshot().pixels,
            "scale {scale}, side {side}"
        );
    }
}

#[test]
fn locale_resolution_and_shared_labels() {
    use Locale::*;
    for tag in ["zh", "zh-CN", "zh_Hans.UTF-8", "ZH_tw", " zh-Hant "] {
        assert_eq!(i18n::resolve_locale_from_tag(Some(tag)), ZhCn);
    }
    for tag in [
        None,
        Some(""),
        Some("C"),
        Some("en_GB.UTF-8"),
        Some("中文"),
        Some("fr"),
    ] {
        assert_eq!(i18n::resolve_locale_from_tag(tag), En);
    }
    assert_eq!(i18n::resolve_locale(Language::ZhCn), ZhCn);
    assert_eq!(i18n::resolve_locale(Language::En), En);
    assert_eq!(i18n::theme_name(ZhCn, Preset::Dark), "夜航");
    assert_eq!(i18n::theme_name(En, Preset::Light), "Daylight");
    assert_eq!(i18n::language_name(ZhCn, Language::System), "跟随系统");
    assert_eq!(
        i18n::availability_label(ZhCn, Availability::NeedsPermission),
        "需要授权"
    );
    assert_eq!(i18n::action_label(En, Action::Reset), "Reset");
    assert_eq!(
        i18n::section_name(ZhCn, SettingsSection::Translation),
        "翻译源"
    );
    for (tool, _) in TOOLS {
        assert_ne!(i18n::tool_label(ZhCn, tool), i18n::tool_label(En, tool));
    }
}

#[test]
fn settings_apply_language_without_changing_tool_ids_or_other_preferences() {
    struct Settings(SettingsView);
    impl App for Settings {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            self.0.show(ui);
        }
    }
    let mut settings = Settings(SettingsView::new(
        Default::default(),
        std::time::Duration::from_secs(25),
    ));
    settings.0.set_theme(Preset::RicePaper);
    settings.0.toggle_tool(Tool::CurvedArrow);
    let Message::UpdateUiPreferences(saved) = settings.0.set_language(Language::ZhCn) else {
        panic!()
    };
    assert_eq!(saved.hidden_tools, ["show:curve"]);
    assert_eq!(saved.language, Language::ZhCn);
    assert_eq!(saved.theme, Preset::RicePaper);
    let mut ctx = Context::new(Theme::light());
    let mut screen = Offscreen::new(640., 620., 1.).unwrap();
    ctx.frame(&mut screen, &mut settings);
    assert_eq!(ctx.locale(), cpui::Locale::zh_cn());
    assert_eq!(ctx.theme(), &rice_paper());
    settings.0.set_language(Language::En);
    ctx.frame(&mut screen, &mut settings);
    assert_eq!(ctx.locale(), cpui::Locale::en());
    assert!(Tool::CurvedArrow.visible(&settings.0.preferences));
}

#[test]
fn icon_strokes_respect_custom_damage() {
    struct Repaint(Color);
    impl App for Repaint {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.custom_area(0, 80, 40)
                .opaque()
                .damage(&[Rect::new(16., 0., 12., 40.)]);
        }

        fn paint(&mut self, _: u32, frame: &mut Frame<'_>, rect: Rect) {
            frame.rect(rect, Color::hex(0xffffff));
            draw_icon(
                frame,
                IconName::Close,
                Rect::new(10., 8., 24., 24.),
                self.0,
                3.,
            );
        }
    }
    let mut ctx = Context::new(Theme::light());
    let mut screen = Offscreen::new(80., 40., 1.).unwrap();
    let mut app = Repaint(Color::hex(0));
    ctx.frame(&mut screen, &mut app);
    let before = screen.snapshot().pixels.clone();
    app.0 = Color::hex(0xff0000);
    ctx.frame(&mut screen, &mut app);
    let after = &screen.snapshot().pixels;
    assert_ne!(&before, after);
    for (index, pixel) in before.iter().enumerate() {
        if !(16..28).contains(&(index % 80)) {
            assert_eq!(*pixel, after[index]);
        }
    }
}
