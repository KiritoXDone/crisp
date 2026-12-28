//! Platform probes are read-only. Never infer a permission or a sync connection.
use crate::editor::{TOOLS, Tool};
use cpui::{Appearance, Options, Ui};
use crisp_core::{Availability, PlatformCapabilities};
use crisp_ipc::{
    ActionRuleDto, MAX_HIDDEN_TOOLS, Message, SettingsRequest, SettingsResponse,
    SyncControlRequest as SyncRequest, SyncControlResponse as SyncReply, SyncPeerDto,
    UiPreferencesDto, UiThemeDto,
};
use std::time::Duration;

pub(crate) fn appearance(theme: UiThemeDto) -> Appearance {
    match theme {
        UiThemeDto::System => Appearance::System,
        UiThemeDto::Light => Appearance::Light,
        UiThemeDto::Dark => Appearance::Dark,
    }
}

pub struct SettingsView {
    pub preferences: UiPreferencesDto,
    pub(crate) session_only: bool,
    pub capabilities: PlatformCapabilities,
    pub warm_idle: Duration,
    pub rules: Vec<ActionRuleDto>,
    pub status: Option<SyncReply>,
    pub peers: Vec<SyncPeerDto>,
    pub notice: String,
}

impl SettingsView {
    pub fn new(capabilities: PlatformCapabilities, warm_idle: Duration) -> Self {
        Self {
            preferences: UiPreferencesDto::default(),
            session_only: false,
            capabilities,
            warm_idle,
            rules: vec![],
            status: None,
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
        ui.set_appearance(appearance(self.preferences.theme));
        let mut message = None;
        ui.scroll().fill().p(20).gap(10).children(|ui| {
            ui.heading("Appearance");
            if self.session_only {
                ui.text("This agent keeps appearance changes for the current UI session only.")
                    .muted()
                    .w_fill();
            }
            ui.flow().w_fill().gap(6).children(|ui| {
                for (theme, label) in [
                    (UiThemeDto::System, "System"),
                    (UiThemeDto::Light, "Light"),
                    (UiThemeDto::Dark, "Dark"),
                ] {
                    if ui
                        .button(label)
                        .when(self.preferences.theme == theme, |b| b.primary())
                        .clicked()
                    {
                        message = Some(self.set_theme(theme));
                    }
                }
            });
            if ui
                .checkbox(
                    &mut self.preferences.history_card_layout,
                    "Show history as a card grid",
                )
                .changed()
            {
                message = Some(Message::UpdateUiPreferences(self.preferences.clone()));
            }
            ui.text("Editor toolbar").font_semibold();
            ui.flow().w_fill().gap(8).children(|ui| {
                for (tool, label) in TOOLS {
                    let mut visible = tool.visible(&self.preferences);
                    if ui
                        .checkbox(&mut visible, label)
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
                    ui.badge(match availability {
                        Availability::Available => "Available",
                        Availability::NeedsPermission => "Needs permission",
                        Availability::NeedsUserGesture => "Needs a user gesture",
                        Availability::NeedsCompositorIntegration => "Needs compositor integration",
                        Availability::Unsupported => "Unsupported",
                    });
                });
            }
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
