//! Winc presentation for CPUI controls. Interaction and accessibility stay in CPUI.
use cpui::{ButtonVariant, Color, ControlStyle, Response, Style, Theme, Ui};

pub(super) static WINC: ControlStyle = ControlStyle {
    button,
    menu_radius: 8.,
    active_item: |theme, danger| {
        let fill = if danger {
            theme.danger
        } else {
            accent_fill(theme)
        };
        // Paint the inset band without shrinking the clickable row.
        let layer = Style::default()
            .inset_x(0)
            .inset_y(1)
            .rounded(theme.radius_sm)
            .bg(fill);
        (layer, theme.accent_foreground)
    },
};

// Winc uses a lighter accent for text in dark themes. The hover and pressed
// colors share the solid fill's RGB, including during palette transitions.
fn accent_fill(theme: &Theme) -> Color {
    theme.accent_hover.alpha(1.)
}

fn button(
    t: &Theme,
    variant: ButtonVariant,
    response: &Response,
    disabled: bool,
    (background, text): (Color, Color),
) -> (Color, Color) {
    use ButtonVariant::*;
    let clear = t.secondary.alpha(0.);
    if disabled {
        let plain = matches!(variant, Ghost | Link);
        return (
            if plain { clear } else { t.secondary },
            super::current(*t).dim,
        );
    }
    let fill = match variant {
        Primary if !response.hovered() && !response.pressed() => accent_fill(t),
        Secondary if response.hovered() && !response.pressed() => t.muted,
        Ghost if response.pressed() => t.secondary.mix(t.foreground, 0.06),
        Ghost if response.hovered() => t.secondary,
        _ => background,
    };
    (fill, text)
}

pub(super) static CAPTION: ControlStyle = ControlStyle {
    button: |t, variant, response, disabled, colors| {
        let (fill, text) = button(t, variant, response, disabled, colors);
        let hot = response.hovered() || response.pressed();
        (fill, if hot { t.secondary_foreground } else { text })
    },
    ..WINC
};

// Start at the input frame, even after a long idle. A reversal starts where the
// control was last drawn. Position, width and switch progress finish together.
pub(crate) fn slide_value(ui: &mut Ui<'_>, id: cpui::Id, slot: u8, target: f32) -> f32 {
    struct Slide {
        start: std::time::Duration,
        from: f32,
        to: f32,
        shown: f32,
    }

    let now = ui.elapsed();
    let enabled = ui.theme().motion_enabled(cpui::MotionEffect::Feedback);
    let motion = cpui::Motion::new(0.15).cubic_bezier(1. / 3., 1., 2. / 3., 1.);
    let shown = ui.local_mut(
        ("slide", id, slot),
        || Slide {
            start: now,
            from: target,
            to: target,
            shown: target,
        },
        |s| {
            if s.to != target {
                (s.from, s.to, s.start) = (s.shown, target, now);
            }
            let t = now.saturating_sub(s.start).as_secs_f32() / motion.seconds;
            if !enabled || t >= 1. || s.from == target {
                s.from = target;
                s.shown = target;
            } else {
                s.shown = s.from + (target - s.from) * motion.easing.at(t);
            }
            s.shown
        },
    );
    if shown != target {
        ui.request_repaint();
    }
    shown
}

pub(crate) fn segmented<'u, 'a, V: PartialEq>(
    ui: &'u mut Ui<'a>,
    value: &'u mut V,
) -> cpui::Segmented<'u, 'a, V> {
    fn indicator(style: cpui::Style, theme: &Theme, selected: bool) -> cpui::Style {
        if selected {
            style
                .bg(theme.surface)
                .rounded(theme.radius_sm)
                .border(0.5, theme.border)
        } else {
            style.bg(theme.muted)
        }
    }
    ui.segmented(value)
        .small()
        .indicator_with(2., indicator, slide_value)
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
