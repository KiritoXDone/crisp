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
    struct Primary;
    impl App for Primary {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.button("Save").primary().w(90);
        }
    }

    for (preset, colors, tokens, dark) in [
        (
            Preset::Dark,
            night_flight(),
            [
                0x1b1e24, 0x23272e, 0x15171c, 0x2c4468, 0xd4d8df, 0x959ca8, 0x656c78, 0x78aef2,
                0x3d6fc4,
            ],
            true,
        ),
        (
            Preset::Light,
            daylight(),
            [
                0xfbfbfc, 0xffffff, 0xe9ebef, 0xc9dcfa, 0x24272e, 0x5c6370, 0x9aa0ab, 0x2b66d2,
                0x2b66d2,
            ],
            false,
        ),
        (
            Preset::RicePaper,
            rice_paper(),
            [
                0xf7f4ee, 0xfcfaf6, 0xeae6de, 0xd6e0ee, 0x2a2824, 0x5f5a52, 0x9c968c, 0x2a62c8,
                0x2a62c8,
            ],
            false,
        ),
        (
            Preset::DistantHills,
            distant_hills(),
            [
                0x252930, 0x2c3038, 0x1e2127, 0x35496b, 0xced3db, 0x99a0ac, 0x6c7380, 0x7db2f2,
                0x4472c2,
            ],
            true,
        ),
    ] {
        let palette = palette_for(preset, !dark);
        assert_eq!(
            [
                colors.background,
                colors.surface,
                palette.frame_bg,
                colors.selection,
                colors.foreground,
                colors.muted_foreground,
                palette.dim,
                colors.accent,
                palette.accent_fill,
            ],
            tokens.map(Color::hex)
        );
        let ink = Color::hex(if dark { 0xffffff } else { 0 });
        let mixed = |d, l| colors.background.mix(ink, if dark { d } else { l });
        assert_eq!(colors.muted, mixed(0.12, 0.07));
        assert_eq!(palette.selected_inactive, colors.muted);
        assert_eq!(palette.rail_bg, mixed(0.035, 0.03));
        assert_eq!(palette.hover, ink.alpha(if dark { 0.05 } else { 0.045 }));
        assert_eq!(colors.accent_hover, palette.accent_fill.alpha(0.85));
        let mut target = Offscreen::new(90., 44., 1.).unwrap();
        Context::new(colors).frame(&mut target, &mut Primary);
        // Sample away from the rounded corners and label. Dark themes use a
        // different accent for text, so check the actual painted button.
        assert_eq!(
            target.snapshot().pixels[14 * 90 + 10],
            0xff000000 | tokens[8]
        );
        assert_eq!(
            palette.selected,
            colors
                .background
                .mix(palette.accent_fill, if dark { 0.32 } else { 0.16 })
        );
        assert_eq!(palette.elev_bg, colors.surface);
        assert_ne!(colors.accent_hover, colors.accent);
        assert_ne!(colors.accent_active, colors.accent_hover);
        assert_eq!(colors.ring, colors.accent.alpha(colors.ring.a));
        assert_eq!(colors.is_dark(), dark);
        assert_eq!(palette.is_dark, dark);
        assert_eq!(palette.status_bg, palette.frame_bg);
        assert_eq!(palette.capsule_bg, colors.background);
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
            [6., 6., 10., 10.]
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
    for (preset, hint, appearance, expected, frame) in [
        (
            Preset::System,
            false,
            Appearance::System,
            daylight(),
            0xffe9ebef,
        ),
        (
            Preset::System,
            true,
            Appearance::System,
            night_flight(),
            0xff15171c,
        ),
        (
            Preset::Dark,
            false,
            Appearance::Dark,
            night_flight(),
            0xff15171c,
        ),
        (
            Preset::Light,
            true,
            Appearance::Light,
            daylight(),
            0xffe9ebef,
        ),
        (
            Preset::RicePaper,
            true,
            Appearance::Light,
            rice_paper(),
            0xffeae6de,
        ),
        (
            Preset::DistantHills,
            false,
            Appearance::Dark,
            distant_hills(),
            0xff1e2127,
        ),
    ] {
        let mut ctx = Context::new(Theme::light());
        ctx.set_system_dark(hint);
        let mut screen = Offscreen::new(320., 160., 1.).unwrap();
        ctx.frame(&mut screen, &mut Panel(preset));
        assert_eq!(ctx.appearance(), appearance);
        assert_eq!(ctx.theme(), &expected);
        let pixels = &screen.snapshot().pixels;
        let hairline = pixels[135 * 320];
        assert_ne!(hairline, frame);
        assert!(pixels[135 * 320..136 * 320].iter().all(|&c| c == hairline));
        assert!((136..160).all(|y| pixels[y * 320 + 2] == frame));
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
        "识别与翻译"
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
