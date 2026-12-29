//! Platform probes are read-only. Never infer a permission or a sync connection.
pub(crate) use crate::theme::appearance;
use crate::{
    editor::{TOOLS, Tool},
    i18n::{self, Locale, SettingsSection, t},
};
use cpui::{Options, Ui};
use crisp_core::{Availability, PlatformCapabilities};
use crisp_ipc::{
    ActionRuleDto, MAX_HIDDEN_TOOLS, Message, SettingsRequest, SettingsResponse,
    SyncControlRequest as SyncRequest, SyncControlResponse as SyncReply, SyncPeerDto,
    UiLanguageDto, UiPreferencesDto, UiThemeDto,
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

pub struct SettingsView {
    pub preferences: UiPreferencesDto,
    pub(crate) session_only: bool,
    pub capabilities: PlatformCapabilities,
    permission: ScreenPermission,
    pub warm_idle: Duration,
    pub rules: Vec<ActionRuleDto>,
    pub status: Option<SyncReply>,
    /// Latest non-secret status or configuration returned by the vision worker.
    pub translation_info: Option<String>,
    pub peers: Vec<SyncPeerDto>,
    pub notice: String,
}

impl SettingsView {
    pub fn new(capabilities: PlatformCapabilities, warm_idle: Duration) -> Self {
        Self {
            preferences: UiPreferencesDto::default(),
            session_only: false,
            capabilities,
            permission: ScreenPermission::default(),
            warm_idle,
            rules: vec![],
            status: None,
            translation_info: None,
            peers: vec![],
            notice: String::new(),
        }
    }

    pub fn options() -> Options {
        Options::new("Crisp settings")
            .size(640, 620)
            .min_size(420, 350)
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

    pub fn handle(&mut self, message: Message) {
        match message {
            Message::UiPreferencesState(prefs) => self.preferences = prefs,
            Message::TranslationInfo(info) => self.translation_info = Some(info),
            Message::TranslationError(error) => self.notice = error,
            Message::SettingsResponse(SettingsResponse::ActionRules(rules)) => self.rules = rules,
            Message::SyncControlResponse(response @ SyncReply::Status { .. }) => {
                self.status = Some(response)
            }
            Message::SyncControlResponse(SyncReply::Peers(peers)) => self.peers = peers,
            Message::SettingsResponse(SettingsResponse::Ack(text))
            | Message::SyncControlResponse(SyncReply::Ack(text)) => self.notice = text,
            Message::SyncControlResponse(SyncReply::SasPrompt { .. }) => {
                self.notice = "Pairing requires confirmation on both devices".into()
            }
            Message::Error(code) => self.notice = format!("Request failed ({code:?})"),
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
        let hidden = &mut self.preferences.hidden_tools;
        if visible {
            if hidden.len() >= MAX_HIDDEN_TOOLS {
                self.notice = "Hidden tool limit reached".into();
                return None;
            }
            hidden.push(tool.label().to_ascii_lowercase());
        } else {
            hidden.retain(|id| !id.eq_ignore_ascii_case(tool.label()));
        }
        Some(Message::UpdateUiPreferences(self.preferences.clone()))
    }

    pub fn show(&mut self, ui: &mut Ui<'_>) -> Option<Message> {
        self.permission
            .refresh(ui.window_focused(), &mut self.capabilities);
        crate::theme::apply_theme(ui, self.preferences.theme);
        let locale = i18n::apply_language(ui, self.preferences.language);
        let mut message = None;
        ui.scroll().fill().p(20).gap(10).children(|ui| {
            ui.heading(i18n::section_name(locale, SettingsSection::Appearance));
            if self.session_only {
                ui.text("This agent keeps appearance changes for the current UI session only.")
                    .muted()
                    .w_fill();
            }
            ui.flow().w_fill().gap(6).children(|ui| {
                for theme in [
                    UiThemeDto::System,
                    UiThemeDto::Light,
                    UiThemeDto::Dark,
                    UiThemeDto::RicePaper,
                    UiThemeDto::DistantHills,
                ] {
                    if ui
                        .button(i18n::theme_name(locale, theme))
                        .when(self.preferences.theme == theme, |b| b.primary())
                        .clicked()
                    {
                        message = Some(self.set_theme(theme));
                    }
                }
            });
            ui.flow().w_fill().items_center().gap(6).children(|ui| {
                ui.text(t(locale, "界面语言", "Language")).font_semibold();
                for language in [
                    UiLanguageDto::System,
                    UiLanguageDto::ZhCn,
                    UiLanguageDto::En,
                ] {
                    if ui
                        .button(i18n::language_name(locale, language))
                        .when(self.preferences.language == language, |b| b.primary())
                        .clicked()
                    {
                        message = Some(self.set_language(language));
                    }
                }
            });
            if ui
                .checkbox(
                    &mut self.preferences.history_card_layout,
                    t(
                        locale,
                        "以卡片网格显示历史记录",
                        "Show history as a card grid",
                    ),
                )
                .changed()
            {
                message = Some(Message::UpdateUiPreferences(self.preferences.clone()));
            }
            ui.text(t(locale, "编辑器工具栏", "Editor toolbar"))
                .font_semibold();
            ui.flow().w_fill().gap(8).children(|ui| {
                for (tool, _) in TOOLS {
                    let mut visible = tool.visible(&self.preferences);
                    if ui
                        .checkbox(&mut visible, i18n::tool_label(locale, tool))
                        .disabled(tool == Tool::Select)
                        .changed()
                    {
                        message = self.toggle_tool(tool);
                    }
                }
            });
            ui.heading("Platform capabilities");
            for (label, availability) in self.matrix() {
                ui.row().w_fill().items_center().children(|ui| {
                    ui.text(label).w_fill();
                    ui.badge(i18n::availability_label(locale, availability));
                });
            }
            self.permission.show(
                ui,
                self.capabilities.screen_capture,
                "Open Privacy Settings",
            );
            ui.text(format_args!(
                "Warm idle · {} s after the last window closes",
                self.warm_idle.as_secs_f32()
            ));
            ui.text("Default shortcuts · Cmd/Ctrl + Alt + A region, S display, V history")
                .w_fill()
                .muted();
            ui.row().w_fill().items_center().children(|ui| {
                ui.text("Local action rules").w_fill().font_semibold();
                if ui.button("Load rules").small().clicked() {
                    message = Some(Message::SettingsRequest(SettingsRequest::ListActionRules));
                }
            });
            for rule in &self.rules {
                ui.text(format_args!(
                    "{} · {} · {} → {}",
                    if rule.enabled { "On" } else { "Off" },
                    rule.trigger,
                    rule.match_pattern,
                    rule.action
                ))
                .w_fill();
            }
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                ui.text("LAN sync").font_semibold().w_fill();
                if ui.button("Refresh status").small().clicked() {
                    message = Some(Message::SyncControlRequest(SyncRequest::Status));
                }
                if ui.button("List peers").small().clicked() {
                    message = Some(Message::SyncControlRequest(SyncRequest::ListPeers));
                }
            });
            if let Some(SyncReply::Status {
                enabled,
                device_id_hex,
                listen_addr,
                paired_count,
                tailscale_available,
            }) = &self.status
            {
                ui.text(format_args!(
                    "{} · {} paired · Tailscale {}",
                    if *enabled { "Enabled" } else { "Disabled" },
                    paired_count,
                    if *tailscale_available {
                        "available"
                    } else {
                        "unavailable"
                    }
                ));
                ui.text(format_args!(
                    "{} · {}",
                    device_id_hex,
                    listen_addr.as_deref().unwrap_or("No listener")
                ))
                .w_fill()
                .text_sm()
                .selectable();
            } else {
                ui.text("Sync status unknown").muted();
            }
            for peer in &self.peers {
                ui.text(format_args!(
                    "{} · {} · {}",
                    peer.name,
                    if peer.via_tailscale {
                        "Tailscale"
                    } else {
                        "LAN"
                    },
                    if peer.online { "online" } else { "offline" }
                ))
                .w_fill();
            }
            if !self.notice.is_empty() {
                ui.text(&self.notice).w_fill();
            }
        });
        message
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
