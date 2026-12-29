//! The agent owns the clipboard and storage. Only the interactive host reads
//! the shared channel, so opening history never races a snapshot handle.
mod feed;
mod organization;
mod preview;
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

pub struct HistoryView {
    collection: Collection,
    feed: feed::Feed,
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
    reveal: bool,
    paused: bool,
    total: Option<u64>,
    status: Option<u64>,
    search: Option<(u64, bool)>,
    action: Option<(u64, Action)>,
    notice: Option<(Instant, String)>,
    closed: bool,
}

impl HistoryView {
    pub fn new(channel: &Channel, session: SessionId) -> io::Result<Self> {
        let mut view = Self {
            open_view: None,
            org: Organization::default(),
            preview: preview::Preview::default(),
            writer: channel.try_clone()?,
            session,
            query: String::new(),
            filter: Filter::All,
            hits: Vec::new(),
            cursor: None,
            selected: 0,
            reveal: false,
            paused: false,
            total: None,
            collection: Collection::All,
            feed: feed::Feed::default(),
            language: Locale::En,
            status: None,
            search: None,
            action: None,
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
        if let Some((id, _)) = self.search.take() {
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
        self.selected = 0;
        self.refresh()
    }

    pub fn refresh(&mut self) -> io::Result<()> {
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
            return self.organize(Request::SemanticSearch {
                query: self.query.clone(),
                limit: 64,
            });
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
        self.search = Some((id, cursor.is_some()));
        Ok(())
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
        if self.action.is_none() && !self.org.popping() {
            self.action = Some((self.send(Message::HistoryAction(action))?, action));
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
        match frame.message {
            Message::ClipboardStatusResponse(status) if self.status == Some(id) => {
                self.status = None;
                if self.total.is_none() {
                    self.paused = status.paused;
                    self.total = Some(status.total_events);
                }
            }
            Message::HistoryOrgResponse(response) => self.response(id, response)?,
            Message::HistorySearchResults(page)
                if self.filter != Filter::Semantic
                    && self.search.is_some_and(|(current, _)| current == id) =>
            {
                let (_, append) = self.search.take().unwrap();
                self.cursor = page.next_cursor;
                self.total = Some(page.total_events);
                self.paused = page.paused;
                let empty = self.hits.is_empty();
                self.append_hits(page.hits);
                if !append || empty {
                    self.move_selection(0);
                }
            }
            Message::HistoryActionResult(result)
                if self.action.is_some_and(|(current, _)| current == id) =>
            {
                let (_, action) = self.action.take().unwrap();
                self.paused = result.paused;
                self.notify(result.message);
                if result.ok {
                    match action {
                        Action::Paste { .. } => self.close()?,
                        Action::CopyPath { .. } | Action::SetPaused(_) => {}
                        _ => self.refresh()?,
                    }
                }
            }
            Message::HistoryChanged => {
                self.total = None;
                self.status = Some(self.send(Message::ClipboardStatusRequest)?);
                self.refresh()?;
            }
            Message::Error(code) => {
                if self.action.is_some_and(|(current, _)| current == id) {
                    self.action = None;
                } else if self.search.is_some_and(|(current, _)| current == id) {
                    self.search = None;
                    // Do not retry a failed keyset page on every frame.
                    self.cursor = None;
                } else if self.status == Some(id) {
                    self.status = None;
                } else {
                    match self.org.take(id) {
                        None => return Ok(()),
                        Some(Request::ApplyTransform { .. }) => self.preview.transform = None,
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
        self.cursor = None;
        self.feed.reset();
        self.org.clear_details();
        self.preview.reset();
    }

    pub fn show(&mut self, ui: &mut Ui<'_>) -> io::Result<()> {
        self.workbench(ui, 0)
    }

    pub(crate) fn show_with_tag(&mut self, ui: &mut Ui<'_>, tag: u32) -> io::Result<()> {
        // The interactive host owns the channel reader for auxiliary requests.
        // Standalone embedders can request these explicitly via organize().
        if !self.org.initialized {
            self.organize(Request::QueueStatus)?;
            self.organize(Request::ListFolders)?;
            self.org.initialized = true;
        }
        self.workbench(ui, tag)
    }

    fn workbench(&mut self, ui: &mut Ui<'_>, tag: u32) -> io::Result<()> {
        if self.closed {
            return Ok(());
        }
        let l = locale(ui);
        self.language = l;
        if ui.input().preedit.is_empty() && ui.key_pressed(Key::Escape) {
            // CPUI consumes Escape first for popovers and IME composition.
            ui.take_key(Key::Escape);
            if self.preview.drawer.take().is_none() {
                if self.org.snippets_open() {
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
            font_size_sm: 11.5,
            control_height_sm: 25.,
            spacing: 4.,
            ..ui.theme()
        };
        ui.with_theme(chrome, |ui| {
            ui.column().fill().bg(p.frame_bg).gap(0).children(|ui| {
                self.toolbar(ui, l)?;
                if self.closed {
                    return Ok(());
                }
                let width = ((ui.window_size().0 - 18.) * 0.464).round();
                ui.row()
                    .fill()
                    .px(6)
                    .pb(6)
                    .gap(6)
                    .children(|ui| -> io::Result<()> {
                        ui.column()
                            .w(width)
                            .h_fill()
                            .gap(0)
                            .rounded(10)
                            .border(1, p.hairline)
                            .bg(p.card_bg)
                            .overflow_hidden()
                            .children(|ui| -> io::Result<()> {
                                self.scopes(ui, l)?;
                                hairline(ui);
                                if self.org.snippets_open() {
                                    self.snippets(ui, l)?;
                                } else {
                                    if self.org.queue_open() {
                                        self.queue_actions(ui, l)?;
                                    }
                                    self.results(ui, l)?;
                                }
                                Ok(())
                            })?;
                        ui.column()
                            .fill()
                            .gap(0)
                            .rounded(10)
                            .border(1, p.hairline)
                            .bg(p.card_bg)
                            .overflow_hidden()
                            .children(|ui| self.inspector(ui, tag, l))
                    })?;
                self.telemetry(ui, l)
            })
        })
    }

    fn toolbar(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        let snippets = self.org.snippets_open();
        let mut query = if snippets {
            self.org.snippet_query.clone()
        } else {
            self.query.clone()
        };
        let was_empty = query.is_empty();
        let bar = ui.title_bar_insets();
        let (left, right) = (bar.left.max(12.), bar.right.max(12.));
        // Balance the native controls against the pause button, keeping the
        // search field centered in the window even with asymmetric insets.
        let side = left.max(right + 25.);
        let (search, pause) = ui
            .row()
            .w_fill()
            .min_h(bar.height.max(44.))
            .items_center()
            .pl(left)
            .pr(right)
            .drag_window()
            .gap(8)
            .children(|ui| {
                let hint = if snippets {
                    t(l, "搜索快捷片段…", "Search snippets…")
                } else {
                    t(
                        l,
                        "搜索剪贴板、OCR 文字或代码…",
                        "Search clipboard, OCR text, or code…",
                    )
                };
                let colors = ui.theme();
                ui.column().w(side - left).children(|_| {});
                let search = ui
                    .row()
                    .w_fill()
                    .h(32)
                    .items_center()
                    .gap(4)
                    .pl(5)
                    .pr(8)
                    .bg(colors.surface)
                    .border(1, colors.border_strong)
                    .rounded(8)
                    .focus_within(|s| s.border(1, colors.accent))
                    .children(|ui| {
                        let search = ui
                            .text_input(&mut query)
                            .w_fill()
                            .unframed()
                            .autofocus()
                            .clearable()
                            .icon(IconName::Search)
                            .placeholder(hint)
                            .aria_label(hint)
                            .response();
                        if ui.input().preedit.is_empty()
                            && ui.shortcut_pressed(Shortcut::command('f'))
                        {
                            ui.focus(&search);
                        }
                        ui.kbd(if cfg!(target_os = "macos") {
                            "⌘F"
                        } else {
                            "Ctrl+F"
                        });
                        search
                    });
                let (icon, name) = if self.paused {
                    (IconName::Play, t(l, "恢复监听", "Resume history"))
                } else {
                    (IconName::Pause, t(l, "暂停监听", "Pause history"))
                };
                (
                    search,
                    ui.row().w(side - right).justify_end().children(|ui| {
                        icon_button(
                            ui,
                            icon,
                            name,
                            self.paused,
                            self.action.is_some() || self.total.is_none(),
                        )
                    }),
                )
            });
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
        if pause {
            self.toggle_paused()?;
        }
        if !ui.input().preedit.is_empty() || snippets {
            return Ok(());
        }
        let focused = search.focused();
        for key in &ui.input().keys {
            if !focused && !ui.key_pressed(*key) {
                continue;
            }
            match key {
                Key::Down => self.move_selection(1),
                Key::Up => self.move_selection(-1),
                _ => {}
            }
        }
        if search.submitted() || ui.key_pressed(Key::Enter) {
            let shift = ui.input().shift
                || ui
                    .input()
                    .shortcuts
                    .contains(&Shortcut::new(Key::Enter).shift());
            self.activate(ui, shift, l)?;
        } else if let Some(event_id) = self.selected().map(|hit| hit.event_id) {
            if ui.shortcut_pressed(Shortcut::command('p')) {
                self.act(Action::TogglePin { event_id })?;
            } else if ui.shortcut_pressed(Shortcut::command('d')) {
                self.act(Action::ToggleFavorite { event_id })?;
            } else if [Key::Backspace, Key::Delete].into_iter().any(|key| {
                if focused {
                    was_empty && self.query.is_empty() && ui.input().keys.contains(&key)
                } else {
                    ui.key_pressed(key)
                }
            }) {
                self.act(Action::Delete { event_id })?;
            }
        }
        Ok(())
    }

    fn notify(&mut self, text: String) {
        self.notice = Some((Instant::now() + Duration::from_millis(2200), text));
    }

    fn telemetry(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        let state = match (self.total, self.paused) {
            (None, _) => t(l, "监听状态未知", "Monitor unknown"),
            (_, true) => t(l, "已暂停", "Paused"),
            (_, false) => t(l, "监听中", "Active"),
        };
        let count = self.total.map_or_else(|| "…".into(), |n| n.to_string());
        let status = format!("{state} · {count} {}", t(l, "条", "entries"));
        let dot = if self.total.is_none() {
            ui.theme().muted_foreground
        } else if self.paused {
            cpui::Color::hex(0xf59e0b)
        } else if ui.theme().is_dark() {
            cpui::Color::hex(0x4ade80)
        } else {
            cpui::Color::hex(0x15803d)
        };
        if let Some((until, _)) = &self.notice {
            if let Some(left) = until.checked_duration_since(Instant::now()) {
                ui.request_repaint_after(left);
            } else {
                self.notice = None;
            }
        }
        let hint = if let Some((_, text)) = &self.notice {
            text.as_str()
        } else if cfg!(target_os = "macos") {
            t(
                l,
                "↑↓ 选择 · ⌘1–9 直贴 · ↵ 粘贴",
                "↑↓ Select · ⌘1–9 Quick paste · ↵ Paste",
            )
        } else {
            t(
                l,
                "↑↓ 选择 · Ctrl+1–9 直贴 · ↵ 粘贴",
                "↑↓ Select · Ctrl+1–9 Quick paste · ↵ Paste",
            )
        };
        let clicked = ui
            .row()
            .w_fill()
            .h(25)
            .items_center()
            .px(11)
            .gap(5)
            .children(|ui| {
                let (button, area) = ui.row().items_center().gap(2).children_with_response(|ui| {
                    color_dot(ui, dot);
                    ui.button(status)
                        .ghost()
                        .small()
                        .disabled(self.total.is_none() || self.action.is_some())
                        .clicked()
                });
                ui.column().w_fill().children(|_| {});
                ui.text(hint).text_size(11).muted().truncate();
                button || area.clicked()
            });
        if clicked && self.total.is_some() {
            self.toggle_paused()?;
        }
        Ok(())
    }
}

fn hairline(ui: &mut Ui<'_>) {
    let color = ui.theme().border;
    ui.row().w_fill().h(1).bg(color).children(|_| {});
}

fn color_dot(ui: &mut Ui<'_>, color: cpui::Color) {
    ui.column()
        .w(6)
        .h(6)
        .rounded_full()
        .bg(color)
        .children(|_| {});
}

fn source(hit: &HistoryHitDto, l: Locale) -> &str {
    hit.source_app
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(t(l, "来源未知", "Unknown source"))
}

fn source_dot(ui: &mut Ui<'_>, app: &str) {
    let hash = app
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    let colors = [
        0x3ba6ff, 0x23ca87, 0xf59e0b, 0xa855f7, 0xf472b6, 0x0ea5e9, 0xf97316, 0x14b8a6,
    ];
    color_dot(ui, cpui::Color::hex(colors[hash as usize % colors.len()]));
}
