//! Platform probes are read-only. Never infer a permission or a sync connection.
use crate::theme;
pub(crate) use crate::theme::appearance;
use crate::{
    editor::{Tool, Watermark, capsule},
    i18n::{self, Locale, SettingsSection, t},
};
use cpui::{IconName, Options, Ui};
use crisp_core::{Availability, PlatformCapabilities};
use crisp_ipc::{
    ActionRuleDto, Message, SettingsRequest, SettingsResponse, SyncControlRequest as SyncRequest,
    SyncControlResponse as SyncReply, SyncRoutePeerDto, ToolbarPosition, TranslationSettingsDto,
    UiLanguageDto, UiPreferencesDto, UiThemeDto,
};
use crisp_platform::{Native, PermissionPane, Platform, open_permission_settings};
use std::{io, time::Duration};

// Settings can verify the installed provider. A capture only needs the
// lightweight missing-pack check. The UI crate links no vision runtime.
static OCR_PROBE: std::sync::OnceLock<fn() -> Availability> = std::sync::OnceLock::new();
static OCR_MISSING: std::sync::OnceLock<fn() -> bool> = std::sync::OnceLock::new();

#[cfg(feature = "vision")]
pub fn install_ocr_probes(probe: fn() -> Availability, missing: fn() -> bool) {
    OCR_PROBE.get_or_init(|| probe);
    OCR_MISSING.get_or_init(|| missing);
}

pub(crate) fn needs_ocr_install() -> bool {
    OCR_MISSING.get().is_some_and(|missing| missing())
}

type PackInstaller = fn(&str) -> io::Result<()>;
pub(crate) static PACK_INSTALLER: std::sync::OnceLock<PackInstaller> = std::sync::OnceLock::new();

#[cfg(feature = "vision")]
pub fn install_pack_manager(install: PackInstaller) {
    PACK_INSTALLER.get_or_init(|| install);
}

mod permissions;
use permissions::Permissions;

// Keep the header, rail and scroll viewport the same size in every state.
// Long responses are only shown when the user asks to read them.
fn feedback(ui: &mut Ui<'_>, l: Locale, problem: Option<&str>, notice: &str, session_only: bool) {
    ui.row().w(28).h(28).items_center().children(|ui| {
        if problem.is_none() && notice.is_empty() && !session_only {
            return;
        }
        let (label, icon) = if problem.is_some() {
            (
                t(l, "查看错误详情", "View error details"),
                IconName::Warning,
            )
        } else {
            (t(l, "查看状态详情", "View status details"), IconName::Info)
        };
        let trigger = ui
            .button(label)
            .icon(icon)
            .icon_only()
            .tooltip(label)
            .small()
            .ghost()
            .response();
        ui.popover(&trigger).w(260).children(|ui| {
            ui.scroll().w_fill().max_h(180).gap(8).children(|ui| {
                if let Some(text) = problem.or((!notice.is_empty()).then_some(notice)) {
                    ui.text(text).w_fill().text_sm().selectable();
                }
                if session_only {
                    description(
                        ui,
                        t(
                            l,
                            "更改仅在当前会话有效",
                            "Changes apply to this session only",
                        ),
                    );
                }
            });
        });
    });
}

fn card<R>(ui: &mut Ui<'_>, content: impl FnOnce(&mut Ui<'_>) -> R) -> R {
    let bg = crate::palette(ui).rail_bg;
    ui.column()
        .w_fill()
        .p(14)
        .gap(10)
        .bg(bg)
        .rounded(10)
        .children(content)
}

const SECTIONS: [(SettingsSection, IconName); 10] = [
    (SettingsSection::General, IconName::Settings),
    (SettingsSection::Appearance, IconName::Contrast),
    (SettingsSection::Shortcuts, IconName::Keyboard),
    (SettingsSection::Capture, IconName::Crop),
    (SettingsSection::Clipboard, IconName::Clipboard),
    (SettingsSection::Translation, IconName::Globe),
    (SettingsSection::Rules, IconName::ListOrdered),
    (SettingsSection::Sync, IconName::Sync),
    (SettingsSection::Permissions, IconName::ShieldCheck),
    (SettingsSection::About, IconName::Info),
];

fn group_title(ui: &mut Ui<'_>, title: &str) {
    let dim = crate::palette(ui).dim;
    ui.row().w_fill().h(42).pl(14).pt(19).children(|ui| {
        ui.text(title).text_size(12).text_color(dim);
    });
}

const INSET: f32 = 14.;

// Winc v0.4.0 winc-theme::SETTINGS_NAV_W and SETTINGS_BOTTOM.
const NAV_WIDTH: f32 = 200.;
const SCROLL_BOTTOM: f32 = 24.;

fn row_group<'u, 'a>(ui: &'u mut Ui<'a>) -> cpui::Container<'u, 'a> {
    let bg = crate::palette(ui).rail_bg;
    ui.column().w_fill().gap(0).rounded(10).bg(bg)
}

fn rows(ui: &mut Ui<'_>, contents: impl FnOnce(&mut Ui<'_>)) {
    row_group(ui).px(INSET).children(contents);
}

