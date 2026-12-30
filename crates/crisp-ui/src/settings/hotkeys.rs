//! Capture only key-down events delivered to this settings window.
use super::{INSET, Locale, Message, t};
// Adapted to Crisp's scoped command registry from Winc v0.4.0 (4b1a55ec),
// winc-app/src/app/settings/{shortcuts.rs,../settings.rs} and view/settings/keys.rs.
// Copyright 2026 Chenyme and DEEIX AI, GPL-3.0-or-later.
use crate::commands::{self, Chord};
use crisp_ipc::{MAX_SHORTCUT_ALIASES, SHORTCUT_SEPARATOR};
mod edit;
mod rows;
use cpui::{IconName, Key, KeyCode, Shortcut, Ui};
use crisp_ipc::UiPreferencesDto;
use crisp_ipc::{HotkeyActionDto as Action, HotkeyBindingDto as Binding, HotkeysStateDto};

const ACTIONS: [(Action, &str, &str); 11] = [
    (Action::CaptureRegion, "区域截屏", "Capture Region"),
    (
        Action::CaptureFullDisplay,
        "全屏截屏",
        "Capture Full Display",
    ),
    (Action::ClipboardHistory, "剪贴板历史", "Clipboard History"),
    (Action::ScrollCapture, "滚动长截图", "Scroll Capture"),
    (Action::RecordRegion, "区域录屏", "Record Region"),
    (Action::QuickTranslate, "划屏翻译", "Quick Translate"),
    (Action::RecallLast, "最近截图", "Recall Last"),
    (Action::Shelf, "暂存架", "Staging Shelf"),
    (Action::Collage, "拼图", "Collage Studio"),
    (Action::Draw, "屏幕书写", "Screen drawing"),
    (Action::Settings, "设置", "Settings"),
];

pub(super) fn has_command(l: Locale, query: &str) -> bool {
    let matches = |s: &str| s.to_lowercase().contains(query);
    ACTIONS.iter().any(|&(_, zh, en)| matches(t(l, zh, en)))
        || commands::SCOPES.iter().any(|&(scope, zh, en)| {
            matches(t(l, zh, en))
                || commands::list(scope, l)
                    .iter()
                    .any(|item| matches(item.label))
        })
}

fn group(action: Action) -> &'static str {
    use Action::*;
    match action {
        CaptureRegion | CaptureFullDisplay | RecallLast | ScrollCapture => "capture",
        QuickTranslate => "translate",
        RecordRegion => "record",
        ClipboardHistory => "history",
        Shelf => "shelf",
        Collage => "collage",
        Draw => "draw",
        Settings => "app",
    }
}

