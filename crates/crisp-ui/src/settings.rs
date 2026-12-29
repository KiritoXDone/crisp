//! Platform probes are read-only. Never infer a permission or a sync connection.
use crate::theme;
pub(crate) use crate::theme::appearance;
use crate::{
    editor::{TOOLS, Tool, quick_actions},
    i18n::{self, Locale, SettingsSection, t},
};
use cpui::{IconName, Options, Shortcut, Ui};
use crisp_core::{Availability, PlatformCapabilities};
use crisp_ipc::{
    ActionRuleDto, MAX_HIDDEN_TOOLS, Message, SettingsRequest, SettingsResponse,
    SyncControlRequest as SyncRequest, SyncControlResponse as SyncReply, SyncRoutePeerDto,
    TranslationSettingsDto, UiLanguageDto, UiPreferencesDto, UiThemeDto,
};
use crisp_platform::{Native, PermissionPane, Platform, open_permission_settings};
use std::{io, time::Duration};

#[derive(Default)]
pub(crate) struct ScreenPermission {
    lost_focus: bool,
    notice: Option<&'static str>,
}

impl ScreenPermission {
    // Both views already have a fresh snapshot when opened. Recheck once when
    // returning from System Settings, without polling on every frame.
    pub(crate) fn refresh(&mut self, focused: bool, caps: &mut PlatformCapabilities) {
        if focused && self.lost_focus {
            *caps = Native.capabilities();
            self.notice = None;
        }
        self.lost_focus = !focused;
    }

    pub(crate) fn show(&mut self, ui: &mut Ui<'_>, access: Availability, label: &str) {
        if access != Availability::NeedsPermission {
            return;
        }
        if ui.button(label).small().clicked() {
            self.notice = Some(permission_notice(
                crate::locale(ui),
                open_permission_settings(PermissionPane::ScreenRecording),
            ));
        }
        if let Some(notice) = self.notice {
            ui.text(notice).muted().w_fill();
        }
    }
}

fn permission_notice(l: Locale, result: io::Result<()>) -> &'static str {
    match result {
        Ok(()) => t(
            l,
            "请在系统设置中授权 Crisp，然后返回。",
            "Allow Crisp in System Settings, then return here.",
        ),
        Err(e) if e.kind() == io::ErrorKind::Unsupported => t(
            l,
            "当前平台不支持打开隐私设置。",
            "Opening privacy settings is unsupported on this platform.",
        ),
        Err(_) => t(
            l,
            "无法打开系统设置，请手动检查权限。",
            "Could not open System Settings. Check permissions manually.",
        ),
    }
}

fn card<R>(ui: &mut Ui<'_>, content: impl FnOnce(&mut Ui<'_>) -> R) -> R {
    ui.column()
        .w_fill()
        .p(14)
        .gap(10)
        .bg_surface()
        .bordered()
        .rounded_lg()
        .children(content)
}

const SECTIONS: [(SettingsSection, IconName); 6] = [
    (SettingsSection::Appearance, IconName::Palette),
    (SettingsSection::Shortcuts, IconName::Keyboard),
    (SettingsSection::Translation, IconName::Globe),
    (SettingsSection::Rules, IconName::ListOrdered),
    (SettingsSection::Sync, IconName::Sync),
    (SettingsSection::Permissions, IconName::ShieldCheck),
];

fn title(l: Locale, section: SettingsSection) -> &'static str {
    match section {
        SettingsSection::Appearance => t(l, "外观与语言", "Appearance & Language"),
        SettingsSection::Sync => t(l, "设备同步", "LAN & Tailscale Sync"),
        SettingsSection::Permissions => t(l, "权限与诊断", "Permissions & Diagnostics"),
        _ => i18n::section_name(l, section),
    }
}

mod hotkeys;
mod sync;

pub struct SettingsView {
    section: SettingsSection,
    hotkeys: hotkeys::Shortcuts,
    translation: TranslationDraft,
    translation_error: Option<String>,
    pub(crate) translation_request: Option<u64>,
    translation_lines: String,
    pub preferences: UiPreferencesDto,
    pub(crate) session_only: bool,
    pub capabilities: PlatformCapabilities,
    permission: ScreenPermission,
    pub warm_idle: Duration,
    pub rules: Vec<ActionRuleDto>,
    pub status: Option<SyncReply>,
    /// Latest non-secret status or configuration returned by the vision worker.
    pub translation_info: Option<String>,
    pub peers: Vec<SyncRoutePeerDto>,
    sync_panel: sync::Panel,
    pub notice: String,
}

