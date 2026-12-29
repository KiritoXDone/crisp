//! Winc themes and shared chrome for CPUI windows and custom paint areas.
use cpui::{Appearance, Color, Frame, ICON_GRID, IconName, IconShape, Rect, Stroke, Theme, Ui};
use crisp_ipc::UiThemeDto;

pub const CAPSULE_RADIUS: f32 = 9.0;

/// CPUI derives hover, pressed, focus and contrasting button text from the
/// accent. Keep the platform typography, text scaling and semantic colors.
fn winc(theme: Theme, selection_alpha: f32) -> Theme {
    Theme {
        radius_sm: 4.,
        radius: 6.,
        radius_lg: 10.,
        secondary: theme.muted,
        secondary_foreground: theme.foreground,
        tooltip: theme.foreground,
        tooltip_foreground: theme.background,
        selection: theme.accent.alpha(selection_alpha),
        ..theme.with_accent(theme.accent)
    }
}

pub fn night_flight() -> Theme {
    winc(
        Theme {
            background: Color::hex(0x13151a),
            surface: Color::hex(0x1b1f27),
            muted: Color::hex(0x1e232d),
            border: Color::hex(0x2a303d),
            border_strong: Color::hex(0x3a4254),
            foreground: Color::hex(0xe8ecf4),
            muted_foreground: Color::hex(0x8c95a6),
            accent: Color::hex(0x5b9cf6),
            ..Theme::dark()
        },
        0.16,
    )
}

pub fn daylight() -> Theme {
    winc(
        Theme {
            background: Color::hex(0xf8f9fb),
            surface: Color::hex(0xffffff),
            muted: Color::hex(0xeef1f6),
            border: Color::hex(0xe2e6ee),
            border_strong: Color::hex(0xcbd2df),
            foreground: Color::hex(0x181c24),
            muted_foreground: Color::hex(0x667085),
            accent: Color::hex(0x2563eb),
            ..Theme::light()
        },
        0.11,
    )
}

pub fn rice_paper() -> Theme {
    winc(
        Theme {
            background: Color::hex(0xf7f4ec),
            surface: Color::hex(0xfcfaf5),
            muted: Color::hex(0xebe5d8),
            border: Color::hex(0xe0d8c8),
            border_strong: Color::hex(0xc9bfab),
            foreground: Color::hex(0x26231e),
            muted_foreground: Color::hex(0x787166),
            accent: Color::hex(0x3d6b99),
            ..Theme::light()
        },
        0.13,
    )
}

pub fn distant_hills() -> Theme {
    winc(
        Theme {
            background: Color::hex(0x151b1b),
            surface: Color::hex(0x1d2626),
            muted: Color::hex(0x202a2a),
            border: Color::hex(0x2b3838),
            border_strong: Color::hex(0x3b4d4d),
            foreground: Color::hex(0xe2ece9),
            muted_foreground: Color::hex(0x879d99),
            accent: Color::hex(0x5cb8a5),
            ..Theme::dark()
        },
        0.16,
    )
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
    pub is_dark: bool,
    pub swatch: Color,
}

fn preset(theme: UiThemeDto, dark_hint: bool) -> (Theme, Color) {
    match (theme, dark_hint) {
        (UiThemeDto::System, false) | (UiThemeDto::Light, _) => (daylight(), Color::hex(0xf2f4f8)),
        (UiThemeDto::System, true) | (UiThemeDto::Dark, _) => {
            (night_flight(), Color::hex(0x161920))
        }
        (UiThemeDto::RicePaper, _) => (rice_paper(), Color::hex(0xf1ede3)),
        (UiThemeDto::DistantHills, _) => (distant_hills(), Color::hex(0x182020)),
    }
}

/// Pass the current window's `ui.theme().is_dark()` for the system preference.
pub fn palette_for(theme: UiThemeDto, dark_hint: bool) -> WincPalette {
    let (colors, rail_bg) = preset(theme, dark_hint);
    let [frame_bg, card_bg, elev_bg] = match (theme, dark_hint) {
        (UiThemeDto::System, false) | (UiThemeDto::Light, _) => [0xe9ebef, 0xfbfbfc, 0xffffff],
        (UiThemeDto::System, true) | (UiThemeDto::Dark, _) => [0x111318, 0x181c23, 0x1e232c],
        (UiThemeDto::RicePaper, _) => [0xeae4d6, 0xfaf7f0, 0xfcfaf5],
        (UiThemeDto::DistantHills, _) => [0x121818, 0x192121, 0x202a2a],
    }
    .map(Color::hex);
    WincPalette {
        frame_bg,
        card_bg,
        elev_bg,
        rail_bg,
        status_bg: rail_bg,
        capsule_bg: colors.surface,
        capsule_border: colors.border_strong,
        hairline: colors.border,
        capsule_radius: CAPSULE_RADIUS,
        accent: colors.accent,
        is_dark: colors.is_dark(),
        swatch: colors.background,
    }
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
    ui.row()
        .w_fill()
        .min_h(bar.height)
        .pl(bar.left)
        .pr(bar.right)
        .items_center()
        .drag_window()
        .children(|ui| panel_header(ui, icon, title, subtitle, trailing))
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
        .py(12)
        .items_center()
        .gap(10)
        .children(|ui| {
            ui.icon(icon).size(20).text_color(accent);
            ui.column().w_fill().gap(2).children(|ui| {
                ui.heading(title).w_fill().truncate();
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
        .h(24)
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
    let place = icon.placement(rect.w * scale, stroke_width * scale);
    let unit = place.side / scale / ICON_GRID;
    // CPUI snaps half up, including at negative coordinates.
    let snap = |x: f32| {
        let px = x * scale;
        let floor = px.floor();
        (if px - floor >= 0.5 { floor + 1. } else { floor }) / scale
    };
    let x = snap(rect.x) + place.offset.0 / scale;
    let y = snap(rect.y) + place.offset.1 / scale;
    let at = |(u, v): (f32, f32)| (x + u * unit, y + v * unit);

    // cpui-icons 0.4.3 has at most 40 strokes. Submit one stack-backed
    // batch so overlapping strokes share coverage even at partial opacity.
    let shapes = icon.shapes();
    let mut strokes = [Stroke::Line(0., 0., 0., 0.); 40];
    for (stroke, shape) in strokes.iter_mut().zip(&shapes) {
        *stroke = match *shape {
            IconShape::Line { from, to } => {
                let ((x0, y0), (x1, y1)) = (at(from), at(to));
                Stroke::Line(x0, y0, x1, y1)
            }
            IconShape::Circle { center, radius } => {
                let (x, y) = at(center);
                Stroke::Circle(x, y, radius * unit)
            }
            IconShape::Arc {
                center,
                radius,
                start,
                end,
            } => {
                let (x, y) = at(center);
                Stroke::Arc(x, y, radius * unit, start.to_radians(), end.to_radians())
            }
        }
    }
    frame.stroke(
        &strokes[..shapes.len()],
        stroke_width,
        color,
        frame.bounds(),
    );
}
