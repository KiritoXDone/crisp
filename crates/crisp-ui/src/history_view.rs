//! The agent owns the clipboard and storage. Only the interactive host reads
//! the shared channel, so opening history never races a snapshot handle.
mod feed;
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
use crisp_core::{EventId, SessionId};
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Collection {
    All,
    Favorites,
    Images,
    Text,
}

#[derive(Clone, Copy)]
enum AfterAction {
    Copy { close: bool },
    SetPaused,
    Refresh,
}

pub struct HistoryView {
    collection: Collection,
    compact: bool,
    sidebar_visible: bool,
    preview_visible: bool,
    navigation_query: String,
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
    restore_selection: Option<(EventId, usize)>,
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
            sidebar_visible: true,
            preview_visible: false,
            navigation_query: String::new(),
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
        Options::new("Clipboard history")
            .size(920, 600)
            .min_size(760, 480)
            .decorations(!crate::CLIENT_CAPTIONS)
            .integrated_title_bar(true)
            .centered()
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

    fn reload(&mut self, preserve_selection: bool) -> io::Result<()> {
        if !preserve_selection {
            self.restore_selection = None;
        } else if let Some(hit) = self.selected() {
            // Bursts of HistoryChanged can cancel a request while hits is empty.
            // In that case retain the target from the first refresh.
            self.restore_selection = Some((hit.event_id, self.feed.pages));
        }
        self.cancel_search()?;
        self.clear_results();
        if self.org.queue_open() && self.org.queue.is_empty() {
            return Ok(());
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
        let id = self.send(Message::HistorySearch(HistorySearchDto {
            query: self.query.clone(),
            substring: self.filter == Filter::Substring,
            favorites_only: self.collection == Collection::Favorites,
            tag: self.org.tag.clone(),
            folder_id: self.org.folder,
            limit: 64,
            cursor,
        }))?;
        self.search = Some(id);
        Ok(())
    }

    pub fn set_preview_visible(&mut self, visible: bool) {
        if self.preview_visible == visible {
            return;
        }
        self.preview_visible = visible;
        self.reveal = true;
        if !visible {
            // Never copy a transform that is no longer visible to the user.
            self.preview.drawer = None;
            self.preview.transform = None;
            self.org.clear_transform();
        }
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

    pub fn toggle_paused(&mut self) -> io::Result<()> {
        if self.service != crate::ClipboardService::Ready {
            return Ok(());
        }
        self.act(Action::SetPaused(!self.paused))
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
                            self.refresh()?;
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
                if self.org.initialized {
                    self.organize(Request::ListTags)?;
                }
                self.refresh()?;
            }
            Message::Error(code) => {
                if let Some((current, after)) = self.action
                    && current == id
                {
                    self.action = None;
                    if matches!(after, AfterAction::Copy { .. }) {
                        self.notify(format!(
                            "{} ({code:?})",
                            t(self.language, "复制失败", "Copy failed")
                        ));
                        return Ok(());
                    }
                } else if self.search == Some(id) {
                    self.search = None;
                    // Do not retry a failed keyset page on every frame.
                    self.cursor = None;
                    self.restore_selection = None;
                } else if self.status == Some(id) {
                    self.status = None;
                    self.service = crate::ClipboardService::Unknown;
                } else {
                    match self.org.take(id) {
                        None => return Ok(()),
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
                self.notify(format!(
                    "{} ({code:?})",
                    t(self.language, "历史记录请求失败", "History request failed")
                ));
            }
            _ => {}
        }
        Ok(())
    }

    fn clear_results(&mut self) {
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
        if !self.org.initialized {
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
        if self.pending_delete.is_none()
            && ui.input().preedit.is_empty()
            && ui.key_pressed(Key::Escape)
        {
            // CPUI consumes Escape first for popovers and IME composition.
            ui.take_key(Key::Escape);
            if self.navigation_focused && !self.navigation_query.is_empty() {
                self.navigation_query.clear();
            } else if self.preview.drawer.take().is_none() {
                if self.preview_visible {
                    self.set_preview_visible(false);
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
            self.sidebar_visible = !self.sidebar_visible;
        }
        if !self.org.snippets_open() && !self.navigation_focused && self.selected().is_some() {
            self.preview_shortcut(ui, l, keys);
        }
        if keys.on("preview") {
            self.set_preview_visible(!self.preview_visible);
        } else if matches!(keys.command, Some("info" | "tags" | "transform"))
            || TEXT_COMMANDS.iter().any(|(id, ..)| keys.on(id))
        {
            self.set_preview_visible(true);
        }
        ui.with_theme(chrome, |ui| {
            ui.row().fill().bg(p.card_bg).gap(0).children(|ui| {
                let w = ui.window_size().0;
                let expanded = self.sidebar_visible;
                let captions = crate::theme::captions(ui);
                let rail = if expanded {
                    (w * 0.25).round().clamp(172., 210.)
                } else {
                    0.
                };
                if expanded {
                    self.sidebar(ui, l, rail - 1., keys, captions.left)?;
                    ui.column().w(1).h_fill().bg(p.hairline).children(|_| {});
                } else {
                    self.navigation_focused = false;
                }
                ui.column().fill().gap(0).children(|ui| {
                    self.toolbar(ui, l, keys, controls, expanded, captions)?;
                    if self.closed {
                        return Ok(());
                    }
                    if self.preview_visible {
                        self.preview_toolbar(ui, l, keys)?;
                    } else if !expanded {
                        self.scopes(ui, l)?;
                    }
                    let split = self.preview_visible;
                    let list_width = if split {
                        ((w - rail) * 0.41).round()
                    } else {
                        w - rail
                    };
                    ui.key("history-body", |ui| {
                        ui.row().fill().gap(0).children(|ui| -> io::Result<()> {
                            ui.column()
                                .w(list_width)
                                .h_fill()
                                .gap(0)
                                .when(split, |s| s.pl(14).pr(10).pt(10))
                                .when(!split, |s| s.px(20).pb(6))
                                .overflow_hidden()
                                .children(|ui| -> io::Result<()> {
                                    if self.org.snippets_open() {
                                        self.snippets(ui, l, keys)?;
                                    } else {
                                        if self.org.queue_open() {
                                            self.queue_actions(ui, l)?;
                                        }
                                        self.results(ui, l, keys, controls)?;
                                    }
                                    Ok(())
                                })?;
                            if split {
                                ui.column().w(1).h_fill().bg(p.hairline).children(|_| {});
                                // Keep a long unbroken word from setting the inspector's
                                // minimum width. Its selectable text wraps inside this column.
                                ui.column()
                                    .w((w - rail - list_width - 1.).max(0.))
                                    .h_fill()
                                    .gap(0)
                                    .overflow_hidden()
                                    .children(|ui| self.inspector(ui, tag, l, keys))?;
                            }
                            Ok(())
                        })
                    })?;
                    self.show_notice(ui, rail);
                    Ok::<_, io::Error>(())
                })
            })
        })?;
        self.confirm_delete(ui, l)
    }

    fn preview_toolbar(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        keys: crate::commands::Keys<'_>,
    ) -> io::Result<()> {
        let mut refresh = false;
        ui.row()
            .w_fill()
            .h(43)
            .px(20)
            .gap(8)
            .items_center()
            .children(|ui| -> io::Result<()> {
                self.groups(ui, l)?;
                refresh = icon_button(
                    ui,
                    IconName::Refresh,
                    t(l, "刷新记录", "Refresh history"),
                    false,
                    false,
                );
                ui.spacer();
                ui.row()
                    .gap(4)
                    .items_center()
                    .disabled(self.action.is_some() || self.org.popping())
                    .children(|ui| self.preview_actions(ui, l, keys))
            })?;
        hairline(ui);
        if refresh {
            self.refresh()?;
        }
        Ok(())
    }

    fn preview_button(&mut self, ui: &mut Ui<'_>, l: Locale) {
        let label = if self.preview_visible {
            t(l, "收起预览", "Hide preview")
        } else {
            t(l, "显示预览", "Show preview")
        };
        let disabled =
            !self.preview_visible && !self.org.snippets_open() && self.selected().is_none();
        if icon_button(
            ui,
            IconName::PanelRight,
            label,
            self.preview_visible,
            disabled,
        ) {
            // Enter must still act on the selected record after a mouse toggle.
            ui.clear_focus();
            self.set_preview_visible(!self.preview_visible);
            ui.request_repaint();
        }
    }

    fn toolbar(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        keys: crate::commands::Keys<'_>,
        controls: &crisp_ipc::UiControlsDto,
        expanded: bool,
        captions: crate::theme::caption::Captions,
    ) -> io::Result<()> {
        let snippets = self.org.snippets_open();
        let mut query = if snippets {
            self.org.snippet_query.clone()
        } else {
            self.query.clone()
        };
        let bar = ui.title_bar_insets();
        let client = crate::theme::client_title_bar(bar);
        let left = if expanded {
            20.
        } else if client {
            12.
        } else {
            bar.left.max(20.)
        };
        let right = if client { 12. } else { bar.right.max(16.) };
        let p = crate::palette(ui);
        let search = ui
            .row()
            .w_fill()
            .min_h(if client { 52. } else { bar.height.max(46.) })
            .items_center()
            .pl(left)
            .pr(right)
            .drag_window()
            .gap(5)
            .children(|ui| {
                if !expanded {
                    captions.left.show(ui, l);
                }
                if !expanded
                    && icon_button(
                        ui,
                        IconName::SidebarCollapsed,
                        t(l, "展开侧栏", "Show sidebar"),
                        false,
                        false,
                    )
                {
                    self.sidebar_visible = true;
                }
                let show_status = self.service != crate::ClipboardService::Unknown
                    && (self.service != crate::ClipboardService::Ready || self.paused);
                if !(show_status || client) || ui.window_size().0 >= 900. {
                    ui.text(t(l, "剪贴板", "Clipboard")).muted();
                    ui.icon(IconName::ChevronRight).size(13).text_color(p.dim);
                }
                if expanded && self.org.grouped() && !self.preview_visible {
                    self.groups(ui, l)?;
                } else {
                    let context = if snippets {
                        t(l, "快捷片段", "Snippets")
                    } else if self.org.queue_open() {
                        t(l, "粘贴队列", "Paste queue")
                    } else if self.org.grouped() {
                        t(l, "历史记录", "History")
                    } else {
                        Self::collections(l)
                            .into_iter()
                            .find(|e| e.0 == self.collection)
                            .unwrap()
                            .1
                    };
                    ui.text(context).truncate();
                    if expanded && self.collection != Collection::All && self.search.is_none() {
                        ui.text(format!(
                            "{}{}",
                            self.hits.len(),
                            if self.cursor.is_some() { "+" } else { "" }
                        ))
                        .muted()
                        .text_size(12);
                    }
                }
                self.preview_button(ui, l);
                if expanded && !self.org.grouped() && !self.preview_visible {
                    self.groups(ui, l)?;
                }
                if show_status {
                    ui.text(self.service.label(l, self.paused))
                        .muted()
                        .text_sm()
                        .truncate();
                }
                ui.spacer();
                let hint = if snippets {
                    t(l, "搜索快捷片段…", "Search snippets…")
                } else {
                    t(
                        l,
                        "搜索剪贴板、OCR 文字或代码…",
                        "Search clipboard, OCR text, or code…",
                    )
                };
                let colors = crate::theme::search_style(ui, p.card_bg);
                let scale = ui.scale_factor();
                let ring = scale.round().max(1.) / scale;
                // Leave room for the launcher, keyboard, settings and native caption buttons.
                let reserve = if client { 108. } else { right - 16. };
                let width = ((ui.window_size().0 * 0.34).clamp(226., 340.) - reserve).max(166.);
                // Keep focus stable when the header changes after selecting a record.
                let search = ui.key("history-query", |ui| {
                    ui.with_theme(colors, |ui| {
                        let (search, field) = ui
                            .row()
                            .w(width)
                            .h(28)
                            .items_center()
                            .gap(4)
                            .px(7)
                            .bg(colors.surface)
                            .rounded(6)
                            .focus_within(|s| s.bg(p.card_bg).ring(ring, colors.accent))
                            .children_with_response(|ui| {
                                let search = ui
                                    .text_input(&mut query)
                                    .w_fill()
                                    .unframed()
                                    .autofocus()
                                    .clearable()
                                    .icon(crate::theme::glyph(IconName::Search))
                                    .placeholder(if snippets {
                                        hint
                                    } else {
                                        t(l, "搜索剪贴板", "Search clipboard")
                                    })
                                    .aria_label(hint)
                                    .response();
                                if self.pending_delete.is_none()
                                    && ui.input().preedit.is_empty()
                                    && keys
                                        .hit("search", ui.shortcut_pressed(Shortcut::command('f')))
                                {
                                    ui.focus(&search);
                                }
                                if !self.hide_hints
                                    && let Some(key) = crate::commands::binding(
                                        controls,
                                        "history",
                                        "search",
                                        Some(Shortcut::command('f')),
                                    )
                                {
                                    ui.kbd(key);
                                }
                                search
                            });
                        if field.clicked() && !search.focused() {
                            ui.focus(&search);
                        }
                        search
                    })
                });
                if icon_button(
                    ui,
                    IconName::Modules,
                    t(l, "启动器 · 最近截图", "Launcher · Recent captures"),
                    false,
                    false,
                ) || keys.on("launcher")
                {
                    self.open_launcher()?;
                    ui.clear_focus();
                    ui.request_repaint();
                }
                self.header_actions(ui, l, controls);
                captions.right.show(ui, l);
                Ok::<_, io::Error>(search)
            })?;
        let shortened = query.len() > MAX_QUERY_BYTES;
        while query.len() > MAX_QUERY_BYTES {
            query.pop();
        }
        if snippets {
            self.org.snippet_query = query;
        } else if query != self.query {
            // Fallback searches are one-shot. Editing always resumes FTS.
            self.start_search(query, Filter::All)?;
        }
        if shortened {
            self.notify(
                t(
                    l,
                    "搜索词已截短至 1 KiB",
                    "Search shortened to fit the 1 KiB limit",
                )
                .into(),
            );
        }
        if self.pending_delete.is_some() {
            return Ok(());
        }
        if !expanded
            && let Some((scope, ..)) = Self::collections(l)
                .into_iter()
                .find(|(_, _, _, id)| keys.on(id))
        {
            self.change_collection(scope)?;
        }
        if keys.on("queue") {
            self.open_special(organization::Special::Queue)?;
        } else if keys.on("snippets") {
            self.open_special(organization::Special::Snippets)?;
        }
        if keys.on("settings") {
            self.open_view = Some((Self::next_id(), Message::SettingsOpen));
        }
        if keys.on("refresh") {
            self.refresh()?;
        }
        if keys.on("pause") && self.total.is_some() {
            self.toggle_paused()?;
        }
        if !ui.input().preedit.is_empty() || snippets || self.navigation_focused {
            return Ok(());
        }
        match keys.command {
            Some("enqueue") if !self.org.queue_open() => {
                if let Some(hit) = self.selected() {
                    self.organize(Request::QueueEnqueue(hit.event_id))?;
                }
            }
            Some("next") if self.action.is_none() && !self.org.popping() => {
                self.organize(Request::QueuePopNext)?
            }
            Some("clear-queue") => self.organize(Request::QueueClear)?,
            Some("refresh-queue") => self.organize(Request::QueueStatus)?,
            _ => {}
        }
        if let Some(hit) = self.selected() {
            let event_id = hit.event_id;
            match keys.command {
                Some("copy") => self.copy_selected(event_id, false)?,
                Some("root") => self.organize(Request::MoveToFolder {
                    event_id,
                    folder_id: None,
                })?,
                Some("snippet-remove") => self.organize(Request::RemoveSnippet(event_id))?,
                Some("path") if hit.has_image => self.act(Action::CopyPath { event_id })?,
                Some("stage")
                    if hit.has_image || parse_color_swatch(&hit.preview_text).is_none() =>
                {
                    self.open_view = Some((Self::next_id(), crate::shelf::Shelf::add(event_id)));
                }
                _ => {}
            }
        }
        let focused = search.focused();
        for key in &ui.input().keys {
            if keys.command.is_some() || (!focused && !ui.key_pressed(*key)) {
                continue;
            }
            match key {
                Key::Down => self.move_selection(1),
                Key::Up => self.move_selection(-1),
                _ => {}
            }
        }
        let enter = search.submitted() || ui.key_pressed(Key::Enter);
        let shift = ui.input().shift
            || ui
                .input()
                .shortcuts
                .contains(&Shortcut::new(Key::Enter).shift());
        if keys.hit("paste", enter && !shift) {
            self.activate(ui, false, l)?;
        } else if keys.hit("secondary", enter && shift) {
            self.activate(ui, true, l)?;
        } else if let Some(event_id) = self.selected().map(|hit| hit.event_id) {
            if keys.hit("pin", ui.shortcut_pressed(Shortcut::command('p'))) {
                self.act(Action::TogglePin { event_id })?;
            } else if keys.hit("favorite", ui.shortcut_pressed(Shortcut::command('d'))) {
                self.act(Action::ToggleFavorite { event_id })?;
            } else if keys.hit(
                "delete",
                !focused && (ui.key_pressed(Key::Backspace) || ui.key_pressed(Key::Delete)),
            ) {
                self.act(Action::Delete { event_id })?;
            }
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

    fn header_actions(&mut self, ui: &mut Ui<'_>, l: Locale, controls: &crisp_ipc::UiControlsDto) {
        let shortcuts = t(l, "快捷键", "Shortcuts");
        let trigger = ui
            .button(shortcuts)
            .icon(crate::theme::glyph(IconName::Keyboard))
            .icon_only()
            .tooltip(shortcuts)
            .small()
            .ghost()
            .response();
        ui.popover(&trigger)
            .align(cpui::Align::End)
            .w(276)
            .children(|ui| {
                ui.scroll().w_fill().h(300).gap(6).children(|ui| {
                    for item in crate::commands::list("history", l) {
                        if let Some(key) =
                            crate::commands::binding(controls, "history", item.id, item.default)
                        {
                            ui.row().w_fill().items_center().children(|ui| {
                                ui.icon(item.icon).size(13);
                                ui.text(item.label).w_fill().text_sm();
                                ui.kbd(key);
                            });
                        }
                    }
                });
            });
        if icon_button(
            ui,
            IconName::Settings,
            t(l, "设置", "Settings"),
            false,
            false,
        ) {
            self.open_view = Some((Self::next_id(), Message::SettingsOpen));
        }
    }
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