impl SettingsView {
    pub fn new(capabilities: PlatformCapabilities, warm_idle: Duration) -> Self {
        Self {
            section: SettingsSection::Appearance,
            hotkeys: Default::default(),
            translation: TranslationDraft::default(),
            translation_error: None,
            translation_request: None,
            translation_lines: String::new(),
            preferences: UiPreferencesDto::default(),
            session_only: false,
            capabilities,
            permission: ScreenPermission::default(),
            warm_idle,
            rules: vec![],
            status: None,
            translation_info: None,
            peers: vec![],
            sync_panel: sync::Panel::default(),
            notice: String::new(),
        }
    }

    pub fn options() -> Options {
        Options::new("Crisp settings")
            .size(780, 580)
            .min_size(640, 460)
            .integrated_title_bar(true)
            .centered()
    }

    pub fn matrix(&self) -> [(&'static str, Availability); 6] {
        let c = self.capabilities;
        [
            ("Screen capture", c.screen_capture),
            ("Full-screen overlays", c.fullscreen_overlay),
            ("Clipboard monitoring", c.clipboard_monitor),
            ("Global shortcuts", c.global_hotkeys),
            ("Smart terminal paste", c.smart_terminal_paste),
            ("Offline OCR", c.offline_ocr),
        ]
    }

    pub(crate) fn translation_id(&mut self) -> u64 {
        let id = crate::history_view::HistoryView::next_id();
        self.translation_request = Some(id);
        id
    }

    fn safe_status(&self, text: String) -> String {
        if credential_like(&text) {
            t(
                i18n::resolve_locale(self.preferences.language),
                "状态包含疑似凭据，已隐藏",
                "Status hidden because it may contain credentials",
            )
            .into()
        } else {
            text
        }
    }

    pub fn handle(&mut self, message: Message) {
        match message {
            Message::HotkeysState(state) => self.hotkeys.apply(state),
            Message::UiPreferencesState(prefs) => self.preferences = prefs,
            Message::TranslationInfo(info) => {
                let info = self.safe_status(info);
                if self.translation_error.take().as_ref() == Some(&self.notice) {
                    self.notice.clear();
                }
                self.translation_lines = status_lines(&info);
                self.translation_info = Some(info);
            }
            Message::TranslationError(error) => {
                let error = self.safe_status(error);
                self.translation_error = Some(error.clone());
                self.notice = error;
            }
            Message::SettingsResponse(SettingsResponse::ActionRules(rules)) => self.rules = rules,
            Message::SyncControlResponse(reply) => self.handle_sync(reply),
            Message::SettingsResponse(SettingsResponse::Ack(text)) => self.notice = text,
            Message::Error(code) => {
                self.notice = format!(
                    "{} ({code:?})",
                    t(
                        i18n::resolve_locale(self.preferences.language),
                        "请求失败",
                        "Request failed"
                    )
                )
            }
            _ => {}
        }
    }

    pub fn set_theme(&mut self, theme: UiThemeDto) -> Message {
        self.preferences.theme = theme;
        Message::UpdateUiPreferences(self.preferences.clone())
    }

    pub fn set_language(&mut self, language: UiLanguageDto) -> Message {
        self.preferences.language = language;
        Message::UpdateUiPreferences(self.preferences.clone())
    }

    pub fn toggle_tool(&mut self, tool: Tool) -> Option<Message> {
        if tool == Tool::Select {
            return None;
        }
        let visible = tool.visible(&self.preferences);
        let mut entries = self.preferences.hidden_tools.clone();
        entries.retain(|entry| {
            !entry.eq_ignore_ascii_case(tool.label())
                && !tool
                    .extended_id()
                    .is_some_and(|id| entry.eq_ignore_ascii_case(id))
        });
        match tool.extended_id() {
            Some(id) if !visible => entries.push(id.into()),
            None if visible => entries.push(tool.label().to_ascii_lowercase()),
            _ => {}
        }
        self.toolbar_preferences(entries)
    }

    fn toolbar_preferences(&mut self, entries: Vec<String>) -> Option<Message> {
        if entries.len() > MAX_HIDDEN_TOOLS {
            self.notice = t(
                i18n::resolve_locale(self.preferences.language),
                "已达工具栏设置上限",
                "Toolbar preference limit reached",
            )
            .into();
            return None;
        }
        if self.preferences.hidden_tools == entries {
            return None;
        }
        self.preferences.hidden_tools = entries;
        Some(Message::UpdateUiPreferences(self.preferences.clone()))
    }

    pub fn show(&mut self, ui: &mut Ui<'_>) -> Option<Message> {
        self.permission
            .refresh(ui.window_focused(), &mut self.capabilities);
        theme::apply_theme(ui, self.preferences.theme);
        let l = i18n::apply_language(ui, self.preferences.language);
        let palette = theme::palette_for(self.preferences.theme, ui.theme().is_dark());
        let bar = ui.title_bar_insets();
        let mut message = None;
        ui.column().fill().gap(0).children(|ui| {
            ui.row().fill().gap(0).children(|ui| {
                let before = self.section;
                ui.column()
                    .w(184)
                    .h_fill()
                    .bg(palette.rail_bg)
                    .gap(2)
                    .px(8)
                    .pb(16)
                    .children(|ui| {
                        ui.column()
                            .w_fill()
                            .pt(bar.height.max(12.))
                            .drag_window()
                            .children(|ui| {
                                theme::panel_header(
                                    ui,
                                    IconName::Settings,
                                    t(l, "设置", "Settings"),
                                    "",
                                    |_| {},
                                )
                            });
                        for (section, icon) in SECTIONS {
                            let name = match section {
                                SettingsSection::Appearance => t(l, "外观与语言", "Appearance"),
                                SettingsSection::Translation => t(l, "翻译源", "Translation"),
                                SettingsSection::Permissions => t(l, "权限与诊断", "Permissions"),
                                _ => i18n::section_name(l, section),
                            };
                            ui.sidebar_item(&mut self.section, section, name)
                                .icon(icon)
                                .tooltip(title(l, section));
                        }
                        if self.section != SettingsSection::Permissions {
                            ui.spacer();
                            self.permission.show(
                                ui,
                                self.capabilities.screen_capture,
                                t(l, "打开隐私设置", "Open Privacy Settings"),
                            );
                        }
                    });
                ui.column()
                    .w(1)
                    .h_fill()
                    .bg(palette.hairline)
                    .children(|_| {});
                if before != self.section {
                    self.hotkeys.cancel();
                    message = match self.section {
                        SettingsSection::Translation => Some(Message::TranslationStatus),
                        SettingsSection::Shortcuts => Some(Message::HotkeysRequest),
                        _ => None,
                    };
                }
                let section = self.section;
                ui.column().fill().gap(0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .min_h(bar.height.max(52.))
                        .pl(18)
                        .pr(bar.right.max(18.))
                        .items_center()
                        .drag_window()
                        .children(|ui| {
                            ui.heading(title(l, section));
                        });
                    ui.key(section as u8, |ui| {
                        ui.scroll()
                            .fill()
                            .px(18)
                            .pb(18)
                            .gap(12)
                            .children(|ui| match section {
                                SettingsSection::Appearance => self.appearance(ui, l, &mut message),
                                SettingsSection::Shortcuts => {
                                    self.hotkeys.show(ui, l, &mut message);
                                    self.toolbar(ui, l, &mut message);
                                    shortcuts(ui, l);
                                }
                                SettingsSection::Translation => {
                                    self.translation(ui, l, &mut message)
                                }
                                SettingsSection::Rules => self.rules(ui, l, &mut message),
                                SettingsSection::Sync => self.sync(ui, l, &mut message),
                                SettingsSection::Permissions => self.permissions(ui, l),
                            });
                    });
                });
            });
            let idle = format!(
                "{} · {} s",
                t(l, "热待机", "Warm idle"),
                self.warm_idle.as_secs_f32()
            );
            let notice = if !self.notice.is_empty() {
                &self.notice
            } else if self.session_only {
                t(
                    l,
                    "外观更改仅在当前会话有效",
                    "Appearance changes apply to this session only",
                )
            } else {
                title(l, self.section)
            };
            theme::status_bar(ui, palette, &[notice], &[&idle]);
        });
        message
    }