fn segments<V: PartialEq>(
    ui: &mut Ui<'_>,
    label: &str,
    value: &mut V,
    choices: impl FnOnce(&mut cpui::SegmentedUi<'_, '_, '_, V>),
) -> bool {
    let p = crate::palette(ui);
    let theme = theme::segment_style(ui, p.rail_bg);
    ui.with_theme(theme, |ui| {
        ui.segmented(value)
            .small()
            .outlined_track(2., theme::slide())
            .aria_label(label)
            .children(choices)
    })
}

// The caption and thumbnail activate one choice. Only the thumbnail has a
// ring, with one point of group background separating it from the image.
fn theme_tile(ui: &mut Ui<'_>, preset: UiThemeDto, label: &str, selected: bool) -> bool {
    let current = crate::palette(ui);
    let p = theme::palette_for(preset, false);
    let theme = cpui::Theme {
        control_height_sm: 24.,
        foreground: if selected {
            ui.theme().foreground
        } else {
            ui.theme().muted_foreground
        },
        muted: current.rail_bg,
        actions: ui.theme().actions.map(|a| cpui::ActionColors {
            ghost_hover: current.rail_bg,
            ..a
        }),
        motion: 0.,
        ..ui.theme()
    };
    ui.with_theme(theme, |ui| {
        ui.column().w_fill().gap(0).pb(24).children(|ui| {
            let caption = ui
                .row()
                .absolute()
                .inset_x(0)
                .bottom(0)
                .children(|ui| ui.button(label).ghost().small().w_fill().response());
            let (_, thumb) = ui
                .column()
                .w_fill()
                .p(1)
                .rounded(7)
                .bg(theme.muted)
                .when(selected, |s| s.ring(1.5, current.accent))
                .when(!selected && caption.hovered(), |s| s.ring(1.5, current.dim))
                .when(!selected, |s| s.hover(|s| s.ring(1.5, current.dim)))
                .children_with_response(|ui| {
                    ui.row()
                        .w_fill()
                        .aspect_ratio(1.6)
                        .bg(p.frame_bg)
                        .rounded(6)
                        .border(0.5, p.hairline)
                        .gap(3)
                        .p(4)
                        .children(|ui| {
                            ui.column()
                                .w(24)
                                .h_fill()
                                .rounded(4)
                                .bg(p.rail_bg)
                                .gap(5)
                                .p(4)
                                .children(|ui| {
                                    for i in 0..3 {
                                        ui.row()
                                            .w_fill()
                                            .h(4)
                                            .rounded(2)
                                            .bg(if i == 0 { p.accent } else { p.hairline })
                                            .children(|_| {});
                                    }
                                });
                            ui.column()
                                .fill()
                                .rounded(4)
                                .bg(p.card_bg)
                                .p(5)
                                .gap(5)
                                .children(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .h(5)
                                        .rounded(2)
                                        .bg(p.accent)
                                        .children(|_| {});
                                    ui.column()
                                        .fill()
                                        .rounded(3)
                                        .bg(p.rail_bg)
                                        .p(4)
                                        .gap(4)
                                        .children(|ui| {
                                            for _ in 0..2 {
                                                ui.row()
                                                    .h(3)
                                                    .w_fill()
                                                    .bg(p.hairline)
                                                    .rounded(2)
                                                    .children(|_| {});
                                            }
                                        });
                                });
                        });
                });
            caption.clicked() || thumb.clicked()
        })
    })
}

fn option_row(ui: &mut Ui<'_>, title: &str, detail: &str, control: impl FnOnce(&mut Ui<'_>)) {
    ui.row()
        .w_fill()
        .min_h(if detail.is_empty() { 40 } else { 54 })
        .py(6)
        .gap(12)
        .items_center()
        .children(|ui| {
            ui.column().w_fill().gap(3).children(|ui| {
                ui.text(title);
                if !detail.is_empty() {
                    description(ui, detail);
                }
            });
            control(ui);
        });
}

fn caption(ui: &mut Ui<'_>, label: &str) {
    ui.text(label).muted().text_size(12);
}

fn description(ui: &mut Ui<'_>, label: &str) {
    ui.text(label).w_fill().muted().text_size(12);
}

mod about;
mod hotkeys;
mod search;
mod sync;
mod translation;
mod welcome;

