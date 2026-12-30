//! Winc themes and shared chrome for CPUI windows and custom paint areas.
use cpui::{Appearance, Color, Frame, ICON_GRID, IconName, IconSource, Rect, Theme, Ui};
use crisp_ipc::UiThemeDto;

pub const CAPSULE_RADIUS: f32 = 10.0;

/// A swatch represents document data. Keep its RGB unchanged even under the
/// pointer, and let with_accent pick a contrasting glyph for that swatch.
pub(crate) fn swatch(ui: &mut Ui<'_>, name: &str, color: Color, icon: IconName, size: f32) -> bool {
    let theme = Theme {
        radius: size * 0.5,
        control_height_sm: size,
        accent_hover: color,
        accent_active: color,
        ..ui.theme().with_accent(color)
    };
    ui.with_theme(theme, |ui| {
        ui.button(name)
            .icon(icon)
            .small()
            .icon_only()
            .tooltip(name)
            .primary()
            .clicked()
    })
}

pub(crate) mod caption;
pub(crate) use caption::captions;

pub(crate) fn client_title_bar(insets: cpui::TitleBarInsets) -> bool {
    crate::CLIENT_CAPTIONS && insets.left == 0. && insets.right == 0.
}

// Winc v0.4.0, winc-app/src/icons.rs (grid, fit) and icons/{settings,search}.rs.
// 24 grid units enclose about 18 units of ink. Keep placement independent
// of the text size and leave both the layout slot and the hit region intact.
pub(crate) fn glyph(name: IconName) -> IconSource {
    let extent = match name {
        IconName::Keyboard => 15.,
        IconName::Contrast => 12.,
        IconName::Info => 11.,
        IconName::Search => 11.5 * 18. / 15.5,
        _ => 13.,
    };
    let search = name == IconName::Search;
    IconSource::Stroked {
        name,
        side: extent * (ICON_GRID / 18.),
        width: if search { 1.5 } else { 1.25 },
        offset: if search { (-0.5, -0.5) } else { (0., 0.) },
    }
}

/// Match the full-height navigation rails in Settings and Clipboard.
pub(crate) fn navigation_style(ui: &Ui<'_>) -> Theme {
    Theme {
        motion: 0.,
        row_height: 28.,
        control_height: 28.,
        control_height_sm: 26.,
        spacing: 8.,
        radius_sm: 8.,
        muted_foreground: ui.theme().foreground,
        selection: ui.theme().muted,
        ..ui.theme()
    }
}

pub(crate) fn search_style(ui: &Ui<'_>, under: Color) -> Theme {
    let p = crate::palette(ui);
    Theme {
        background: p.card_bg,
        surface: p.hover_on(under),
        muted_foreground: p.dim,
        font_size_sm: 13.,
        control_height_sm: 28.,
        spacing: 6.,
        ..ui.theme()
    }
}

pub(crate) fn navigation_search(
    ui: &mut Ui<'_>,
    query: &mut String,
    placeholder: &str,
) -> cpui::Response {
    let colors = search_style(ui, crate::palette(ui).rail_bg);
    let active = ui.with_theme(colors, |ui| {
        ui.text_input(query)
            .filled()
            .icon(glyph(IconName::Search))
            .small()
            .clearable()
            .placeholder(placeholder)
            .aria_label(placeholder)
            .w_fill()
            .response()
    });
    ui.row().h(3).children(|_| {});
    active
}

// Match Winc v0.4.0 (4b1a55ec), winc-theme/src/{winc.rs,lib.rs}.
// Keep preset inputs separate from the compositing rules in Palette::build.
// Only chrome uses these values. Document pixels stay in their source space.
pub(crate) const TOOLTIP_DELAY: std::time::Duration = std::time::Duration::from_millis(500);
const PAPER_CARD: u32 = 0xf7f4ee;
const SLATE_CARD: u32 = 0x252930;