    fn appearance(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        card(ui, |ui| {
            ui.text(t(l, "主题", "Theme")).font_semibold();
            let colors = ui.theme();
            ui.flow().w_fill().gap(6).children(|ui| {
                for preset in [
                    UiThemeDto::System,
                    UiThemeDto::Light,
                    UiThemeDto::Dark,
                    UiThemeDto::RicePaper,
                    UiThemeDto::DistantHills,
                ] {
                    let selected = self.preferences.theme == preset;
                    let (button, tile) = ui
                        .row()
                        .items_center()
                        .gap(2)
                        .pl(7)
                        .pr(2)
                        .py(3)
                        .rounded_md()
                        .border(
                            1,
                            if selected {
                                colors.accent
                            } else {
                                colors.border
                            },
                        )
                        .when(selected, |r| r.bg(colors.selection))
                        .hover(|s| s.border(1, colors.accent))
                        .children_with_response(|ui| {
                            ui.column()
                                .w(16)
                                .h(16)
                                .rounded_full()
                                .border(1, colors.border_strong)
                                .bg(theme::palette_for(preset, colors.is_dark()).swatch)
                                .children(|_| {});
                            ui.button(i18n::theme_name(l, preset))
                                .small()
                                .ghost()
                                .clicked()
                        });
                    if (button || tile.clicked()) && !selected {
                        *message = Some(self.set_theme(preset));
                    }
                }
            });
            ui.separator();
            ui.row().w_fill().items_center().gap(6).children(|ui| {
                let label = t(l, "界面语言", "Language");
                ui.text(label).w_fill();
                let mut language = self.preferences.language;
                if ui
                    .segmented(&mut language)
                    .aria_label(label)
                    .small()
                    .children(|group| {
                        group.item(UiLanguageDto::System, t(l, "跟随系统", "System"));
                        group.item(UiLanguageDto::ZhCn, "简体中文");
                        group.item(UiLanguageDto::En, "English");
                    })
                {
                    *message = Some(self.set_language(language));
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        card(ui, |ui| {
            let actions = quick_actions(l);
            ui.row().w_fill().items_center().children(|ui| {
                ui.text(t(l, "编辑器工具栏", "Editor toolbar"))
                    .w_fill()
                    .font_semibold();
                if ui
                    .button(t(l, "重置工具栏", "Reset toolbar"))
                    .small()
                    .icon(IconName::Refresh)
                    .clicked()
                {
                    let mut entries = self.preferences.hidden_tools.clone();
                    entries.retain(|entry| {
                        !actions.iter().any(|(id, _)| entry == id)
                            && !TOOLS.iter().any(|(tool, label)| {
                                entry.eq_ignore_ascii_case(label)
                                    || tool
                                        .extended_id()
                                        .is_some_and(|id| entry.eq_ignore_ascii_case(id))
                            })
                    });
                    *message = self.toolbar_preferences(entries);
                }
            });
            for (extended, title) in [
                (false, t(l, "核心标注工具", "Core annotation tools")),
                (true, t(l, "扩展标注工具", "Extended annotation tools")),
            ] {
                ui.text(title).text_sm().muted();
                ui.grid_cols(2).w_fill().gap(6).children(|ui| {
                    for (tool, _) in TOOLS {
                        if tool.extended_id().is_some() != extended {
                            continue;
                        }
                        let mut visible = tool.visible(&self.preferences);
                        if ui
                            .switch(&mut visible, i18n::tool_label(l, tool))
                            .tooltip(tool.shortcut().to_ascii_uppercase())
                            .disabled(tool == Tool::Select)
                            .changed()
                        {
                            *message = self.toggle_tool(tool);
                        }
                    }
                });
            }
            ui.text(t(l, "快捷动作按钮", "Extended quick actions"))
                .text_sm()
                .muted();
            ui.grid_cols(2).w_fill().gap(6).children(|ui| {
                for (id, label) in actions {
                    let mut pinned = self
                        .preferences
                        .hidden_tools
                        .iter()
                        .any(|entry| entry == id);
                    if ui.switch(&mut pinned, label).changed() {
                        let mut entries = self.preferences.hidden_tools.clone();
                        entries.retain(|entry| entry != id);
                        if pinned {
                            entries.push(id.into());
                        }
                        *message = self.toolbar_preferences(entries);
                    }
                }
            });
            ui.text(t(
                l,
                "这些动作始终可从 ⋯ 菜单使用。",
                "These actions are always available in the ⋯ menu.",
            ))
            .text_sm()
            .muted()
            .w_fill();
        });
    }

    fn rules(&self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        if ui
            .button(t(l, "加载规则", "Load rules"))
            .icon(IconName::Refresh)
            .small()
            .clicked()
        {
            *message = Some(Message::SettingsRequest(SettingsRequest::ListActionRules));
        }
        for rule in &self.rules {
            card(ui, |ui| {
                ui.row().w_fill().items_center().children(|ui| {
                    ui.text(&rule.id).font_semibold().truncate().w_fill();
                    enabled_badge(ui, l, rule.enabled);
                });
                detail(ui, t(l, "触发条件", "Trigger"), &rule.trigger);
                detail(ui, t(l, "匹配模式", "Pattern"), &rule.match_pattern);
                detail(ui, t(l, "执行操作", "Action"), &rule.action);
            });
        }
    }

    fn permissions(&mut self, ui: &mut Ui<'_>, l: Locale) {
        card(ui, |ui| {
            for ((en, access), zh) in self.matrix().into_iter().zip([
                "屏幕截取",
                "全屏覆盖层",
                "剪贴板监听",
                "全局快捷键",
                "智能终端粘贴",
                "离线文字识别",
            ]) {
                ui.row().w_fill().items_center().children(|ui| {
                    ui.text(t(l, zh, en)).w_fill();
                    ui.badge(i18n::availability_label(l, access))
                        .when(access == Availability::Available, |b| b.success())
                        .when(access == Availability::NeedsPermission, |b| b.warning());
                });
            }
            ui.separator();
            for (pane, label) in [
                (
                    PermissionPane::ScreenRecording,
                    t(l, "打开录屏设置", "Open Screen Recording Settings"),
                ),
                (
                    PermissionPane::Accessibility,
                    t(l, "打开辅助功能设置", "Open Accessibility Settings"),
                ),
            ] {
                if ui
                    .button(label)
                    .icon(IconName::ExternalLink)
                    .small()
                    .clicked()
                {
                    self.notice = permission_notice(l, open_permission_settings(pane)).into();
                }
            }
        });
        card(ui, |ui| {
            ui.text(format_args!(
                "{} · {} s",
                t(
                    l,
                    "最后一个窗口关闭后保持热待机",
                    "Warm idle after the last window closes"
                ),
                self.warm_idle.as_secs_f32()
            ))
            .w_fill();
        });
    }

    pub(crate) fn invalid_translation(&mut self, error: &str) {
        // A preceding refresh is stale even though validation sent no IPC.
        self.translation_request = None;
        self.translation_error = Some(error.into());
        self.notice = error.into();
    }

    fn translation(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        if let Some(error) = &self.translation_error {
            ui.alert(error).danger().icon(IconName::Warning);
        }
        card(ui, |ui| {
            ui.row().w_fill().items_center().children(|ui| {
                ui.text(t(l, "翻译服务状态", "Provider status"))
                    .w_fill()
                    .font_semibold();
                if ui
                    .button(t(l, "刷新", "Refresh"))
                    .icon(IconName::Refresh)
                    .small()
                    .clicked()
                {
                    *message = Some(Message::TranslationStatus);
                }
            });
            if self.translation_info.is_some() {
                ui.scroll()
                    .w_fill()
                    .h(88)
                    .bg_muted()
                    .rounded_md()
                    .p(6)
                    .children(|ui| {
                        ui.text(&self.translation_lines)
                            .w_fill()
                            .text_sm()
                            .selectable();
                    });
            } else {
                ui.text(t(l, "尚未收到状态", "No status received"))
                    .muted()
                    .text_sm();
            }
        });
        card(ui, |ui| {
            if let Some(request) = self.translation.form(ui, l) {
                match request {
                    Ok(settings) => {
                        *message = Some(Message::TranslationConfig(settings));
                        self.translation_error = None;
                        self.notice.clear();
                    }
                    Err(error) => {
                        self.invalid_translation(error);
                        *message = None;
                    }
                }
            }
        });
    }
}

fn detail(ui: &mut Ui<'_>, name: &str, value: &str) {
    ui.row().w_fill().gap(8).children(|ui| {
        ui.text(name).w(90).muted().text_sm();
        ui.text(value).w_fill().text_sm().selectable();
    });
}

fn enabled_badge(ui: &mut Ui<'_>, l: Locale, on: bool) {
    let text = if on {
        t(l, "已启用", "Enabled")
    } else {
        t(l, "已停用", "Disabled")
    };
    ui.badge(text).when(on, |b| b.success());
}

fn shortcuts(ui: &mut Ui<'_>, l: Locale) {
    for (title, rows) in [
        (
            t(l, "启动器与历史记录", "Launcher & history"),
            &[
                (
                    t(l, "启动器 · 最近截屏", "Launcher · Recall last"),
                    Shortcut::command('r').shift().to_string(),
                ),
                (
                    t(l, "启动器 · 暂存架", "Launcher · Staging shelf"),
                    Shortcut::command('l').shift().to_string(),
                ),
                (t(l, "粘贴", "Paste"), "Enter".into()),
                (t(l, "粘贴纯文本", "Paste plain text"), "Shift+Enter".into()),
            ][..],
        ),
        (
            t(l, "编辑器", "Editor"),
            &[
                (t(l, "复制图片", "Copy image"), "Enter".into()),
                (t(l, "撤销", "Undo"), Shortcut::command('z').to_string()),
                (
                    t(l, "屏幕翻译", "Translate screen"),
                    Shortcut::new('c').alt().to_string(),
                ),
                (t(l, "取消", "Cancel"), "Esc".into()),
            ][..],
        ),
    ] {
        card(ui, |ui| {
            ui.text(title).font_semibold();
            for (name, key) in rows {
                ui.row().w_fill().items_center().children(|ui| {
                    ui.text(name).w_fill();
                    theme::keycap(ui, key);
                });
            }
        });
    }
}

// Format worker JSON for display only. Never turn effective settings (which may
// include environment overrides) back into a configuration patch. Leave quoted
// paths, escapes, the language pair and unknown non-JSON responses intact.
fn status_lines(raw: &str) -> String {
    let value = raw.trim();
    if !value.starts_with('{') || !value.ends_with('}') || value == "{}" {
        return raw.into();
    }
    let mut lines = String::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut array = false;
    for c in value.chars() {
        if quoted {
            if c != '"' || escaped {
                lines.push(c);
            }
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = false;
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            '{' if depth < 2 => {
                if depth > 0 {
                    lines.push_str("\n    ");
                }
                depth += 1;
            }
            '}' if depth > 0 => depth -= 1,
            ',' if array => lines.push_str(", "),
            ',' => lines.push_str(if depth == 2 { "\n    " } else { "\n" }),
            ':' => lines.push_str("  ·  "),
            '[' if !array => array = true,
            ']' if array => array = false,
            '[' | ']' => return raw.into(),
            '{' | '}' => return raw.into(),
            _ if !c.is_whitespace() => lines.push(c),
            _ => {}
        }
    }
    if quoted || array || depth != 0 {
        raw.into()
    } else {
        lines
    }
}

// Check the raw input as well as status/error text. Paths, JSON values
// and URLs can all contain tokens. A key reference is safe, its value is not.
fn credential_like(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("bearer ") || lower.contains("basic ") || lower.contains("ya29.") {
        return true;
    }
    for (i, c) in lower.match_indices(['=', ':']) {
        let key =
            lower[..i].trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\''));
        if [
            "key",
            "token",
            "secret",
            "password",
            "authorization",
            "credential",
        ]
        .iter()
        .any(|name| key.ends_with(name))
            && (c == "=" || !lower[i + 1..].starts_with("//"))
        {
            return true;
        }
    }
    const TOKENS: &[&str] = &[
        "sk-",
        "sk_",
        "rk-",
        "gsk_",
        "xai-",
        "pplx-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "hf_",
        "aiza",
    ];
    lower
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
        .any(|part| {
            if TOKENS
                .iter()
                .any(|prefix| part.starts_with(prefix) && part.len() > prefix.len())
                || (part.len() == 20 && (part.starts_with("akia") || part.starts_with("asia")))
            {
                return true;
            }
            // DeepL uses a UUID, optionally followed by :fx.
            part.len() == 36
                && part.bytes().enumerate().all(|(i, c)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        c == b'-'
                    } else {
                        c.is_ascii_hexdigit()
                    }
                })
        })
}

fn valid_model(name: &str) -> bool {
    name.len() <= 256
        && name.split(['/', ':']).all(|part| {
            part.as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
}

#[derive(Default)]
struct TranslationDraft {
    provider: Option<&'static str>,
    endpoint: String,
    model: String,
    pack_dir: String,
    api_key_env: String,
    api_key_file: String,
}

fn field_input(ui: &mut Ui<'_>, field: &mut String, label: &str, hint: &str) -> bool {
    ui.row().w_fill().items_center().gap(6).children(|ui| {
        ui.text(label).w(120).text_sm();
        ui.text_input(field)
            .w_fill()
            .small()
            .aria_label(label)
            .placeholder(hint)
            .clearable()
            .max_length(4096)
            .changed()
    })
}

impl TranslationDraft {
    fn form(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
    ) -> Option<Result<TranslationSettingsDto, &'static str>> {
        ui.text(t(
            l,
            "更改翻译源 · 留空保留原设置",
            "Provider changes · Leave blank to keep current values",
        ))
        .font_semibold()
        .w_fill();
        ui.flow().w_fill().gap(4).children(|ui| {
            for provider in ["auto", "apple", "bergamot", "ollama", "openai", "deepl"] {
                let selected = self.provider == Some(provider);
                if ui
                    .button(provider)
                    .small()
                    .when(selected, |b| b.primary())
                    .clicked()
                {
                    self.provider = (!selected).then_some(provider);
                    self.endpoint.clear();
                    self.model.clear();
                    self.api_key_env.clear();
                    self.api_key_file.clear();
                }
            }
        });
        ui.text(t(
            l,
            "切勿输入 API 密钥。仅通过 IPC 发送环境变量名或权限为 0600 的密钥文件路径。",
            "Never enter an API key. Use a variable name or a 0600 key file path. Only the reference is sent over IPC.",
        )).w_fill().text_sm().muted();
        if field_input(
            ui,
            &mut self.endpoint,
            t(l, "服务地址", "Endpoint"),
            "https://…",
        ) {
            // Never resubmit a previous server's key reference to a new endpoint.
            self.api_key_env.clear();
            self.api_key_file.clear();
        }
        for (field, label, hint) in [
            (&mut self.model, t(l, "模型", "Model"), "gpt-4o-mini"),
            (
                &mut self.pack_dir,
                t(l, "语言包目录", "Pack directory"),
                "/path/to/pack",
            ),
            (
                &mut self.api_key_env,
                t(l, "密钥环境变量名", "API key env name"),
                "OPENAI_API_KEY",
            ),
            (
                &mut self.api_key_file,
                t(l, "密钥文件路径", "Key file path"),
                "/path/to/key",
            ),
        ] {
            field_input(ui, field, label, hint);
        }
        ui.flow().w_fill().gap(8).children(|ui| {
            let save = ui
                .button(t(l, "保存配置", "Save configuration"))
                .small()
                .icon(IconName::Save)
                .primary()
                .clicked();
            let reset = ui
                .button(t(l, "恢复默认设置", "Reset to defaults"))
                .small()
                .icon(IconName::RotateCcw)
                .clicked();
            if reset {
                *self = Self::default();
                Some(Ok(TranslationSettingsDto {
                    reset: true,
                    ..Default::default()
                }))
            } else {
                save.then(|| self.settings(l))
            }
        })
    }

    fn settings(&self, l: Locale) -> Result<TranslationSettingsDto, &'static str> {
        let optional = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_owned());
        let settings = TranslationSettingsDto {
            provider: self.provider.map(str::to_owned),
            endpoint: optional(&self.endpoint),
            model: optional(&self.model),
            pack_dir: optional(&self.pack_dir),
            api_key_env: optional(&self.api_key_env),
            api_key_file: optional(&self.api_key_file),
            reset: false,
        };
        if settings.api_key_env.is_some() && settings.api_key_file.is_some() {
            return Err(t(
                l,
                "环境变量名与密钥文件路径只能填一项",
                "Choose either a variable name or a key file path",
            ));
        }
        if settings.api_key_env.as_deref().is_some_and(|s| {
            s.len() > 256
                || s.as_bytes()[0].is_ascii_digit()
                || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        }) {
            return Err(t(
                l,
                "请输入环境变量名，例如 OPENAI_API_KEY",
                "Enter a variable name such as OPENAI_API_KEY",
            ));
        }
        if [&settings.api_key_file, &settings.pack_dir]
            .into_iter()
            .flatten()
            .any(|s| !std::path::Path::new(s).is_absolute() || s.contains("://"))
        {
            return Err(t(
                l,
                "请输入密钥文件或语言包目录的绝对路径",
                "Enter an absolute key file or pack directory path",
            ));
        }
        if settings.endpoint.as_deref().is_some_and(|s| {
            !s.strip_prefix("https://")
                .or_else(|| s.strip_prefix("http://"))
                .is_some_and(|rest| !rest.is_empty() && !rest.starts_with(['/', ':']))
                || s.contains(['@', '?', '#', '\\', '='])
                || s.chars().any(char::is_whitespace)
        }) {
            return Err(t(
                l,
                "请输入不含凭据或查询参数的 HTTP(S) 地址",
                "Use an HTTP(S) endpoint without credentials or query parameters",
            ));
        }
        for field in [
            &settings.endpoint,
            &settings.model,
            &settings.pack_dir,
            &settings.api_key_env,
            &settings.api_key_file,
        ]
        .into_iter()
        .flatten()
        {
            if field.len() > 4096 || field.chars().any(char::is_control) || credential_like(field) {
                return Err(t(
                    l,
                    "请检查字段长度和内容，切勿输入密钥",
                    "Check field length and content. Never enter API keys",
                ));
            }
        }
        if settings.model.as_ref().is_some_and(|m| !valid_model(m)) {
            return Err(t(
                l,
                "请输入有效的模型名称，例如 org/model:tag（最多 256 字节）",
                "Use a model name like org/model:tag (up to 256 bytes)",
            ));
        }
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{App, Context, Offscreen, Theme};

    struct Panel(SettingsView);

    impl App for Panel {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            assert!(self.0.show(ui).is_none());
        }
    }

