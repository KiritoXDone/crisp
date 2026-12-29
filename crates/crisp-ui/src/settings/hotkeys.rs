//! Capture only key-down events delivered to this settings window.
use super::{Locale, Message, card, t};
use cpui::{IconName, Key, KeyCode, Shortcut, Ui};
use crisp_ipc::{HotkeyActionDto as Action, HotkeyBindingDto as Binding, HotkeysStateDto};

const ACTIONS: [(Action, &str, &str, Option<char>); 6] = [
    (
        Action::CaptureRegion,
        "区域截屏",
        "Capture Region",
        Some('A'),
    ),
    (
        Action::CaptureFullDisplay,
        "全屏截屏",
        "Capture Full Display",
        Some('S'),
    ),
    (
        Action::ClipboardHistory,
        "剪贴板历史",
        "Clipboard History",
        Some('V'),
    ),
    (Action::ScrollCapture, "滚动长截图", "Scroll Capture", None),
    (Action::RecordRegion, "区域录屏", "Record Region", None),
    (Action::QuickTranslate, "划屏翻译", "Quick Translate", None),
];

fn canonical(shortcut: Shortcut) -> Option<String> {
    let m = shortcut.mods;
    let function = matches!(shortcut.key, KeyCode::Named(k) if (Key::F1..=Key::F12).contains(&k));
    if !(m.cmd || m.ctrl || m.alt || function) {
        return None;
    }
    let mut result = String::new();
    for (held, name) in [
        (m.cmd, "Cmd+"),
        (m.ctrl, "Ctrl+"),
        (m.alt, "Alt+"),
        (m.shift, "Shift+"),
    ] {
        if held {
            result.push_str(name);
        }
    }
    match shortcut.key {
        KeyCode::Char(c) if c.is_ascii_alphanumeric() => result.push(c.to_ascii_uppercase()),
        KeyCode::Named(k) if function || matches!(k, Key::Space | Key::Tab | Key::Enter) => {
            result.push_str(&format!("{k:?}"));
        }
        _ => return None,
    }
    Some(result)
}

fn badge(value: &str) -> String {
    if !cfg!(target_os = "macos") {
        return value.into();
    }
    value
        .split('+')
        .map(|s| match s {
            "Cmd" => "⌘",
            "Ctrl" => "⌃",
            "Alt" => "⌥",
            "Shift" => "⇧",
            _ => s,
        })
        .collect()
}

#[derive(Default)]
pub(super) struct Shortcuts {
    state: Option<HotkeysStateDto>,
    recording: Option<Action>,
    invalid: bool,
}

impl Shortcuts {
    pub(super) fn apply(&mut self, mut state: HotkeysStateDto) {
        // Older agents may only send the three bound actions. Always send
        // a complete list on update, including explicit unbound entries.
        state.bindings = ACTIONS
            .map(|(action, ..)| Binding {
                action,
                shortcut: state
                    .bindings
                    .iter()
                    .find(|b| b.action == action)
                    .and_then(|b| b.shortcut.clone()),
            })
            .into();
        self.state = Some(state);
    }

    pub(super) fn cancel(&mut self) {
        self.recording = None;
        self.invalid = false;
    }

    fn capture(&mut self, ui: &mut Ui<'_>) -> Option<(Action, String)> {
        let action = self.recording?;
        if !ui.window_focused() || ui.take_key(Key::Escape) {
            self.cancel();
            return None;
        }
        let shortcut = ui.input().shortcuts.first().copied()?;
        if let KeyCode::Named(key) = shortcut.key {
            ui.take_key(key);
        }
        let key = canonical(shortcut);
        self.invalid = key.is_none();
        Some((action, key?))
    }

    pub(super) fn show(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        let captured = self.capture(ui);
        let mut change = captured.map(|(a, key)| (a, Some(key)));
        let mut reset = false;
        card(ui, |ui| {
            ui.row().w_fill().items_center().children(|ui| {
                ui.text(t(l, "全局快捷键", "Global Shortcuts"))
                    .w_fill()
                    .font_semibold();
                reset = ui
                    .button(t(l, "恢复默认", "Reset defaults"))
                    .small()
                    .icon(IconName::Refresh)
                    .disabled(self.state.is_none())
                    .clicked();
            });
            let Some(state) = &self.state else {
                ui.text(t(l, "正在读取快捷键…", "Loading shortcuts…"))
                    .muted();
                return;
            };
            let danger = ui.theme().danger;
            for error in state.errors.iter().filter(|e| !e.is_empty()) {
                ui.text(error).text_sm().text_color(danger).w_fill();
            }
            if self.invalid {
                ui.text(t(
                    l,
                    "请用 Cmd、Ctrl 或 Alt 搭配按键，或按 F1–F12",
                    "Use Cmd, Ctrl or Alt with a key, or press F1–F12",
                ))
                .text_sm()
                .text_color(danger)
                .w_fill();
            }
            for ((action, zh, en, _), binding) in ACTIONS.into_iter().zip(&state.bindings) {
                let label = t(l, zh, en);
                let active = self.recording == Some(action);
                let value = if active {
                    t(l, "请按下快捷键… (Esc 取消)", "Press keys… (Esc to cancel)").into()
                } else {
                    binding
                        .shortcut
                        .as_deref()
                        .map(badge)
                        .unwrap_or_else(|| t(l, "未设置", "Unbound").into())
                };
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    ui.text(label).w_fill().truncate();
                    if ui
                        .button(value)
                        .small()
                        .when(active, |b| b.primary())
                        .aria_label(format!("{} {label}", t(l, "录制", "Record shortcut for")))
                        .clicked()
                    {
                        self.recording = (!active).then_some(action);
                        self.invalid = false;
                        ui.focus_window();
                    }
                    if crate::icon_button(
                        ui,
                        IconName::Close,
                        &format!("{} {label}", t(l, "清除", "Clear")),
                        false,
                        binding.shortcut.is_none(),
                    ) {
                        change = Some((action, None));
                    }
                });
            }
        });
        if let Some(state) = &mut self.state {
            if reset {
                state.bindings = ACTIONS
                    .map(|(action, _, _, key)| Binding {
                        action,
                        shortcut: key.and_then(|k| canonical(Shortcut::command(k).alt())),
                    })
                    .into();
            } else if let Some((action, shortcut)) = change {
                if let Some(binding) = state.bindings.iter_mut().find(|b| b.action == action) {
                    binding.shortcut = shortcut;
                }
            } else {
                return;
            }
            *message = Some(Message::HotkeysUpdate(state.bindings.clone()));
            self.cancel();
        }
    }
}