pub struct SettingsView {
    section: SettingsSection,
    about: about::About,
    search: String,
    toolbar_item: &'static str,
    clipboard_status: Option<crisp_ipc::ClipboardStatusDto>,
    service: crate::ClipboardService,
    setup: Option<welcome::Setup>,
    hotkeys: hotkeys::Shortcuts,
    translation: translation::Panel,
    translation_error: Option<String>,
    pub(crate) translation_request: Option<u64>,
    pub preferences: UiPreferencesDto,
    pub(crate) session_only: bool,
    pub capabilities: PlatformCapabilities,
    ocr_installable: bool,
    permission: Permissions,
    login_item: Option<std::io::Result<bool>>,
    pub warm_idle: Duration,
    pub rules: Vec<ActionRuleDto>,
    rules_loaded: bool,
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
            about: about::About::default(),
            search: String::new(),
            toolbar_item: "action:save",
            clipboard_status: None,
            service: Default::default(),
            setup: None,
            hotkeys: Default::default(),
            translation: translation::Panel::default(),
            ocr_installable: false,
            translation_error: None,
            translation_request: None,
            preferences: UiPreferencesDto::default(),
            session_only: false,
            capabilities,
            permission: Permissions::default(),
            login_item: None,
            warm_idle,
            rules: vec![],
            rules_loaded: false,
            status: None,
            translation_info: None,
            peers: vec![],
            sync_panel: sync::Panel::default(),
            notice: String::new(),
        }
    }

    pub fn options() -> Options {
        Options::new("Crisp settings")
            .size(800, 560)
            .min_size(640, 460)
            .decorations(!crate::CLIENT_CAPTIONS)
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

    pub fn handle(&mut self, message: Message) {
        match message {
            Message::ClipboardStatusResponse(status) => {
                self.service = crate::ClipboardService::Ready;
                self.clipboard_status = Some(status);
            }
            Message::ClipboardMonitorOffline { status, disabled } => {
                self.service = crate::ClipboardService::offline(disabled);
                self.clipboard_status = Some(status);
            }
            Message::HistoryActionResult(result) => {
                if let Some(status) = &mut self.clipboard_status {
                    status.paused = result.paused;
                }
                self.notice = result.message;
            }
            Message::HotkeysState(state) => self.hotkeys.apply(state),
            Message::UiPreferencesState(prefs) => self.preferences = prefs,
            Message::TranslationModels(_) => self.apply_models(&message),
            Message::TranslationError(_) if self.translation.loading_models() => {
                self.apply_models(&message)
            }
            Message::TranslationInfo(info) => self.apply_translation(info),
            Message::TranslationError(error) => self.translation_failure(error),
            Message::SettingsResponse(SettingsResponse::ActionRules(rules)) => {
                self.rules = rules;
                self.rules_loaded = true;
            }
            Message::SyncControlResponse(reply) => self.handle_sync(reply),
            Message::SettingsResponse(SettingsResponse::Ack(text)) => self.notice = text,
            Message::Error(code) => {
                self.retry_setup();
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

    pub(crate) fn recording_shortcut(&self) -> bool {
        self.setup.is_none()
            && self.section == SettingsSection::Shortcuts
            && self.hotkeys.receiving_keys()
    }

    pub(crate) fn customize_toolbar(&mut self) {
        self.setup = None;
        self.search.clear();
        self.hotkeys.cancel();
        self.section = SettingsSection::Capture;
    }

    pub fn toggle_tool(&mut self, tool: Tool) -> Option<Message> {
        if self.preferences.controls.toolbar.is_empty() && tool != Tool::Select {
            // Older CLI flags remain effective until the ordered toolbar is saved.
            let visible = tool.visible(&self.preferences);
            let mut entries = self.preferences.hidden_tools.clone();
            entries.retain(|key| {
                !key.eq_ignore_ascii_case(tool.label())
                    && !tool
                        .extended_id()
                        .is_some_and(|id| key.eq_ignore_ascii_case(id))
            });
            match tool.extended_id() {
                Some(id) if !visible => entries.push(id.into()),
                None if visible => entries.push(tool.label().to_ascii_lowercase()),
                _ => {}
            }
            if entries.len() > crisp_ipc::MAX_HIDDEN_TOOLS {
                return None;
            }
            self.preferences.hidden_tools = entries;
            return Some(Message::UpdateUiPreferences(self.preferences.clone()));
        }
        let mut items = capsule::layout(&self.preferences);
        let item = items
            .iter_mut()
            .find(|(b, ..)| *b == capsule::Button::SelectTool(tool))?;
        item.2 = if item.2 == ToolbarPosition::Bar {
            ToolbarPosition::Hidden
        } else {
            ToolbarPosition::Bar
        };
        Some(self.set_toolbar(items))
    }

    fn set_toolbar(
        &mut self,
        items: Vec<(capsule::Button, &'static str, ToolbarPosition)>,
    ) -> Message {
        self.preferences.controls.toolbar = items
            .into_iter()
            .map(|(_, id, pos)| (id.to_owned(), pos))
            .collect();
        Message::UpdateUiPreferences(self.preferences.clone())
    }

    pub(crate) fn showing_clipboard(&self) -> bool {
        self.setup.is_none()
            && self.search.trim().is_empty()
            && matches!(
                self.section,
                SettingsSection::Clipboard | SettingsSection::Permissions
            )
    }

    fn navigation(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        inline_search: bool,
        colors: &theme::WincPalette,
    ) {
        let placeholder = t(l, "搜索设置", "Search settings");
        // A popup or IME consumes Escape before the search field. Clear the
        // query before text_input can drop focus and lose the first Escape.
        if !self.search.is_empty()
            && ui.input().preedit.is_empty()
            && ui.key_pressed(cpui::Key::Escape)
        {
            ui.take_key(cpui::Key::Escape);
            self.search.clear();
        }
        // navigation_search includes 3 pt below its input.
        ui.column()
            .w_fill()
            .gap(0)
            .pb(if inline_search { 5 } else { 7 })
            .when(inline_search, |s| s.pl(2))
            .children(|ui| {
                let search = theme::navigation_search(ui, &mut self.search, placeholder);
                if ui.shortcut_pressed(cpui::Shortcut::command('f'))
                    && (self.section != SettingsSection::Shortcuts
                        || !self.search.trim().is_empty())
                {
                    ui.focus(&search);
                }
            });
        let mut selected = self.search.trim().is_empty().then_some(self.section);
        let theme = theme::navigation_style(ui);
        ui.with_theme(theme, |ui| {
            ui.column().w_fill().gap(3).children(|ui| {
                for (section, icon) in SECTIONS {
                    let label = i18n::section_name(l, section);
                    ui.key(section as u8, |ui| {
                        ui.sidebar_item(&mut selected, Some(section), label)
                            .icon(theme::glyph(icon))
                            .hover_background(colors.hover);
                    });
                }
            });
        });
        if let Some(section) = selected {
            self.section = section;
            if !self.search.trim().is_empty() {
                self.search.clear();
                ui.clear_focus();
            }
        }
    }

    fn enter_section(&mut self, before: SettingsSection, refocused: bool) -> Option<Message> {
        let mut message = None;
        if before != self.section {
            if before == SettingsSection::Translation {
                self.translation.dismiss_models();
            }
            if before == SettingsSection::Permissions {
                self.permission.leave();
            }
            self.hotkeys.cancel();
            self.notice.clear();
            message = match self.section {
                SettingsSection::Shortcuts => Some(Message::HotkeysRequest),
                SettingsSection::Clipboard => Some(Message::ClipboardStatusRequest),
                _ => None,
            };
        }
        if before != self.section || refocused {
            self.login_item = None;
            match self.section {
                SettingsSection::Translation if self.translation_request.is_none() => {
                    self.probe_ocr();
                    message = Some(Message::TranslationStatus);
                }
                SettingsSection::Permissions => {
                    self.permission.enter();
                    self.probe_ocr();
                    message = Some(Message::ClipboardStatusRequest);
                }
                _ => {}
            }
        }
        message
    }

    fn probe_ocr(&mut self) {
        if !cfg!(feature = "vision") {
            self.capabilities.offline_ocr = Availability::Unsupported;
        } else if let Some(probe) = OCR_PROBE.get() {
            self.capabilities.offline_ocr = probe();
        }
        // Reuse the first-use check only on refresh. A broken or explicitly
        // configured adapter must not be described as a missing model.
        self.ocr_installable = self.capabilities.offline_ocr == Availability::Unsupported
            && PACK_INSTALLER.get().is_some()
            && needs_ocr_install();
    }

    pub fn show(&mut self, ui: &mut Ui<'_>) -> Option<Message> {
        let refocused = ui.window_focused() && self.permission.lost_focus;
        self.permission.lost_focus = !ui.window_focused();
        if refocused {
            self.capabilities = Native.capabilities();
        }
        theme::apply_theme(ui, self.preferences.theme);
        let l = i18n::apply_language(ui, self.preferences.language);
        if self.setup.is_some() {
            if refocused {
                self.permission.enter();
            }
            return self.welcome(ui, l);
        }
        let p = crate::palette(ui);
        let bar = ui.title_bar_insets();
        let client = theme::client_title_bar(bar);
        let captions = theme::captions(ui);
        let inline_search = client && captions.left.is_empty();
        let mut message = None;
        let rail = NAV_WIDTH - 1.;
        ui.row().fill().bg(p.card_bg).gap(0).children(|ui| {
            let before = self.section;
            let was_searching = !self.search.trim().is_empty();
            ui.column()
                .w(rail)
                .h_fill()
                .bg(p.rail_bg)
                .gap(0)
                .px(if inline_search { 8 } else { 10 })
                .when(inline_search, |s| s.pt(12))
                .pb(12)
                .children(|ui| {
                    if !inline_search {
                        ui.row()
                            .h(if client { 52. } else { bar.height.max(46.) })
                            .w_fill()
                            .pl(2)
                            .items_center()
                            .drag_window()
                            .children(|ui| captions.left.show(ui, l));
                    }
                    self.navigation(ui, l, inline_search, &p);
                    ui.spacer();
                    if self.section != SettingsSection::Permissions {
                        self.permission
                            .sidebar(ui, l, &mut self.capabilities, refocused);
                    }
                });
            ui.column().w(1).h_fill().bg(p.hairline).children(|_| {});
            let searching = !self.search.trim().is_empty();
            if !searching {
                message = self.enter_section(before, refocused || was_searching);
            } else if !was_searching {
                self.hotkeys.cancel();
            }
            let section = self.section;
            ui.column().fill().gap(0).children(|ui| {
                ui.row()
                    .w_fill()
                    .h(if client { 52. } else { bar.height.max(46.) })
                    .pl(20)
                    .pr(bar.right.max(12.))
                    .gap(4)
                    .items_center()
                    .drag_window()
                    .children(|ui| {
                        ui.text(t(l, "设置", "Settings")).muted();
                        ui.icon(IconName::ChevronRight).size(13).text_color(p.dim);
                        if searching {
                            ui.text(t(l, "搜索", "Search"));
                            ui.spacer();
                            captions.right.show(ui, l);
                            return;
                        }
                        ui.text(i18n::section_name(l, section));
                        let problem = self.permission.problem(l).or_else(|| match section {
                            SettingsSection::Shortcuts => self.hotkeys.problem(),
                            SettingsSection::Translation => self.translation_error.as_deref(),
                            _ => None,
                        });
                        feedback(ui, l, problem, &self.notice, self.session_only);
                        if section == SettingsSection::Shortcuts {
                            ui.spacer();
                            self.hotkeys.search(ui, l, !captions.right.is_empty());
                        } else if section == SettingsSection::Translation {
                            ui.spacer();
                            if crate::icon_button(
                                ui,
                                IconName::Refresh,
                                t(l, "刷新翻译状态", "Refresh translation status"),
                                false,
                                self.translation_request.is_some(),
                            ) {
                                self.probe_ocr();
                                message = Some(Message::TranslationStatus);
                            }
                        } else if section == SettingsSection::Clipboard {
                            ui.spacer();
                            if let Some(status) = &self.clipboard_status {
                                ui.text(format!(
                                    "{} {}",
                                    status.total_events,
                                    t(l, "条记录", "entries")
                                ))
                                .muted()
                                .text_sm();
                            }
                            if crate::icon_button(
                                ui,
                                IconName::Refresh,
                                t(l, "刷新剪贴板状态", "Refresh clipboard status"),
                                false,
                                false,
                            ) {
                                message = Some(Message::ClipboardStatusRequest);
                            }
                            if crate::icon_button(
                                ui,
                                IconName::ExternalLink,
                                t(l, "打开剪贴板历史", "Open clipboard history"),
                                false,
                                false,
                            ) {
                                message = Some(Message::HistoryOpen);
                            }
                        } else if !captions.right.is_empty() {
                            ui.spacer();
                        }
                        captions.right.show(ui, l);
                    });
                if searching {
                    let target = ui.key("search-results", |ui| {
                        ui.scroll()
                            .fill()
                            .px(20)
                            .pb(SCROLL_BOTTOM)
                            .gap(0)
                            .children(|ui| self.search_results(ui, l, &mut message))
                    });
                    if let Some(next) = target {
                        self.section = next;
                        self.search.clear();
                        ui.clear_focus();
                        message = self.enter_section(section, true);
                    }
                    return;
                }
                ui.key(section as u8, |ui| {
                    if section == SettingsSection::Shortcuts {
                        self.hotkeys
                            .show(ui, l, &mut self.preferences, &mut message);
                        return;
                    }
                    ui.scroll()
                        .fill()
                        .px(20)
                        .pb(SCROLL_BOTTOM)
                        .gap(10)
                        .when(
                            matches!(
                                section,
                                SettingsSection::General
                                    | SettingsSection::Clipboard
                                    | SettingsSection::About
                                    | SettingsSection::Translation
                            ),
                            |s| s.pt(4).gap(0),
                        )
                        .children(|ui| match section {
                            SettingsSection::General => self.general(ui, l, &mut message),
                            SettingsSection::Appearance => self.appearance(ui, l, &mut message),
                            SettingsSection::Shortcuts => unreachable!(),
                            SettingsSection::Capture => self.toolbar(ui, l, &mut message),
                            SettingsSection::Clipboard => self.clipboard(ui, l, &mut message),
                            SettingsSection::Translation => self.translation(ui, l, &mut message),
                            SettingsSection::Rules => self.rules(ui, l, &mut message),
                            SettingsSection::Sync => self.sync(ui, l, &mut message),
                            SettingsSection::Permissions => self.permissions(ui, l),
                            SettingsSection::About => self.about(ui, l),
                        });
                });
            });
        });
        message
    }

    fn general(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        ui.row().w_fill().h(24).items_center().children(|ui| {
            caption(ui, t(l, "语言", "Language"));
        });
        rows(ui, |ui| self.language_row(ui, l, message));
        self.startup(ui, l, message);
    }

    fn language_row(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        let language_label = t(l, "界面语言", "Language");
        let mut language = self.preferences.language;
        let languages = [
            (UiLanguageDto::System, t(l, "跟随系统", "System")),
            (UiLanguageDto::ZhCn, "简体中文"),
            (UiLanguageDto::En, "English"),
        ];
        option_row(ui, language_label, "", |ui| {
            if crate::CLIENT_CAPTIONS {
                let current = languages.iter().find(|(id, _)| *id == language).unwrap().1;
                let trigger = ui
                    .button(current)
                    .small()
                    .ghost()
                    .icon_end(IconName::ChevronUpDown)
                    .aria_label(t(l, "界面语言", "Interface language"))
                    .response();
                ui.dropdown_menu(&trigger)
                    .align(cpui::Align::End)
                    .children(|ui| {
                        for (id, label) in languages {
                            if ui.menu_item(label).clicked() {
                                language = id;
                            }
                        }
                    });
            } else {
                segments(ui, language_label, &mut language, |group| {
                    for (id, label) in languages {
                        group.item(id, label);
                    }
                });
            }
        });
        if language != self.preferences.language {
            *message = Some(self.set_language(language));
        }
    }

    fn startup(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        group_title(ui, t(l, "启动与引导", "Startup"));
        rows(ui, |ui| {
            self.toggle_row(ui, l, search::Item::Login, message);
            ui.separator();
            self.toggle_row(ui, l, search::Item::Global, message);
            ui.separator();
            self.toggle_row(ui, l, search::Item::Pause, message);
            ui.separator();
            option_row(
                ui,
                t(l, "权限和功能引导", "Permissions and features"),
                "",
                |ui| {
                    if ui
                        .button(t(l, "重新打开引导", "Open setup"))
                        .icon(IconName::ExternalLink)
                        .small()
                        .clicked()
                    {
                        self.begin_setup();
                    }
                },
            );
        });
    }

    fn clipboard(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        let status = self.clipboard_status.as_ref();
        let mut enabled = status.is_some_and(|s| !s.paused);
        let label = t(l, "记录剪贴板内容", "Record clipboard history");
        rows(ui, |ui| {
            option_row(
                ui,
                label,
                t(
                    l,
                    "将复制的内容保存在本机。暂停后仍可搜索和复制已有记录。",
                    "Save items on this device. Pausing keeps existing entries available.",
                ),
                |ui| {
                    if status.is_none() {
                        ui.text(t(l, "读取中…", "Loading…")).muted().text_sm();
                    } else if self.service != crate::ClipboardService::Ready {
                        ui.text(self.service.label(l, false)).muted().text_sm();
                    } else if ui.switch(&mut enabled, "").aria_label(label).changed() {
                        *message = Some(Message::HistoryAction(
                            crisp_ipc::HistoryActionDto::SetPaused(!enabled),
                        ));
                    }
                },
            );
        });
        group_title(ui, t(l, "历史记录", "History"));
        let mut compact = self.preferences.controls.compact_history;
        rows(ui, |ui| {
            self.toggle_row(ui, l, search::Item::Startup, message);
            ui.separator();
            let density = t(l, "列表密度", "History density");
            option_row(ui, density, "", |ui| {
                let trigger = ui
                    .button(if compact {
                        t(l, "紧凑", "Compact")
                    } else {
                        t(l, "标准", "Standard")
                    })
                    .small()
                    .ghost()
                    .icon_end(IconName::ChevronUpDown)
                    .aria_label(density)
                    .response();
                ui.dropdown_menu(&trigger)
                    .align(cpui::Align::End)
                    .children(|ui| {
                        if ui.menu_item(t(l, "标准", "Standard")).clicked() {
                            compact = false;
                        }
                        if ui.menu_item(t(l, "紧凑", "Compact")).clicked() {
                            compact = true;
                        }
                    });
            });
            ui.separator();
            self.toggle_row(ui, l, search::Item::Hints, message);
        });
        if compact != self.preferences.controls.compact_history {
            self.preferences.controls.compact_history = compact;
            *message = Some(Message::UpdateUiPreferences(self.preferences.clone()));
        }

        group_title(ui, t(l, "智能粘贴", "Smart paste"));
        rows(ui, |ui| {
            option_row(
                ui,
                t(l, "终端", "Terminals"),
                t(
                    l,
                    "仅在识别到终端且图片仍由 Crisp 管理时提供临时路径。",
                    "A temporary path is available only for images still owned by Crisp in recognized terminals.",
                ),
                |ui| {
                    ui.text(t(l, "图片和 PNG 路径", "Image and PNG path"))
                        .muted();
                },
            );
            ui.separator();
            option_row(
                ui,
                t(l, "聊天和未知应用", "Chats and unknown apps"),
                "",
                |ui| {
                    ui.text(t(l, "仅图片", "Image only")).muted();
                },
            );
        });
        if let Some(s) = self.clipboard_status.as_ref()
            && s.smart_paste_owned
        {
            let label = match s.projection {
                crisp_core::ClipboardProjectionMode::ImageOnly => t(
                    l,
                    "当前剪贴板仅提供图片。",
                    "The clipboard currently provides an image only.",
                ),
                crisp_core::ClipboardProjectionMode::Terminal => t(
                    l,
                    "当前剪贴板可向终端提供 PNG 路径。",
                    "The clipboard can currently provide a PNG path to the terminal.",
                ),
                crisp_core::ClipboardProjectionMode::FileManager => t(
                    l,
                    "当前目标为文件管理器。",
                    "The current target is a file manager.",
                ),
            };
            ui.row()
                .w_fill()
                .px(14)
                .pt(8)
                .children(|ui| description(ui, label));
        }
    }

    fn mode_row(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        ui.row().w_fill().items_center().gap(3).children(|ui| {
            let label = t(l, "显示模式", "Mode");
            ui.text(label).w_fill();
            let mut mode = match self.preferences.theme {
                UiThemeDto::RicePaper => UiThemeDto::Light,
                UiThemeDto::DistantHills => UiThemeDto::Dark,
                other => other,
            };
            if segments(ui, label, &mut mode, |group| {
                group
                    .item(UiThemeDto::System, t(l, "跟随系统", "System"))
                    .min_w(68.);
                group
                    .item(UiThemeDto::Light, t(l, "浅色", "Light"))
                    .min_w(44.);
                group
                    .item(UiThemeDto::Dark, t(l, "深色", "Dark"))
                    .min_w(44.);
            }) {
                *message = Some(self.set_theme(mode));
            }
        });
    }

    fn density_row(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        let mut compact = self.preferences.controls.compact_history;
        ui.row().w_fill().items_center().children(|ui| {
            let label = t(l, "剪贴板列表密度", "History density");
            ui.text(label).w_fill();
            segments(ui, label, &mut compact, |g| {
                g.item(false, t(l, "标准", "Standard"));
                g.item(true, t(l, "紧凑", "Compact"));
            });
        });
        if compact != self.preferences.controls.compact_history {
            self.preferences.controls.compact_history = compact;
            *message = Some(Message::UpdateUiPreferences(self.preferences.clone()));
        }
    }

    fn theme_grid(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        ui.grid_cols(4).w_fill().gap(12).children(|ui| {
            for preset in [
                UiThemeDto::Light,
                UiThemeDto::RicePaper,
                UiThemeDto::Dark,
                UiThemeDto::DistantHills,
            ] {
                let selected = self.preferences.theme == preset;
                if theme_tile(ui, preset, i18n::theme_name(l, preset), selected) && !selected {
                    *message = Some(self.set_theme(preset));
                }
            }
        });
    }

    fn appearance(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        let c = ui.theme();
        caption(ui, t(l, "主题", "Theme"));
        card(ui, |ui| {
            self.mode_row(ui, l, message);
            ui.separator();
            self.theme_grid(ui, l, message);
        });
        caption(ui, t(l, "列表与提示", "Lists and hints"));
        card(ui, |ui| {
            self.density_row(ui, l, message);
            let mut hints = !self.preferences.controls.hide_key_hints;
            ui.separator();
            ui.row().w_fill().items_center().children(|ui| {
                let label = t(l, "显示快捷键提示", "Show shortcut hints");
                ui.text(label).w_fill();
                ui.switch(&mut hints, "").aria_label(label);
            });
            if hints == self.preferences.controls.hide_key_hints {
                self.preferences.controls.hide_key_hints = !hints;
                *message = Some(Message::UpdateUiPreferences(self.preferences.clone()));
            }
            ui.row()
                .w_fill()
                .h(if self.preferences.controls.compact_history {
                    40
                } else {
                    52
                })
                .items_center()
                .p(8)
                .gap(8)
                .rounded(8)
                .bg(c.surface)
                .children(|ui| {
                    ui.icon(IconName::Image).size(16).text_color(c.accent);
                    ui.text(t(l, "截图 · 示例", "Screenshot · Preview"))
                        .w_fill();
                    if hints {
                        theme::keycap(ui, "↵");
                    }
                });
        });
    }

    fn toolbar(&mut self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        use ToolbarPosition::*;
        let mut items = capsule::layout(&self.preferences);
        rows(ui, |ui| {
            self.toggle_row(ui, l, search::Item::Capture, message);
            ui.separator();
            self.snap_row(ui, l, message);
        });
        caption(ui, t(l, "截图工具栏", "Capture toolbar"));
        let mut changed = false;
        card(ui, |ui| {
            ui.row().w_fill().items_center().children(|ui| {
                ui.text(t(l, "选择一个工具或操作", "Choose a tool or action"))
                    .w_fill();
                if crate::icon_button(
                    ui,
                    IconName::RotateCcw,
                    t(l, "重置工具栏", "Reset toolbar"),
                    false,
                    false,
                ) {
                    self.preferences.controls.toolbar.clear();
                    self.preferences.hidden_tools.clear();
                    *message = Some(Message::UpdateUiPreferences(self.preferences.clone()));
                }
            });
            for tools in [true, false] {
                ui.flow().w_fill().gap(2).children(|ui| {
                    for &(button, id, pos) in &items {
                        if matches!(button, capsule::Button::SelectTool(_)) != tools {
                            continue;
                        }
                        let mut theme = ui.theme();
                        if pos == Hidden {
                            theme.foreground = theme.muted_foreground;
                        }
                        if ui.with_theme(theme, |ui| {
                            crate::icon_button(
                                ui,
                                button.icon(Watermark::Off),
                                button.label(l),
                                self.toolbar_item == id,
                                false,
                            )
                        }) {
                            self.toolbar_item = id;
                        }
                    }
                });
            }
            ui.separator();
            if let Some(index) = items.iter().position(|(_, id, _)| *id == self.toolbar_item) {
                let (button, _, mut position) = items[index];
                ui.row().w_fill().items_center().gap(4).children(|ui| {
                    ui.icon(button.icon(Watermark::Off)).size(16);
                    ui.text(button.label(l)).w_fill().truncate();
                    if segments(ui, t(l, "显示位置", "Position"), &mut position, |g| {
                        g.item(Bar, t(l, "外放", "Toolbar"));
                        g.item(Menu, t(l, "更多", "More"));
                        g.item(Hidden, t(l, "隐藏", "Hidden"));
                    }) {
                        items[index].2 = position;
                        changed = true;
                    }
                    for (delta, icon, label) in [
                        (-1, IconName::ArrowLeft, t(l, "前移", "Move earlier")),
                        (1, IconName::ArrowRight, t(l, "后移", "Move later")),
                    ] {
                        let next = (1..items.len())
                            .map(|n| index.saturating_add_signed(delta * n as isize))
                            .take_while(|&i| i != index && i < items.len())
                            .find(|&i| items[i].2 == position);
                        if crate::icon_button(
                            ui,
                            icon,
                            label,
                            false,
                            position == Hidden || next.is_none(),
                        ) && let Some(other) = next
                        {
                            items.swap(index, other);
                            changed = true;
                        }
                    }
                });
            }
            description(
                ui,
                t(
                    l,
                    "外放的按钮直接显示在选区下方。「更多」收进 ⋯。隐藏只移除按钮，快捷键仍然可用。",
                    "Toolbar buttons appear next to the selection. More moves them to ⋯. Hiding keeps their shortcuts active.",
                ),
            );
        });
        if changed {
            *message = Some(self.set_toolbar(items));
        }
        caption(ui, t(l, "实时预览", "Live preview"));
        let bar = capsule::Toolbar::new(&self.preferences);
        let p = crate::palette(ui);
        card(ui, |ui| {
            ui.flow()
                .w_fill()
                .bg(p.card_bg)
                .rounded(9)
                .p(4)
                .gap(2)
                .children(|ui| {
                    for &b in &bar.bar {
                        ui.column()
                            .w(24)
                            .h(26)
                            .items_center()
                            .justify_center()
                            .children(|ui| {
                                let ink = if b == capsule::Button::Copy {
                                    p.accent
                                } else {
                                    ui.theme().foreground
                                };
                                ui.icon(b.icon(Watermark::Off)).size(16).text_color(ink);
                            });
                    }
                });
            ui.row().w_fill().items_center().gap(7).children(|ui| {
                ui.text(t(l, "更多", "More")).muted().text_sm();
                ui.flow().w_fill().gap(7).children(|ui| {
                    for b in &bar.menu {
                        ui.icon(b.icon(Watermark::Off)).size(15);
                    }
                });
            });
        });
        description(
            ui,
            t(
                l,
                "保存 PNG 时由系统对话框选择位置。安全遮盖在导出时永久移除被盖住的像素。",
                "Choose a location in the Save PNG dialog. Secure redaction permanently removes the covered pixels on export.",
            ),
        );
    }

    fn rules(&self, ui: &mut Ui<'_>, l: Locale, message: &mut Option<Message>) {
        rows(ui, |ui| {
            let detail = if self.rules_loaded && self.rules.is_empty() {
                t(
                    l,
                    "本机还没有保存的规则。",
                    "No rules saved on this device.",
                )
            } else {
                t(
                    l,
                    "查看已保存的规则、触发条件和执行操作。",
                    "Review saved triggers and actions on this device.",
                )
            };
            option_row(
                ui,
                t(l, "本机动作规则", "Local action rules"),
                detail,
                |ui| {
                    if ui
                        .button(t(l, "加载规则", "Load rules"))
                        .icon(IconName::Refresh)
                        .small()
                        .clicked()
                    {
                        *message = Some(Message::SettingsRequest(SettingsRequest::ListActionRules));
                    }
                },
            );
        });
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
        self.permission.update(ui, &mut self.capabilities, true);
        card(ui, |ui| {
            let paused = self.clipboard_status.as_ref().is_some_and(|s| s.paused);
            let disabled = t(l, "已停用", "Disabled");
            let offline = matches!(
                self.service,
                crate::ClipboardService::Disabled | crate::ClipboardService::Unavailable
            );
            let labels = [
                self.preferences
                    .controls
                    .disable_capture
                    .then_some(disabled),
                None,
                Some(self.service.label(l, paused)),
                self.preferences
                    .controls
                    .disable_global_shortcuts
                    .then_some(disabled),
                offline.then_some(disabled),
                (!cfg!(feature = "vision")).then_some(t(
                    l,
                    "此版本未包含",
                    "Not included in this build",
                )),
            ];
            for (((en, access), zh), state) in self
                .matrix()
                .into_iter()
                .zip([
                    "屏幕截取",
                    "全屏覆盖层",
                    "剪贴板监听",
                    "全局快捷键",
                    "智能终端粘贴",
                    "离线文字识别",
                ])
                .zip(labels)
            {
                ui.row().w_fill().items_center().children(|ui| {
                    ui.text(t(l, zh, en)).w_fill();
                    ui.badge(state.unwrap_or_else(|| i18n::availability_label(l, access)))
                        .when(state.is_none() && access == Availability::Available, |b| {
                            b.success()
                        })
                        .when(
                            state.is_none() && access == Availability::NeedsPermission,
                            |b| b.warning(),
                        );
                });
            }
            ui.separator();
            if cfg!(target_os = "macos") {
                if ui
                    .button(t(l, "打开录屏设置", "Open Screen Recording Settings"))
                    .icon(IconName::ExternalLink)
                    .small()
                    .clicked()
                {
                    self.permission.request(ui, PermissionPane::ScreenRecording);
                }
                ui.separator();
                ui.row().w_fill().items_center().children(|ui| {
                    ui.text(t(l, "控件吸附（可选）", "Control snapping (optional)"))
                        .w_fill();
                    if self.permission.accessibility == Availability::NeedsPermission {
                        ui.text(t(l, "未开启", "Off")).muted().text_sm();
                    } else {
                        Permissions::status(ui, l, self.permission.accessibility);
                    }
                });
                description(
                    ui,
                    t(
                        l,
                        "允许辅助功能后，智能模式还可读取其他应用的按钮和输入框边界。识别可见边界、手动框选和长截图无需此权限。",
                        "Accessibility lets Smart read button and field bounds in other apps. Visible edge detection, manual selection and scrolling capture work without it.",
                    ),
                );
                if ui
                    .button(t(l, "打开辅助功能设置", "Open Accessibility Settings"))
                    .icon(IconName::ExternalLink)
                    .small()
                    .clicked()
                {
                    self.permission.request(ui, PermissionPane::Accessibility);
                }
            }
            self.permission.check_again(ui, l);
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
            panel.0.preferences.language = UiLanguageDto::En;
            let mut ctx = Context::new(Theme::light());
            ctx.frame(&mut screen, &mut panel);
            let button = ctx
                .accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("Open Privacy Settings"));
            assert_eq!(
                button,
                cfg!(target_os = "macos") && screen_capture == NeedsPermission
            );
            assert_eq!(panel.0.capabilities, caps);
            assert!(panel.0.permission.problem(Locale::En).is_none());
        }
    }
}
