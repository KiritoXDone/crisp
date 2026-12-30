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
                    // CPUI's 24-unit close path occupies half its icon box.
                    font_size: if close { 16. } else { 14. },
                    radius: 6.,
                    foreground: theme.muted_foreground,
                    muted: if close { close_hover } else { theme.muted },
                    actions: theme.actions.map(|a| {
                        if close {
                            cpui::ActionColors {
                                ghost_hover: close_hover,
                                ..a
                            }
                        } else {
                            a
                        }
                    }),
                    ..theme
                };
                let clicked = ui.with_theme(colors, |ui| {
                    ui.button(label)
                        .icon(symbol)
                        .icon_only()
                        .ghost()
                        .hover_foreground(if close {
                            cpui::Color::hex(0xffffff)
                        } else {
                            theme.foreground
                        })
                        .tab_stop(false)
                        .tooltip(label)
                        .when(control == Control::Maximize, |b| b.maximize_button())
                        .clicked()
                });
                if clicked {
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
    fn desktop_layout_preserves_order_sides_and_intentional_omissions() {
        assert_eq!(
            parse_layout("appmenu:minimize,maximize,close"),
            Some(STANDARD)
        );
        let split = parse_layout("close, spacer, minimize:close,maximize").unwrap();
        assert_eq!(
            split.left.0,
            [Some(Control::Close), Some(Control::Minimize), None]
        );
        assert_eq!(split.right.0, [Some(Control::Maximize), None, None]);
        assert_eq!(
            parse_layout(":close").unwrap().right.0,
            [Some(Control::Close), None, None]
        );
        assert_eq!(parse_layout("menu:icon"), None);
        assert_eq!(parse_layout("close"), None);
    }

    #[test]
    fn caption_buttons_request_native_window_actions_and_respect_close_handlers() {
        struct Caption;
        impl App for Caption {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                STANDARD.right.show(ui, Locale::En);
            }
        }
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