    #[test]
    fn translation_rejects_credentials_in_each_field_and_redacts_replies() {
        for token in [
            "KEY=sk-test",
            "sk-ant-secret",
            "ghp_secret",
            "AIzaExample",
            "gsk_secret",
            "pplx-secret",
            "AKIAIOSFODNN7EXAMPLE",
            "ya29.secret",
            "Bearer token",
            "12345678-90ab-cdef-0123-456789abcdef:fx",
        ] {
            let dir = std::env::temp_dir()
                .join(token)
                .to_string_lossy()
                .into_owned();
            for form in [
                TranslationDraft {
                    model: token.into(),
                    ..Default::default()
                },
                TranslationDraft {
                    pack_dir: dir.clone(),
                    ..Default::default()
                },
                TranslationDraft {
                    api_key_file: dir,
                    ..Default::default()
                },
                TranslationDraft {
                    api_key_env: token.into(),
                    ..Default::default()
                },
                TranslationDraft {
                    endpoint: format!("https://example.org/{token}"),
                    ..Default::default()
                },
            ] {
                assert!(form.settings(Locale::En).is_err(), "{token}");
            }
            let mut view = SettingsView::new(Default::default(), Duration::ZERO);
            view.handle(Message::TranslationInfo(format!(
                r#"{{"model":"{token}"}}"#
            )));
            view.handle(Message::TranslationError(token.into()));
            assert!(!view.notice.contains(token));
            assert!(!view.translation_lines.contains(token));
            assert!(!view.translation_info.unwrap().contains(token));
        }
        for model in [
            "my model",
            "a=b",
            "../test",
            "org//model",
            "name:",
            "http://example.test",
        ] {
            assert!(!valid_model(model));
        }
        assert!(valid_model("org/llama3.2:8b-instruct_q4"));
        assert!(!credential_like("OPENAI_API_KEY"));
        assert!(!credential_like(
            r#"{"api_key_env":"OPENAI_API_KEY","api_key_file":null,"pack_dir":"/packs/asia-east"}"#
        ));
        assert!(credential_like(r#"{"api_key":"private"}"#));
        assert!(
            TranslationDraft {
                pack_dir: "relative/pack".into(),
                ..Default::default()
            }
            .settings(Locale::En)
            .is_err()
        );
    }

    #[test]
    fn privacy_button_only_appears_for_missing_screen_permission() {
        use Availability::*;
        let mut screen = Offscreen::new(640., 960., 1.).unwrap();
        for screen_capture in [
            Available,
            NeedsPermission,
            NeedsUserGesture,
            NeedsCompositorIntegration,
            Unsupported,
        ] {
            let caps = PlatformCapabilities {
                screen_capture,
                ..Default::default()
            };
            let mut panel = Panel(SettingsView::new(caps, Duration::from_secs(25)));
            panel.0.preferences.language = UiLanguageDto::En;
            let mut ctx = Context::new(Theme::light());
            ctx.frame(&mut screen, &mut panel);
            let button = ctx
                .accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Open Privacy Settings"));
            assert_eq!(button, screen_capture == NeedsPermission);
            assert_eq!(panel.0.capabilities, caps);
            assert!(panel.0.permission.notice.is_none());
        }
    }

    #[test]
    fn unsupported_privacy_link_has_an_explicit_notice() {
        let notice = permission_notice(Locale::En, Err(io::ErrorKind::Unsupported.into()));
        assert!(notice.contains("unsupported"));
    }
}
