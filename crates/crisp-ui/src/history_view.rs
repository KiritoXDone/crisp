//! The agent owns the clipboard and storage. Only the interactive host reads
//! the shared channel, so opening history never races a snapshot handle.
mod actions;
mod feed;
mod header;
mod launcher;
mod organization;
mod preview;
mod sidebar;
pub(crate) use preview::TEXT_COMMANDS;
mod swatch;
use crate::{
    i18n::{Locale, t},
    icon_button, locale,
};
use cpui::{IconName, Key, Options, Shortcut, Ui};
use crisp_core::{EventId, HistoryCollection as Collection, SessionId};
use crisp_ipc::{
    Channel, Frame, HistoryActionDto as Action, HistoryCursorDto, HistoryHitDto, HistorySearchDto,
    MAX_QUERY_BYTES, Message,
};
use crisp_ipc::{HistoryOrgRequest as Request, HistoryOrgResponse as Reply};
pub use organization::{Organization, TRANSFORMS};
use std::{
    io,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
pub use swatch::parse_color_swatch;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Favorites,
    Substring,
    Semantic,
}

#[derive(Clone, Copy)]
enum AfterAction {
    Copy { close: bool },
    SetPaused,
    Refresh,
}

// The picker starts as one column. Only user-requested panes occupy space.
const ICON_RAIL: f32 = 44.;
const SPLIT_MIN: f32 = 550.;
const FULL_RAIL_MIN: f32 = 680.;

pub struct HistoryView {
    collection: Collection,
    compact: bool,
    sidebar_visible: bool,
    preview_visible: bool,
    navigation_query: String,
    show_navigation_filter: bool,
    navigation_focused: bool,
    hide_hints: bool,
    feed: feed::Feed,
    launcher: Option<launcher::Launcher>,
    language: Locale,
    pub(crate) open_view: Option<(u64, Message)>,
    org: Organization,
    preview: preview::Preview,
    writer: Channel,
    session: SessionId,
    query: String,
    filter: Filter,
    hits: Vec<HistoryHitDto>,
    cursor: Option<HistoryCursorDto>,
    selected: usize,
    // A refresh may reorder rows, including immediately after a successful copy.
    // Keep the target and previous page depth until the replacement results arrive.
    replacing: bool,
    restore_selection: Option<feed::Selection>,
    reveal: bool,
    paused: bool,
    service: crate::ClipboardService,
    total: Option<u64>,
    status: Option<u64>,
    search: Option<u64>,
    action: Option<(u64, AfterAction)>,
    pending_delete: Option<(EventId, String)>,
    notice: Option<(Instant, String)>,
    closed: bool,
}

impl HistoryView {
    pub fn new(channel: &Channel, session: SessionId) -> io::Result<Self> {
        let mut view = Self {
            open_view: None,
            compact: false,
            sidebar_visible: false,
            preview_visible: false,
            navigation_query: String::new(),
            show_navigation_filter: false,
            navigation_focused: false,
            hide_hints: false,
            org: Organization::default(),
            preview: preview::Preview::default(),
            writer: channel.try_clone()?,
            session,
            query: String::new(),
            filter: Filter::All,
            hits: Vec::new(),
            cursor: None,
            selected: 0,
            replacing: false,
            restore_selection: None,
            reveal: false,
            paused: false,
            service: Default::default(),
            total: None,
            collection: Collection::All,
            feed: feed::Feed::default(),
            launcher: None,
            language: Locale::En,
            status: None,
            search: None,
            action: None,
            pending_delete: None,
            notice: None,
            closed: false,
        };
        view.status = Some(view.send(Message::ClipboardStatusRequest)?);
        view.refresh()?;
        Ok(view)
    }

    pub fn options() -> Options {
        crate::theme::window("Clipboard history")
            .size(448, 480)
            .min_size(388, 360)
    }

    pub fn history_card_layout(&self) -> bool {
        false
    }

    // Older hosts may still send the grid preference. Never write it back.
    pub fn set_card_layout(&mut self, _cards: bool) {}
    pub fn toggle_card_layout(&mut self) {}

