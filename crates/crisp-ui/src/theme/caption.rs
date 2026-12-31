//! Client-side title bars shared by all resizable workbench windows.
use crate::i18n::{Locale, t};
use cpui::{IconName, Ui};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Minimize,
    Maximize,
    Close,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Buttons([Option<Control>; 3]);

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Captions {
    pub left: Buttons,
    pub right: Buttons,
}

const STANDARD: Captions = Captions {
    left: Buttons([None; 3]),
    right: Buttons([
        Some(Control::Minimize),
        Some(Control::Maximize),
        Some(Control::Close),
    ]),
};

#[cfg(any(target_os = "linux", test))]
fn parse_layout(value: &str) -> Option<Captions> {
    let (left, right) = value.split_once(':')?;
    let mut layout = Captions::default();
    for (names, side) in [(left, true), (right, false)] {
        for name in names.split(',') {
            let button = Some(match name.trim() {
                "minimize" => Control::Minimize,
                "maximize" => Control::Maximize,
                "close" => Control::Close,
                _ => continue,
            });
            if layout.left.0.contains(&button) || layout.right.0.contains(&button) {
                continue;
            }
            let buttons = if side {
                &mut layout.left
            } else {
                &mut layout.right
            };
            if let Some(slot) = buttons.0.iter_mut().find(|b| b.is_none()) {
                *slot = button;
            }
        }
    }
    // Keep the window commands together. When a desktop splits the group,
    // use the standard trailing order, retaining intentional omissions.
    if !layout.left.is_empty() && !layout.right.is_empty() {
        let mut combined = Captions::default();
        for (slot, button) in
            combined.right.0.iter_mut().zip(
                STANDARD.right.0.into_iter().filter(|button| {
                    layout.left.0.contains(button) || layout.right.0.contains(button)
                }),
            )
        {
            *slot = button;
        }
        return Some(combined);
    }
    (layout != Captions::default()).then_some(layout)
}

#[cfg(target_os = "linux")]
static LAYOUT: std::sync::Mutex<Captions> = std::sync::Mutex::new(STANDARD);

/// Only the disposable UI listens, and only after it needs a title bar.
#[cfg(target_os = "linux")]
pub(crate) fn watch(ui: &Ui<'_>) {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        let waker = ui.waker();
        let _ = std::thread::Builder::new()
            .name("crisp-captions".into())
            .spawn(move || {
                // Without a Settings portal the standard layout stays in place.
                let _ = crisp_platform::watch_window_button_layout(|value| {
                    let next = parse_layout(value).unwrap_or(STANDARD);
                    let mut layout = LAYOUT.lock().unwrap();
                    if *layout != next {
                        *layout = next;
                        drop(layout);
                        waker.wake();
                    }
                });
            });
    });
}

// As in Winc, the Linux frame is square. Paint both strokes inside
// the client area without moving the content or its resize targets.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn frame(ui: &mut Ui<'_>, contents: impl FnOnce(&mut Ui<'_>)) {
    let p = crate::palette(ui);
    let ink = cpui::Color::hex(if p.is_dark { 0xffffff } else { 0 });
    let border = p.card_bg.mix(ink, if p.is_dark { 0.07 } else { 0.09 });
    let outer = if ui.window_focused() {
        border
    } else {
        border.alpha(0.65)
    };
    let inner = ink.alpha(if p.is_dark { 0.06 } else { 0.05 });
    ui.stack().fill().children(|ui| {
        contents(ui);
        if ui.window_maximized() || ui.window_fullscreen() {
            return;
        }
        ui.row()
            .absolute()
            .inset(1)
            .border(1, inner)
            .children(|_| {});
        ui.row()
            .absolute()
            .inset(0)
            .border(1, outer)
            .children(|_| {});
    });
}

pub(crate) fn captions(ui: &Ui<'_>) -> Captions {
    if !super::client_title_bar(ui.title_bar_insets()) || ui.window_fullscreen() {
        return Captions::default();
    }
    #[cfg(target_os = "linux")]
    return *LAYOUT.lock().unwrap();
    #[cfg(not(target_os = "linux"))]
    STANDARD
}

impl Buttons {
    pub fn is_empty(self) -> bool {
        self.0[0].is_none()
    }

    pub(crate) fn width(self) -> f32 {
        (self.0.iter().flatten().count() as f32 * 30. - 2.).max(0.)
    }