fn canonical(shortcut: Shortcut) -> Option<String> {
    let m = shortcut.mods;
    let function = matches!(shortcut.key, KeyCode::Named(k) if (Key::F1..=Key::F20).contains(&k));
    if !(m.cmd || m.ctrl || m.alt || function) {
        return None;
    }
    let mut result = String::new();
    for (held, name) in [
        (
            m.cmd,
            if cfg!(target_os = "macos") {
                "Cmd+"
            } else {
                "Super+"
            },
        ),
        (
            m.ctrl,
            if cfg!(target_os = "macos") {
                "MacCtrl+"
            } else {
                "Ctrl+"
            },
        ),
        (m.alt, "Alt+"),
        (m.shift, "Shift+"),
    ] {
        if held {
            result.push_str(name);
        }
    }
    match shortcut.key {
        KeyCode::Char(c) if c.is_ascii_alphanumeric() => result.push(c.to_ascii_uppercase()),
        KeyCode::Named(k)
            if function || matches!(k, Key::Space | Key::Tab | Key::Enter | Key::Escape) =>
        {
            result.push_str(&format!("{k:?}"));
        }
        _ => return None,
    }
    Some(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Target {
    Global(Action),
    Local(&'static str, &'static str),
}

struct Row {
    target: Target,
    label: &'static str,
    note: &'static str,
    keys: Vec<Chord>,
    default: Option<Shortcut>,
    custom: bool,
}

struct KeyEdit {
    target: Target,
    keys: Vec<Chord>,
    recorded: Option<Chord>,
    invalid: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Edit(Target),
    Reset(Target),
    Remove(usize),
    Save,
    Cancel,
}

#[derive(Default)]
pub(super) struct Shortcuts {
    state: Option<HotkeysStateDto>,
    edit: Option<KeyEdit>,
    registration_error: String,
    query: String,
    recording: bool,
    recorded: Option<Chord>,
    reset_scroll: bool,
    focus_query: bool,
    reveal: bool,
}

impl Shortcuts {
    pub(super) fn receiving_keys(&self) -> bool {
        self.recording || self.edit.is_some()
    }

    pub(super) fn problem(&self) -> Option<&str> {
        (!self.registration_error.is_empty()).then_some(&self.registration_error)
    }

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
        self.registration_error = state.errors.join("\n").trim().to_owned();
        self.state = Some(state);
    }

    pub(super) fn set_query(&mut self, query: &str) {
        self.query = query.to_owned();
        self.recorded = None;
        self.reset_scroll = true;
        self.cancel();
    }

    pub(super) fn cancel(&mut self) {
        self.focus_query = self.edit.take().is_some() || self.recording;
        self.recording = false;
        self.reveal = false;
    }

    pub(super) fn search(&mut self, ui: &mut Ui<'_>, l: Locale, has_captions: bool) {
        if !ui.window_focused() && self.receiving_keys() {
            self.cancel();
        }
        let label = t(l, "搜索命令", "Search commands");
        if self.edit.is_none() && ui.input().preedit.is_empty() {
            if (self.recording || !self.query.is_empty()) && ui.take_key(Key::Escape) {
                self.set_query("");
            } else if self.recording && ui.window_focused() {
                for &stroke in &ui.input().shortcuts {
                    self.recorded = Some(Chord::next(self.recorded, stroke));
                    self.query = self.recorded.unwrap().to_string();
                    self.reset_scroll = true;
                }
            }
        }
        let width = (ui.window_size().0 - if has_captions { 504. } else { 410. }).clamp(148., 240.);
        let p = crate::palette(ui);
        let theme = crate::theme::search_style(ui, p.card_bg);
        let prompt = if self.recording {
            t(
                l,
                "按下快捷键查找对应的命令",
                "Press a shortcut to find its command",
            )
        } else {
            label
        };
        ui.row().w(width).h(28).gap(0).children(|ui| {
            let input = ui.with_theme(theme, |ui| {
                ui.text_input(&mut self.query)
                    .search_action_slot(30.)
                    .small()
                    .w_fill()
                    .icon(crate::theme::glyph(IconName::Search))
                    .when(self.recording || self.edit.is_some(), |s| s.read_only())
                    .autofocus()
                    .aria_label(label)
                    .placeholder(prompt)
                    .response()
            });
            if self.recording && self.recorded.is_some() && !ui.input().shortcuts.is_empty() {
                let end = self.query.len();
                ui.select_text(&input, end..end);
            }
            if input.changed() {
                self.recorded = None;
                self.reset_scroll = true;
                self.cancel();
            }
            if input.clicked() {
                self.cancel();
            }
            if std::mem::take(&mut self.focus_query)
                || (self.edit.is_none()
                    && !self.recording
                    && ui.shortcut_pressed(Shortcut::command('f')))
            {
                ui.focus(&input);
            }
            let mut button = ui.theme();
            button.foreground = if self.recording {
                p.accent
            } else {
                button.muted_foreground
            };
            button.control_height_sm = 22.;
            button.spacing = 0.;
            ui.with_theme(button, |ui| {
                let toggle = ui
                    .row()
                    .absolute()
                    .right(4)
                    .top(3)
                    .size(22, 22)
                    .rounded(6)
                    .when(self.recording, |r| r.bg(p.accent.alpha(0.18)))
                    .children(|ui| {
                        ui.button("")
                            .aria_label(t(l, "录制按键", "Record keys"))
                            .icon(crate::theme::glyph(IconName::Keyboard))
                            .w(22)
                            .small()
                            .ghost()
                            .clicked()
                    });
                if toggle {
                    let start = !self.recording;
                    self.cancel();
                    if start {
                        self.query.clear();
                        self.recorded = None;
                        self.reset_scroll = true;
                    }
                    self.recording = start;
                    ui.focus(&input);
                    ui.request_repaint();
                }
            });
        });
    }

    fn scheme(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        prefs: &mut UiPreferencesDto,
        message: &mut Option<Message>,
        modified: usize,
    ) {
        let p = crate::palette(ui);
        let off = prefs.controls.disable_global_shortcuts;
        let name = if off {
            t(l, "仅窗口内", "Window only")
        } else if modified > 0 {
            t(l, "自定义", "Custom")
        } else {
            t(l, "Crisp 默认", "Crisp default")
        };
        ui.row()
            .w_fill()
            .h(54)
            .pl(INSET)
            .pr(4)
            .py(8)
            .gap(6)
            .items_center()
            .rounded(10)
            .bg(p.rail_bg)
            .children(|ui| {
                let title = t(l, "键位方案", "Keymap");
                ui.column().w_fill().gap(3).children(|ui| {
                    ui.text(title);
                    let hint = if modified == 0 {
                        t(
                            l,
                            "选择快捷键方案，或在下方为单个命令设置快捷键",
                            "Choose a keymap or edit individual commands below",
                        )
                        .to_owned()
                    } else if l == Locale::ZhCn {
                        format!("已修改 {modified} 个命令的快捷键")
                    } else if modified == 1 {
                        "1 command modified".into()
                    } else {
                        format!("{modified} commands modified")
                    };
                    let problem = self.problem();
                    let color = if problem.is_some() {
                        ui.theme().danger
                    } else {
                        ui.theme().muted_foreground
                    };
                    ui.text(
                        problem
                            .and_then(|text| text.lines().next())
                            .unwrap_or(&hint),
                    )
                    .w_fill()
                    .text_size(12)
                    .truncate()
                    .text_color(color);
                });
                let mut theme = ui.theme();
                theme.foreground = theme.muted_foreground;
                theme.font_size_sm = 13.;
                let trigger = ui.with_theme(theme, |ui| {
                    ui.button(name)
                        .icon_end(IconName::ChevronUpDown)
                        .aria_label(title)
                        .small()
                        .ghost()
                        .response()
                });
                ui.dropdown_menu(&trigger)
                    .align(cpui::Align::End)
                    .children(|ui| {
                        let mode = if off {
                            t(l, "启用全局快捷键", "Enable global shortcuts")
                        } else {
                            t(l, "仅使用窗口快捷键", "Use window shortcuts only")
                        };
                        if ui.menu_item(mode).clicked() {
                            prefs.controls.disable_global_shortcuts = !off;
                            *message = Some(Message::UpdateUiPreferences(prefs.clone()));
                        }
                        ui.menu_separator();
                        if ui
                            .menu_item(t(l, "恢复全局快捷键", "Reset global shortcuts"))
                            .clicked()
                        {
                            *message = Some(Message::HotkeysUpdate(Vec::new()));
                        }
                        if ui
                            .menu_item(t(l, "恢复窗口快捷键", "Reset window shortcuts"))
                            .disabled(prefs.controls.shortcuts.is_empty())
                            .clicked()
                        {
                            prefs.controls.shortcuts.clear();
                            *message = Some(Message::UpdateUiPreferences(prefs.clone()));
                        }
                    });
            });
    }

    fn rows(&self, prefs: &UiPreferencesDto, l: Locale) -> Vec<Row> {
        let Some(state) = &self.state else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for ((action, zh, en), binding) in ACTIONS.into_iter().zip(&state.bindings) {
            let keys: Vec<_> = binding
                .shortcut
                .as_deref()
                .into_iter()
                .flat_map(|text| text.split(SHORTCUT_SEPARATOR))
                .filter_map(commands::global_key)
                .map(|key| Chord(key, None))
                .collect();
            let default = action
                .default_letter()
                .map(|c| Shortcut::command(c.to_ascii_lowercase()).alt());
            let disabled = prefs.controls.disable_global_shortcuts
                || action.requires_capture() && prefs.controls.disable_capture;
            rows.push(Row {
                target: Target::Global(action),
                label: t(l, zh, en),
                note: if disabled {
                    t(l, "已停用", "Disabled")
                } else {
                    ""
                },
                custom: !keys.iter().copied().eq(default.map(|k| Chord(k, None))),
                keys,
                default,
            });
        }
        for &(scope, ..) in commands::SCOPES {
            for item in commands::list(scope, l) {
                let note = match scope {
                    "capture"
                        if item.id.starts_with("scroll-") || item.id.starts_with("record-") =>
                    {
                        t(l, "选区控制栏", "Selection controls")
                    }
                    "capture" => t(l, "编辑区", "Editor"),
                    "history" => t(l, "历史窗口", "History"),
                    "pin" if matches!(item.id, "file-path" | "reveal") => {
                        t(l, "文件贴图", "File pin")
                    }
                    "record" => t(l, "控制栏", "Controls"),
                    _ => t(l, "窗口内", "Window"),
                };
                rows.push(Row {
                    target: Target::Local(scope, item.id),
                    label: item.label,
                    note,
                    keys: commands::bindings(&prefs.controls, scope, item.id, item.default)
                        .collect(),
                    default: item.default,
                    custom: prefs
                        .controls
                        .shortcuts
                        .iter()
                        .any(|(name, _)| name.split_once('.') == Some((scope, item.id))),
                });
            }
        }
        rows
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        prefs: &mut UiPreferencesDto,
        message: &mut Option<Message>,
    ) {
        let rows = self.rows(prefs, l);
        let mut action = self.capture(ui);
        let modified = rows.iter().filter(|r| r.custom).count();
        // KeysLayout::header is outside KeysLayout::list. Keep both the
        // scheme and the gap below it fixed when the command list scrolls.
        ui.column()
            .w_fill()
            .pt(4)
            .px(20)
            .pb(16)
            .gap(0)
            .children(|ui| {
                self.scheme(ui, l, prefs, message, modified);
            });
        if message.is_some() {
            self.cancel();
            action = None;
        }
        let query = self.query.trim().to_lowercase();
        let mut inside = false;
        let ((), scroll) = ui
            .scroll()
            .fill()
            .px(20)
            .pb(super::SCROLL_BOTTOM)
            .gap(0)
            .children_with_response(|ui| {
                if self.state.is_none() {
                    super::description(ui, t(l, "正在读取快捷键…", "Loading shortcuts…"));
                    return;
                }
                let mut found = false;
                let mut revealed = false;
                for &(scope, zh, en) in commands::SCOPES {
                    let title = t(l, zh, en);
                    let all = query.is_empty() || title.to_lowercase().contains(&query);
                    let mut shown = rows
                        .iter()
                        .filter(|row| {
                            row.target.group() == scope
                                && match self.recorded {
                                    Some(exact) => row.keys.contains(&exact),
                                    None => {
                                        all || row.label.to_lowercase().contains(&query)
                                            || row.keys.iter().any(|key| {
                                                key.to_string().to_lowercase().contains(&query)
                                            })
                                    }
                                }
                        })
                        .peekable();
                    if shown.peek().is_none() {
                        continue;
                    }
                    if found {
                        super::group_title(ui, title);
                    } else {
                        let dim = crate::palette(ui).dim;
                        ui.row().w_fill().h(26).pl(INSET).pt(3).children(|ui| {
                            ui.text(title).text_size(12).text_color(dim);
                        });
                    }
                    found = true;
                    ui.key(scope, |ui| {
                        super::row_group(ui).children(|ui| {
                            for (index, row) in shown.enumerate() {
                                ui.key(row.target, |ui| {
                                    let edit =
                                        self.edit.as_ref().filter(|edit| edit.target == row.target);
                                    let (part, response, expanded) =
                                        rows::draw(ui, l, row, index, edit, &rows);
                                    if edit.is_some() {
                                        inside |= response.hovered() || response.pressed();
                                        if self.reveal {
                                            ui.scroll_into_view(&response);
                                            revealed = expanded;
                                        }
                                    }
                                    if part.is_some() {
                                        action = part;
                                    }
                                });
                            }
                        })
                    });
                }
                if revealed {
                    self.reveal = false;
                }
                if !found {
                    ui.row()
                        .w_fill()
                        .h(34)
                        .pl(INSET)
                        .items_center()
                        .children(|ui| {
                            ui.text(if self.recorded.is_some() {
                                t(l, "无命令使用此快捷键", "No command uses this shortcut")
                            } else {
                                t(l, "无匹配的命令", "No matching commands")
                            });
                        });
                }
            });
        if std::mem::take(&mut self.reset_scroll) {
            ui.set_scroll_offset(&scroll, 0.);
        }
        if ui.input().pressed && !inside && self.edit.is_some() && action.is_none() {
            self.cancel();
            self.focus_query = false;
            ui.request_repaint();
        }
        if let Some(part) = action {
            self.handle(ui, part, &rows, prefs, message);
            ui.request_repaint();
        }
    }
}

impl Target {
    fn group(self) -> &'static str {
        match self {
            Self::Global(action) => group(action),
            Self::Local("capture", id) if id.starts_with("record-") => "record",
            Self::Local(scope, _) => scope,
        }
    }
}