    pub fn hits(&self) -> &[HistoryHitDto] {
        &self.hits
    }
    pub fn selected(&self) -> Option<&HistoryHitDto> {
        self.hits.get(self.selected)
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn next_cursor(&self) -> Option<HistoryCursorDto> {
        self.cursor
    }
    pub fn closed(&self) -> bool {
        self.closed
    }

    fn write(&self, request_id: u64, message: Message) -> io::Result<()> {
        Frame {
            request_id,
            session_id: self.session,
            message,
        }
        .write(&self.writer)
    }

    pub(crate) const UI_REQUEST: u64 = 1 << 63;

    pub(crate) fn next_id() -> u64 {
        // Never reuse an outstanding ID when history is closed and reopened.
        static NEXT: AtomicU64 = AtomicU64::new(HistoryView::UI_REQUEST);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn send(&self, message: Message) -> io::Result<u64> {
        let id = Self::next_id();
        self.write(id, message)?;
        Ok(id)
    }

    fn cancel_search(&mut self) -> io::Result<()> {
        if let Some(id) = self.search.take() {
            self.write(id, Message::HistorySearchCancel)?;
        }
        Ok(())
    }

    pub fn close(&mut self) -> io::Result<()> {
        self.feed.thumbnails.clear();
        self.preview.image = None;
        self.closed = true;
        self.cancel_search()?;
        Ok(())
    }

    pub fn set_query(&mut self, query: String, filter: Filter) -> io::Result<()> {
        if query.len() > MAX_QUERY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "query exceeds the IPC byte limit",
            ));
        }
        self.org.special = None;
        self.collection = if filter == Filter::Favorites {
            Collection::Favorites
        } else {
            Collection::All
        };
        self.start_search(
            query,
            if filter == Filter::Favorites {
                Filter::All
            } else {
                filter
            },
        )
    }

    fn start_search(&mut self, query: String, filter: Filter) -> io::Result<()> {
        self.query = query;
        self.filter = filter;
        self.notice = None;
        if filter == Filter::Semantic {
            self.org.tag = None;
            self.org.folder = None;
        }
        self.reload(false)
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        self.reload(true)
    }

    // An agent broadcast can precede the acknowledgement on the same
    // channel. Do not cancel the newer read just to request it again.
    fn refresh_after(&mut self, mutation: u64) -> io::Result<()> {
        if self.search.is_none_or(|request| request < mutation) {
            self.refresh()?;
        }
        Ok(())
    }

    fn reload(&mut self, preserve_selection: bool) -> io::Result<()> {
        self.cancel_search()?;
        // An unsolicited update must not blank the list or tear down the
        // current editor while the agent is still assembling the first page.
        self.replacing = preserve_selection && self.selected().is_some();
        if self.replacing {
            self.cursor = None;
        } else {
            if !preserve_selection {
                self.restore_selection = None;
            }
            self.clear_results();
        }
        if self.org.snippets_open() {
            return self.organize(Request::ListSnippets);
        }
        if self.filter == Filter::Semantic {
            if self.query.trim().is_empty() || self.query.chars().any(char::is_control) {
                self.notify(
                    t(
                        self.language,
                        "输入短语开始语义搜索",
                        "Type a phrase for semantic search",
                    )
                    .into(),
                );
                return Ok(());
            }
            self.notice = None;
            return self.fetch_semantic(64);
        }
        self.fetch(None)
    }

    pub fn load_more(&mut self) -> io::Result<()> {
        if self.search.is_none()
            && let Some(cursor) = self.cursor
        {
            self.fetch(Some(cursor))?;
        }
        Ok(())
    }

    fn fetch(&mut self, cursor: Option<HistoryCursorDto>) -> io::Result<()> {
        use crisp_ipc::HistoryScopeDto as Scope;
        let search = HistorySearchDto {
            query: self.query.clone(),
            substring: self.filter == Filter::Substring,
            favorites_only: self.collection == Collection::Favorites,
            tag: self.org.tag.clone(),
            folder_id: self.org.folder,
            limit: 64,
            cursor,
        };
        let scope = match self.collection {
            _ if self.org.queue_open() => Some(Scope::Queue),
            Collection::Images => Some(Scope::Images),
            Collection::Text => Some(Scope::Text),
            Collection::All | Collection::Favorites => None,
        };
        self.search = Some(self.send(match scope {
            Some(scope) => Message::HistoryBrowse { scope, search },
            None => Message::HistorySearch(search),
        })?);
        Ok(())
    }

    pub fn set_sidebar_visible(&mut self, visible: bool) {
        if self.sidebar_visible == visible {
            return;
        }
        self.sidebar_visible = visible;
        self.navigation_focused = false;
        self.show_navigation_filter = false;
        self.navigation_query.clear();
        self.reveal = true;
    }

    pub fn set_preview_visible(&mut self, visible: bool) {
        if self.preview_visible == visible {
            return;
        }
        self.preview_visible = visible;
        self.reveal = true;
        if visible {
            self.load_preview_image();
        } else {
            self.preview.image = None;
            // Never copy a transform that is no longer visible to the user.
            self.preview.drawer = None;
            self.preview.transform = None;
            self.org.clear_transform();
        }
    }

    fn toggle_preview(&mut self, ui: &mut Ui<'_>) {
        ui.clear_focus();
        self.set_preview_visible(!self.preview_visible);
        ui.request_repaint();
    }

    pub fn move_selection(&mut self, delta: isize) {
        let index = self
            .selected
            .saturating_add_signed(delta)
            .min(self.hits.len().saturating_sub(1));
        self.select(index);
        self.reveal = true;
    }

    pub fn act(&mut self, action: Action) -> io::Result<()> {
        if self.action.is_some() || self.org.popping() || self.pending_delete.is_some() {
            return Ok(());
        }
        if let Action::Delete { event_id } = action {
            // A history refresh can replace or reorder the rows behind the dialog.
            if let Some(hit) = self.hits.iter().find(|hit| hit.event_id == event_id) {
                let mut title = entry_title(hit, self.language).chars();
                let mut label: String = title.by_ref().take(22).collect();
                if title.next().is_some() {
                    label.push('…');
                }
                self.pending_delete = Some((event_id, label));
            }
            return Ok(());
        }
        let after = match action {
            Action::Paste { .. } => AfterAction::Copy { close: true },
            Action::Copy { .. } | Action::CopyTransformed { .. } | Action::CopyPath { .. } => {
                AfterAction::Copy { close: false }
            }
            Action::SetPaused(_) => AfterAction::SetPaused,
            _ => AfterAction::Refresh,
        };
        self.send_action(action, after)
    }

    fn send_action(&mut self, action: Action, after: AfterAction) -> io::Result<()> {
        self.action = Some((self.send(Message::HistoryAction(action))?, after));
        Ok(())
    }

    fn confirm_delete(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        let Some((id, label)) = &self.pending_delete else {
            return Ok(());
        };
        let event_id = *id;
        ui.open_dialog("delete-entry");
        let confirmed = ui
            .alert_dialog("delete-entry", t(l, "删除这条记录？", "Delete this entry?"))
            .description(format_args!(
                "{label}\n{}",
                t(l, "此操作无法撤销。", "This cannot be undone.")
            ))
            .confirm(t(l, "确认删除", "Confirm delete"))
            .danger()
            .confirmed();
        if confirmed || ui.dialog_dismissed("delete-entry") {
            self.pending_delete = None;
        }
        if confirmed {
            self.send_action(Action::Delete { event_id }, AfterAction::Refresh)?;
        }
        Ok(())
    }

    pub fn paste(&mut self, plain_text: bool) -> io::Result<()> {
        if let Some(hit) = self.selected() {
            self.act(Action::Paste {
                event_id: hit.event_id,
                plain_text,
            })?;
        }
        Ok(())
    }

    /// Late replies from a cancelled search, old page or closed window are ignored.
    pub fn handle(&mut self, frame: Frame) -> io::Result<()> {
        if frame.session_id != self.session {
            return Err(io::Error::other("wrong history session"));
        }
        if self.closed {
            return Ok(());
        }
        let id = frame.request_id;
        if self.launcher_reply(id, &frame.message) {
            return Ok(());
        }
        match frame.message {
            Message::ClipboardMonitorOffline { status, disabled } if self.status == Some(id) => {
                self.status = None;
                self.service = crate::ClipboardService::offline(disabled);
                self.total.get_or_insert(status.total_events);
            }
            Message::ClipboardStatusResponse(status) if self.status == Some(id) => {
                self.status = None;
                self.service = crate::ClipboardService::Ready;
                if self.total.is_none() {
                    self.paused = status.paused;
                    self.total = Some(status.total_events);
                }
            }
            Message::HistoryOrgResponse(response) => self.response(id, response)?,
            Message::HistorySearchResults(page)
                if self.filter != Filter::Semantic && self.search == Some(id) =>
            {
                self.search = None;
                self.cursor = page.next_cursor;
                self.total = Some(page.total_events);
                self.paused = page.paused;
                self.append_hits(page.hits)?;
            }
            Message::HistoryActionResult(result)
                if self.action.is_some_and(|(current, _)| current == id) =>
            {
                let (_, after) = self.action.take().unwrap();
                self.paused = result.paused;
                if result.ok {
                    match after {
                        AfterAction::Copy { close: true } => self.close()?,
                        AfterAction::Copy { close: false } => {
                            self.notify(t(self.language, "已复制", "Copied").into())
                        }
                        AfterAction::SetPaused => self.notify(result.message),
                        AfterAction::Refresh => {
                            self.notify(result.message);
                            self.refresh_after(id)?;
                        }
                    }
                } else {
                    self.notify(result.message);
                }
            }
            Message::HistoryChanged => {
                self.request_recents()?;
                self.total = None;
                self.status = Some(self.send(Message::ClipboardStatusRequest)?);
                // Refresh auxiliary data only when a view consumes it. Ordinary
                // copies should not read every folder, tag or queue entry.
                self.org.initialized = false;
                self.refresh()?;
            }
            Message::Error(code) => {
                let mut reason = t(self.language, "历史记录请求失败", "History request failed");
                if let Some((current, after)) = self.action
                    && current == id
                {
                    self.action = None;
                    if matches!(after, AfterAction::Copy { .. }) {
                        reason = t(self.language, "复制失败", "Copy failed");
                    }
                } else if self.search == Some(id) {
                    self.search = None;
                    if self.replacing {
                        // A failed revalidation must not keep deleted or expired entries.
                        self.clear_results();
                    }
                    // Do not retry a failed keyset page on every frame.
                    self.cursor = None;
                    self.restore_selection = None;
                } else if self.status == Some(id) {
                    self.status = None;
                    self.service = crate::ClipboardService::Unknown;
                } else {
                    match self.org.take(id) {
                        None => return Ok(()),
                        Some(Request::QueuePopNext) => {
                            reason = t(self.language, "复制失败", "Copy failed");
                        }
                        Some(Request::ApplyTransform { .. }) => {
                            self.preview.transform = None;
                            self.notify(
                                t(
                                    self.language,
                                    "处理失败，已保留原文",
                                    "Transform failed. Original unchanged.",
                                )
                                .into(),
                            );
                            return Ok(());
                        }
                        Some(Request::GetFormats(_) | Request::GetTimeline(_)) => {
                            self.preview.inspected = None
                        }
                        _ => {}
                    }
                }
                self.notify(format!("{reason} ({code:?})"));
            }
            _ => {}
        }
        Ok(())
    }

    fn clear_results(&mut self) {
        self.replacing = false;
        self.hits.clear();
        self.selected = 0;
        self.reveal = false;
        self.cursor = None;
        self.feed.reset();
        self.org.clear_details();
        self.preview.reset();
    }

    pub fn show(&mut self, ui: &mut Ui<'_>) -> io::Result<()> {
        self.workbench(ui, 0, &Default::default())
    }

    pub(crate) fn show_with_tag(
        &mut self,
        ui: &mut Ui<'_>,
        tag: u32,
        controls: &crisp_ipc::UiControlsDto,
    ) -> io::Result<()> {
        // The interactive host owns the channel reader for auxiliary requests.
        // Standalone embedders can request these explicitly via organize().
        if !self.org.initialized
            && (self.sidebar_visible
                || self.org.grouped()
                || self.preview.drawer == Some(preview::Drawer::Organize))
        {
            self.organize(Request::QueueStatus)?;
            self.organize(Request::ListFolders)?;
            self.organize(Request::ListTags)?;
            self.org.initialized = true;
        }
        self.workbench(ui, tag, controls)
    }

    fn workbench(
        &mut self,
        ui: &mut Ui<'_>,
        tag: u32,
        controls: &crisp_ipc::UiControlsDto,
    ) -> io::Result<()> {
        self.compact = controls.compact_history;
        self.hide_hints = controls.hide_key_hints;
        let keys = if self.pending_delete.is_some() {
            Default::default()
        } else {
            crate::commands::Keys::new(ui, controls, "history")
        };
        if self.closed {
            return Ok(());
        }
        let l = locale(ui);
        self.language = l;
        if self.launcher.is_some() {
            return self.show_launcher(ui, l, keys, controls);
        }
        if self.pending_delete.is_none() && ui.input().preedit.is_empty() {
            if keys.hit("launcher", ui.shortcut_pressed(Shortcut::command('l'))) {
                self.open_launcher()?;
                ui.clear_focus();
                ui.request_repaint();
                return Ok(());
            }
            if keys.hit("settings", ui.shortcut_pressed(Shortcut::command(','))) {
                self.open_view = Some((Self::next_id(), Message::SettingsOpen));
            }
        }
        if self.pending_delete.is_none()
            && ui.input().preedit.is_empty()
            && ui.key_pressed(Key::Escape)
        {
            // CPUI consumes Escape first for popovers and IME composition.
            ui.take_key(Key::Escape);
            if self.navigation_focused {
                self.navigation_query.clear();
                self.navigation_focused = false;
                ui.clear_focus();
            } else if self.preview.drawer.take().is_none() {
                if self.preview_visible {
                    self.set_preview_visible(false);
                } else if self.sidebar_visible && ui.window_size().0 < FULL_RAIL_MIN {
                    self.set_sidebar_visible(false);
                } else if self.org.snippets_open() {
                    if self.org.snippet_query.is_empty() {
                        return self.close();
                    }
                    self.org.snippet_query.clear();
                } else if !self.query.is_empty() {
                    self.start_search(String::new(), Filter::All)?;
                } else {
                    return self.close();
                }
            }
        }
        let p = crate::palette(ui);
        let chrome = cpui::Theme {
            surface: p.elev_bg,
            font_size_sm: 12.,
            control_height_sm: 26.,
            spacing: 4.,
            ..ui.theme()
        };
        if keys.on("sidebar") {
            self.toggle_sidebar(ui);
        }
        if !self.org.snippets_open() && !self.navigation_focused && self.selected().is_some() {
            self.preview_shortcut(ui, l, keys);
        }
        if matches!(keys.command, Some("info" | "tags" | "transform"))
            || TEXT_COMMANDS.iter().any(|(id, ..)| keys.on(id))
        {
            self.set_preview_visible(true);
        }
        ui.with_theme(chrome, |ui| {
            let w = ui.window_size().0;
            if w < FULL_RAIL_MIN && self.preview_visible {
                self.set_sidebar_visible(false);
            }
            use crate::theme::workspace::{self, GAP, MARGIN};
            let panel = self.sidebar_visible.then_some(if w < FULL_RAIL_MIN {
                164.
            } else {
                (w * 0.25).round().clamp(172., 210.)
            });
            let rail = panel.map_or(ICON_RAIL, |width| width + GAP);
            workspace::show(ui, panel, |ui| {
                self.toolbar(ui, l, keys, panel)?;
                if self.closed {
                    return Ok(());
                }
                ui.row().fill().px(MARGIN).gap(0).children(|ui| {
                    if let Some(width) = panel {
                        self.sidebar(ui, l, width, keys)?;
                        ui.row().w(GAP).children(|_| {});
                    } else {
                        self.sidebar(ui, l, ICON_RAIL - 1., keys)?;
                        divider(ui);
                    }
                    ui.key("history-body", |ui| {
                        self.body(ui, tag, keys, controls, w - 2. * MARGIN - rail)
                    })
                })?;
                self.show_notice(ui, MARGIN + rail);
                Ok::<_, io::Error>(())
            })
        })?;
        // Let focused inputs, buttons, popups and IME composition claim Space first.
        if self.pending_delete.is_none()
            && !self.navigation_focused
            && ui.window_focused()
            && ui.input().preedit.is_empty()
            && keys.hit("preview", ui.key_pressed(Key::Space))
            && (self.preview_visible
                || if self.org.snippets_open() {
                    self.org.selected_snippet.is_some()
                } else {
                    self.selected().is_some()
                })
        {
            self.toggle_preview(ui);
        }
        self.confirm_delete(ui, l)
    }

    fn toggle_sidebar(&mut self, ui: &mut Ui<'_>) {
        if ui.window_size().0 < FULL_RAIL_MIN && self.preview_visible {
            self.set_preview_visible(false);
            self.set_sidebar_visible(true);
        } else {
            self.set_sidebar_visible(!self.sidebar_visible);
        }
        ui.clear_focus();
        ui.request_repaint();
    }

    fn body(
        &mut self,
        ui: &mut Ui<'_>,
        tag: u32,
        keys: crate::commands::Keys<'_>,
        controls: &crisp_ipc::UiControlsDto,
        width: f32,
    ) -> io::Result<()> {
        let l = self.language;
        let show_preview = self.preview_visible;
        let split = show_preview && width >= SPLIT_MIN;
        let show_list = !show_preview || split;
        let list_width = if split {
            (width * 0.41).round()
        } else if show_list {
            width
        } else {
            0.
        };
        if show_list {
            let dated = self.sidebar_visible && !self.org.queue_open() && !split;
            ui.column()
                .w(list_width)
                .h_fill()
                .gap(0)
                .px(if dated { 12 } else { 7 })
                .pt(if dated { 0 } else { 6 })
                .pb(6)
                .overflow_hidden()
                .children(|ui| -> io::Result<()> {
                    if self.org.snippets_open() {
                        self.snippets(ui, l, keys, true)?;
                    } else {
                        if self.org.queue_open() {
                            self.queue_actions(ui, l)?;
                        }
                        self.results(ui, l, keys, controls)?;
                    }
                    Ok(())
                })?;
        } else if self.org.snippets_open() {
            self.snippets(ui, l, keys, false)?;
        } else {
            self.feed.restore_top = true;
        }
        if split {
            divider(ui);
        }
        if show_preview {
            // A long unbroken word must wrap instead of growing the pane.
            let inspector_width = width - list_width - if split { 1. } else { 0. };
            ui.column()
                .w(inspector_width)
                .h_fill()
                .gap(0)
                .overflow_hidden()
                .children(|ui| self.inspector(ui, tag, l, keys, split))?;
        }
        Ok(())
    }

    fn notify(&mut self, text: String) {
        self.notice =
            (!text.trim().is_empty()).then(|| (Instant::now() + Duration::from_millis(2200), text));
    }

    fn show_notice(&mut self, ui: &mut Ui<'_>, rail: f32) {
        let Some((until, text)) = &self.notice else {
            return;
        };
        let Some(left) = until.checked_duration_since(Instant::now()) else {
            self.notice = None;
            return;
        };
        ui.request_repaint_after(left);
        let (w, h) = ui.window_size();
        let border = ui.theme().border;
        ui.overlay(cpui::Place::At(rail + 20., (h - 48.).max(0.)))
            .max_w((w - rail - 40.).min(440.))
            .bg_surface()
            .border(1, border)
            .rounded(8)
            .px(12)
            .py(7)
            .children(|ui| {
                ui.text(text).text_sm().truncate();
            });
    }
}

fn divider(ui: &mut Ui<'_>) {
    let color = crate::palette(ui).hairline;
    ui.column().w(1).h_fill().bg(color).children(|_| {});
}

fn hairline(ui: &mut Ui<'_>) {
    let color = ui.theme().border;
    ui.row().w_fill().h(1).bg(color).children(|_| {});
}

fn entry_title(hit: &HistoryHitDto, l: Locale) -> &str {
    hit.preview_text
        .lines()
        .find(|v| !v.trim().is_empty())
        .unwrap_or_else(|| {
            if hit.has_image {
                t(l, "图像", "Image")
            } else {
                t(l, "剪贴板项目", "Clipboard item")
            }
        })
}

fn source(hit: &HistoryHitDto, l: Locale) -> &str {
    hit.source_app
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(t(l, "来源未知", "Unknown source"))
}