    pub fn show(self, ui: &mut Ui<'_>, l: Locale) {
        if self.is_empty() {
            return;
        }
        let maximized = ui.window_maximized();
        let theme = ui.theme();
        let close_hover = theme.danger;
        ui.row().gap(2).items_center().children(|ui| {
            for control in self.0.into_iter().flatten() {
                let (label, symbol) = match control {
                    Control::Minimize => (t(l, "最小化", "Minimize"), IconName::Minus),
                    Control::Maximize if maximized => {
                        (t(l, "还原", "Restore"), IconName::WindowRestore)
                    }
                    Control::Maximize => (t(l, "最大化", "Maximize"), IconName::WindowMaximize),
                    Control::Close => (t(l, "关闭", "Close"), IconName::Close),
                };
                let close = control == Control::Close;
                let colors = cpui::Theme {
                    control_height: 28.,
                    font_size: 14.,
                    radius: 6.,
                    foreground: theme.muted_foreground,
                    secondary: if close { close_hover } else { theme.secondary },
                    secondary_foreground: if close {
                        cpui::Color::hex(0xffffff)
                    } else {
                        theme.foreground
                    },
                    controls: Some(&super::controls::CAPTION),
                    ..theme
                };
                // Winc uses a 10 pt line and square and a 9 pt cross.
                // Account for the different spans on the 24-unit icon grid.
                let (extent, span) = match control {
                    Control::Minimize => (10., 14.),
                    Control::Maximize => (10., 16.),
                    Control::Close => (9., 12.),
                };
                let response = ui.with_theme(colors, |ui| {
                    ui.button(label)
                        .icon(cpui::IconSource::Stroked {
                            name: symbol,
                            side: extent * cpui::ICON_GRID / span,
                            width: 1.25,
                            offset: (0., 0.),
                        })
                        .icon_only()
                        .ghost()
                        .tab_stop(false)
                        .tooltip(label)
                        .when(control == Control::Maximize, |b| b.maximize_button())
                        .response()
                });
                ui.extend_caption_hit(&response, if close { 12. } else { 0. });
                if response.clicked() {
                    match control {
                        Control::Minimize => ui.minimize_window(),
                        Control::Close => ui.request_close(),
                        Control::Maximize => ui.set_window_maximized(!maximized),
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{App, Context, Offscreen};

    #[test]
    fn linux_frame_keeps_opaque_corners_and_two_logical_strokes() {
        struct Panel;
        impl App for Panel {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                frame(ui, |ui| {
                    let bg = crate::palette(ui).frame_bg;
                    ui.row().fill().bg(bg).children(|_| {});
                });
            }
        }
        for scale in [1., 1.25, 1.5, 2.] {
            for theme in [crate::theme::daylight(), crate::theme::night_flight()] {
                let mut ctx = Context::new(theme);
                let mut out = Offscreen::new_transparent(120., 80., scale).unwrap();
                ctx.frame(&mut out, &mut Panel);
                let shot = out.snapshot();
                let original = shot.pixels.to_vec();
                let width = shot.width as usize;
                let half = (shot.height as usize / 2) * width;
                let row = &shot.pixels[half..half + width];
                assert!(shot.pixels.iter().all(|pixel| pixel >> 24 == 255));
                let edge = row[0];
                let surface = row[width / 2];
                for corner in [0, width - 1, original.len() - width, original.len() - 1] {
                    assert_eq!(original[corner], edge);
                }
                let count = scale.round() as usize;
                if scale.fract() == 0. {
                    let inner = row[count];
                    assert_ne!(edge, inner);
                    assert_ne!(inner, surface);
                    for data in [row.to_vec(), row.iter().rev().copied().collect()] {
                        assert_eq!(&data[..count], vec![edge; count]);
                        assert_eq!(&data[count..2 * count], vec![inner; count]);
                        assert_eq!(data[2 * count], surface);
                    }
                }
                ctx.set_window_focused(false);
                ctx.frame(&mut out, &mut Panel);
                assert_ne!(out.snapshot().pixels[half], edge);
                ctx.set_window_maximized(true);
                ctx.frame(&mut out, &mut Panel);
                assert!(out.snapshot().pixels.iter().all(|p| *p == surface));
                ctx.set_window_maximized(false);
                ctx.set_window_focused(true);
                ctx.frame(&mut out, &mut Panel);
                assert!(out.snapshot().pixels == original);
            }
        }
    }

    #[test]
    fn window_controls_stay_together_and_respect_single_side_order_and_omissions() {
        assert_eq!(
            parse_layout("appmenu:minimize,maximize,close"),
            Some(STANDARD)
        );
        assert_eq!(
            parse_layout("close, minimize,maximize:").unwrap().left.0,
            [
                Some(Control::Close),
                Some(Control::Minimize),
                Some(Control::Maximize)
            ]
        );
        assert_eq!(parse_layout("close:minimize,maximize"), Some(STANDARD));
        assert_eq!(
            parse_layout("close, spacer, minimize:close,maximize"),
            Some(STANDARD)
        );
        assert_eq!(
            parse_layout("close:minimize").unwrap().right.0,
            [Some(Control::Minimize), Some(Control::Close), None]
        );
        assert_eq!(
            parse_layout(":close").unwrap().right.0,
            [Some(Control::Close), None, None]
        );
        assert_eq!(parse_layout("menu:icon"), None);
        assert_eq!(parse_layout("close"), None);
    }

    struct Caption;
    impl App for Caption {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            STANDARD.right.show(ui, Locale::En);
        }
    }

    #[test]
    fn caption_hover_changes_ink_and_waits_again_after_a_visible_tooltip() {
        use std::time::{Duration, Instant};

        let mut theme = crate::theme::daylight();
        theme.motion = 0.;
        let mut ctx = Context::new(theme);
        let mut out = Offscreen::new(160., 76., 2.).unwrap();
        ctx.frame(&mut out, &mut Caption);
        let start = Instant::now();
        for (name, offset) in [("Maximize", 0), ("Close", 510)] {
            let tree = ctx.accessibility();
            let rect = tree
                .nodes
                .iter()
                .find(|(_, n)| n.label() == Some(name))
                .unwrap()
                .1
                .bounds()
                .unwrap();
            let x = ((rect.x0 + rect.x1) / 2.) as f32;
            let y = ((rect.y0 + rect.y1) / 2.) as f32;
            ctx.input.pointer = Some((x, y));
            for ms in [0, 499, 500] {
                ctx.input.time = Some(start + Duration::from_millis(offset + ms));
                ctx.frame(&mut out, &mut Caption);
                let hint = ctx
                    .accessibility()
                    .nodes
                    .iter()
                    .any(|(_, n)| n.role() == cpui::accesskit::Role::Tooltip);
                assert_eq!(hint, ms == 500, "{name} at {ms} ms");
                if name == "Close" && ms == 0 {
                    let frame = out.snapshot();
                    let mid = (y * 2.) as usize * frame.width as usize + (x * 2.) as usize;
                    let row = &frame.pixels[mid - 20..mid + 20];
                    assert!(row.contains(&0xffc2373a), "missing red close background");
                    assert!(row.contains(&0xffffffff), "missing white close icon");
                }
            }
        }
    }

    #[test]
    fn maximized_caption_targets_reach_the_top_and_only_an_outer_close_reaches_the_corner() {
        struct Title(Buttons, bool);
        impl App for Title {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                ui.row()
                    .w_fill()
                    .h(52)
                    .px(12)
                    .items_center()
                    .drag_window()
                    .children(|ui| {
                        if !self.1 {
                            ui.spacer();
                        }
                        self.0.show(ui, Locale::En);
                    });
            }
        }
        for (layout, x, y, zoomed, action) in [
            (":minimize,maximize,close", 319., 0., true, "close"),
            (":minimize,maximize,close", 319., 0., false, ""),
            (":minimize,maximize,close", 264., 0., true, "restore"),
            (":minimize,maximize,close", 234., 0., true, "minimize"),
            ("close,minimize,maximize:", 0., 0., true, "close"),
            ("minimize,close,maximize:", 0., 0., true, ""),
            ("minimize,close,maximize:", 56., 0., true, "close"),
        ] {
            let buttons = parse_layout(layout).unwrap();
            let left = !buttons.left.is_empty();
            let mut app = Title(if left { buttons.left } else { buttons.right }, left);
            let mut ctx = Context::new(crate::theme::daylight());
            let mut out = Offscreen::new(320., 100., 1.).unwrap();
            ctx.set_window_maximized(zoomed);
            ctx.frame(&mut out, &mut app);
            ctx.input.pointer = Some((x, y));
            ctx.input.pressed = true;
            ctx.input.released = true;
            let frame = ctx.frame(&mut out, &mut app);
            assert_eq!(
                frame.request_close,
                action == "close",
                "{layout} ({x}, {y})"
            );
            assert_eq!(frame.minimize_window, action == "minimize");
            assert_eq!(
                frame.window_maximized,
                (action == "restore").then_some(false)
            );
            assert!(!frame.close_window);
        }
    }

    #[test]
    fn caption_buttons_request_native_window_actions_and_respect_close_handlers() {
        for (name, maximized) in [
            ("Minimize", false),
            ("Maximize", false),
            ("Restore", true),
            ("Close", false),
        ] {
            let mut ctx = Context::new(crate::theme::daylight());
            ctx.set_window_maximized(maximized);
            let mut out = Offscreen::new(140., 52., 1.).unwrap();
            ctx.frame(&mut out, &mut Caption);
            let tree = ctx.accessibility();
            let rect = tree
                .nodes
                .iter()
                .find(|(_, item)| item.label() == Some(name))
                .unwrap()
                .1
                .bounds()
                .unwrap();
            ctx.input.pointer = Some((
                ((rect.x0 + rect.x1) / 2.) as f32,
                ((rect.y0 + rect.y1) / 2.) as f32,
            ));
            ctx.input.pressed = true;
            ctx.input.released = true;
            let frame = ctx.frame(&mut out, &mut Caption);
            assert_eq!(frame.minimize_window, name == "Minimize");
            assert_eq!(
                frame.window_maximized,
                matches!(name, "Maximize" | "Restore").then_some(!maximized)
            );
            assert_eq!(frame.request_close, name == "Close");
            assert!(!frame.close_window);
        }
    }
}