pub(crate) fn current(colors: Theme) -> WincPalette {
    let preset = if colors.background == Color::hex(PAPER_CARD) {
        UiThemeDto::RicePaper
    } else if colors.background == Color::hex(SLATE_CARD) {
        UiThemeDto::DistantHills
    } else {
        UiThemeDto::System
    };
    palette_for(preset, colors.is_dark())
}

fn preset(theme: UiThemeDto, dark_hint: bool) -> (Theme, WincPalette) {
    use UiThemeDto::*;
    let dark = matches!(theme, Dark | DistantHills) || (theme == System && dark_hint);
    let [
        frame_bg,
        card_bg,
        elev_bg,
        text,
        sub,
        dim,
        accent,
        accent_fill,
        selection,
        error,
        warning,
    ] = match (theme, dark) {
        (RicePaper, _) => [
            0xeae6de, PAPER_CARD, 0xfcfaf6, 0x2a2824, 0x5f5a52, 0x9c968c, 0x2a62c8, 0x2a62c8,
            0xd6e0ee, 0xbb3434, 0x935c00,
        ],
        (DistantHills, _) => [
            0x1e2127, SLATE_CARD, 0x2c3038, 0xced3db, 0x99a0ac, 0x6c7380, 0x7db2f2, 0x4472c2,
            0x35496b, 0xf08585, 0xe2bd70,
        ],
        (_, true) => [
            0x15171c, 0x1b1e24, 0x23272e, 0xd4d8df, 0x959ca8, 0x656c78, 0x78aef2, 0x3d6fc4,
            0x2c4468, 0xf07f7f, 0xe2ba6a,
        ],
        (_, false) => [
            0xe9ebef, 0xfbfbfc, 0xffffff, 0x24272e, 0x5c6370, 0x9aa0ab, 0x2b66d2, 0x2b66d2,
            0xc9dcfa, 0xc2373a, 0x9a6200,
        ],
    }
    .map(Color::hex);
    let white = Color::hex(0xffffff);
    let black = Color::hex(0);
    let (ink, group, active) = if dark {
        (white, 0.035, 0.12)
    } else {
        (black, 0.03, 0.07)
    };
    let rail_bg = card_bg.mix(ink, group);
    let selected_inactive = card_bg.mix(ink, active);
    let hover = ink.alpha(if dark { 0.05 } else { 0.045 });
    let hairline = ink.alpha(if dark { 0.06 } else { 0.07 });
    let switch_off = ink.alpha(if dark { 0.16 } else { 0.14 });
    let colors = Theme {
        background: card_bg,
        surface: elev_bg,
        muted: selected_inactive,
        secondary: hover,
        foreground: text,
        secondary_foreground: text,
        muted_foreground: sub,
        border: hairline,
        border_strong: ink.alpha(if dark { 0.09 } else { 0.08 }),
        shadow: black.alpha(if dark { 0.5 } else { 0.14 }),
        scrim: black.alpha(if dark { 0.5 } else { 0.3 }),
        actions: Some(cpui::ActionColors {
            primary: accent_fill,
            secondary_hover: selected_inactive,
            ghost_hover: hover,
            disabled: hover,
            disabled_foreground: dim,
        }),
        switch_track: Some(cpui::SwitchTrack {
            width: 32.,
            height: 18.,
            off: switch_off,
            motion: slide(),
        }),
        switch_thumb_off: white,
        menu_active: Some((accent_fill, white)),
        accent_foreground: white,
        accent_hover: accent_fill.alpha(0.85),
        accent_active: accent_fill.alpha(0.75),
        danger: error,
        danger_hover: error.alpha(0.85),
        danger_active: error.alpha(0.75),
        danger_foreground: white,
        warning,
        tooltip: text,
        tooltip_foreground: card_bg,
        tooltip_delay: Some(TOOLTIP_DELAY),
        selection,
        radius_sm: 6.,
        radius: 6.,
        radius_lg: 10.,
        font_size: 13.,
        font_size_sm: 12.,
        control_height_sm: 28.,
        row_height: 24.,
        ..(if dark { Theme::dark() } else { Theme::light() }).with_accent(accent)
    };
    let palette = WincPalette {
        frame_bg,
        card_bg,
        elev_bg,
        rail_bg,
        status_bg: frame_bg,
        capsule_bg: card_bg,
        capsule_border: colors.border_strong,
        hairline,
        capsule_radius: CAPSULE_RADIUS,
        accent,
        accent_fill,
        hover,
        selected_inactive,
        selected: card_bg.mix(accent_fill, if dark { 0.32 } else { 0.16 }),
        switch_off,
        // The keycap composes to the inactive selection shade over the group.
        keycap: ink.alpha((active - group) / (1. - group)),
        dim,
        is_dark: dark,
        swatch: card_bg,
    };
    (colors, palette)
}

pub(crate) fn slide() -> cpui::Motion {
    cpui::Motion::new(0.15).cubic_bezier(1. / 3., 1., 2. / 3., 1.)
}

pub(crate) fn segment_style(ui: &Ui<'_>, under: Color) -> Theme {
    let p = crate::palette(ui);
    let track = p.hover_on(under);
    let white = Color::hex(0xffffff);
    let (surface, border) = if p.is_dark {
        (track.mix(white, 0.09), track.mix(white, 0.14))
    } else {
        (p.card_bg.mix(white, 0.7), track.mix(Color::hex(0), 0.08))
    };
    Theme {
        radius: 8.,
        radius_sm: 6.,
        muted: p.hover,
        surface,
        border,
        ..ui.theme()
    }
}

pub fn night_flight() -> Theme {
    preset(UiThemeDto::Dark, true).0
}
pub fn daylight() -> Theme {
    preset(UiThemeDto::Light, false).0
}
pub fn rice_paper() -> Theme {
    preset(UiThemeDto::RicePaper, false).0
}
pub fn distant_hills() -> Theme {
    preset(UiThemeDto::DistantHills, true).0
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WincPalette {
    pub frame_bg: Color,
    pub card_bg: Color,
    pub elev_bg: Color,
    pub rail_bg: Color,
    pub status_bg: Color,
    pub capsule_bg: Color,
    pub capsule_border: Color,
    pub hairline: Color,
    pub capsule_radius: f32,
    pub accent: Color,
    pub accent_fill: Color,
    pub selected_inactive: Color,
    pub selected: Color,
    pub hover: Color,
    pub keycap: Color,
    pub switch_off: Color,
    pub dim: Color,
    pub is_dark: bool,
    pub swatch: Color,
}

impl WincPalette {
    /// Opaque result for regions that replace a background on hover.
    pub(crate) fn hover_on(self, base: Color) -> Color {
        base.mix(self.hover.alpha(1.), self.hover.a)
    }
}

pub fn palette_for(theme: UiThemeDto, dark_hint: bool) -> WincPalette {
    preset(theme, dark_hint).1
}

pub(crate) fn appearance(theme: UiThemeDto) -> Appearance {
    match theme {
        UiThemeDto::System => Appearance::System,
        UiThemeDto::Light | UiThemeDto::RicePaper => Appearance::Light,
        UiThemeDto::Dark | UiThemeDto::DistantHills => Appearance::Dark,
    }
}

pub fn apply_theme(ui: &mut Ui<'_>, theme: UiThemeDto) {
    if theme == UiThemeDto::System {
        ui.set_themes(daylight(), night_flight());
    } else {
        ui.set_theme(preset(theme, false).0);
    }
    ui.set_appearance(appearance(theme));
}

/// An empty subtitle collapses its row. The caller owns the trailing controls.
pub(crate) fn window_header<R>(
    ui: &mut Ui<'_>,
    icon: IconName,
    title: &str,
    subtitle: &str,
    trailing: impl FnOnce(&mut Ui<'_>) -> R,
) -> R {
    let bar = ui.title_bar_insets();
    let captions = captions(ui);
    let l = crate::locale(ui);
    ui.row()
        .w_fill()
        .min_h(if client_title_bar(bar) {
            52.
        } else {
            bar.height
        })
        .pl(if captions.left.is_empty() {
            bar.left
        } else {
            12.
        })
        .pr(if captions.right.is_empty() {
            bar.right
        } else {
            12.
        })
        .gap(0)
        .items_center()
        .drag_window()
        .children(|ui| {
            captions.left.show(ui, l);
            let result = panel_header(ui, icon, title, subtitle, trailing);
            captions.right.show(ui, l);
            result
        })
}

pub fn panel_header<R>(
    ui: &mut Ui<'_>,
    icon: IconName,
    title: &str,
    subtitle: &str,
    trailing: impl FnOnce(&mut Ui<'_>) -> R,
) -> R {
    let accent = ui.theme().accent;
    ui.row()
        .w_fill()
        .px(16)
        .py(7)
        .items_center()
        .gap(10)
        .children(|ui| {
            ui.icon(icon).size(16).text_color(accent);
            ui.column().w_fill().gap(2).children(|ui| {
                ui.text(title).font_semibold().w_fill().truncate();
                if !subtitle.is_empty() {
                    ui.text(subtitle).muted().text_sm().w_fill().truncate();
                }
            });
            trailing(ui)
        })
}

/// Place last in a column after the fill-height content.
pub fn status_bar(
    ui: &mut Ui<'_>,
    palette: WincPalette,
    left_items: &[&str],
    right_items: &[&str],
) {
    ui.column()
        .w_fill()
        .h(25)
        .gap(0)
        .bg(palette.status_bg)
        .overflow_hidden()
        .children(|ui| {
            ui.row().w_fill().h(1).bg(palette.hairline).children(|_| {});
            ui.row()
                .fill()
                .px(12)
                .gap(12)
                .items_center()
                .text_sm()
                .muted()
                .children(|ui| {
                    ui.row()
                        .w_fill()
                        .gap(12)
                        .items_center()
                        .overflow_hidden()
                        .children(|ui| {
                            for item in left_items {
                                ui.text(item);
                            }
                        });
                    for item in right_items {
                        ui.text(item);
                    }
                });
        });
}

pub fn keycap(ui: &mut Ui<'_>, text: &str) {
    ui.kbd(text);
}

pub fn capsule_surface<R>(
    ui: &mut Ui<'_>,
    palette: WincPalette,
    contents: impl FnOnce(&mut Ui<'_>) -> R,
) -> R {
    ui.row()
        .items_center()
        .gap(4)
        .p(4)
        .bg(palette.capsule_bg)
        .border(1, palette.capsule_border)
        .rounded(palette.capsule_radius)
        .children(contents)
}

/// Draw in the square starting at `rect` with side `rect.w`, like
/// [`cpui::Painter::icon`]. Width is in logical pixels (2 for a 24 px icon).
/// The caller's frame clip, including any custom damage, remains in force.
pub fn draw_icon(
    frame: &mut Frame<'_>,
    icon: IconName,
    rect: Rect,
    color: Color,
    stroke_width: f32,
) {
    if !(rect.w > 0. && rect.w.is_finite() && stroke_width > 0. && stroke_width.is_finite()) {
        return;
    }
    let scale = frame.scale();
    // Skip placement and mask lookup when another toolbar item changed.
    // Allow for CPUI's pixel snapping, placement adjustment and round caps.
    let pad = 2. / scale + stroke_width * 0.5;
    if !frame.damaged(Rect::new(rect.x, rect.y, rect.w, rect.w).inset(-pad, -pad)) {
        return;
    }
    cpui::draw_stroked_icon(frame, icon, rect, stroke_width, color, frame.bounds());
}
