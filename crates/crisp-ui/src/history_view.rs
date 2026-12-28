//! The agent owns the clipboard and storage. Only the interactive host reads
//! the shared channel, so opening history never races a snapshot handle.
mod organization;
mod preview;
mod swatch;
use cpui::{Key, Options, Sizing, Ui};
use crisp_core::EventId;
use crisp_core::SessionId;
use crisp_ipc::{
    Channel, Frame, HistoryActionDto as Action, HistoryCursorDto, HistoryHitDto, HistorySearchDto,
    MAX_QUERY_BYTES, Message,
};
use crisp_ipc::{HistoryOrgRequest as Request, HistoryOrgResponse as Reply};
pub use organization::{Organization, TRANSFORMS};
use std::{
    io,
    sync::atomic::{AtomicU64, Ordering},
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

pub struct HistoryView {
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
    history_card_layout: bool,
    paused: bool,
    total: u64,
    status: Option<u64>,
    search: Option<(u64, bool)>,
    action: Option<(u64, Action)>,
    recall: Option<std::sync::mpsc::Receiver<io::Result<Message>>>,
    notice: String,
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
            history_card_layout: false,
            paused: false,
            total: 0,
            status: None,
            search: None,
            action: None,
            recall: None,
            notice: String::new(),
            closed: false,
        };
        view.status = Some(view.send(Message::ClipboardStatusRequest)?);
        view.refresh()?;
        Ok(view)
    }

    pub fn options() -> Options {
        Options::new("Clipboard history")
            .size(1100, 690)
            .min_size(900, 500)
            .centered()
    }

    pub fn history_card_layout(&self) -> bool {
        self.history_card_layout
    }

    pub fn set_card_layout(&mut self, cards: bool) {
        if self.history_card_layout != cards {
            self.history_card_layout = cards;
            self.reveal = true;
        }
    }

    pub fn toggle_card_layout(&mut self) {
        self.set_card_layout(!self.history_card_layout);
    }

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

    pub(crate) fn next_id() -> u64 {
        // Never reuse an outstanding ID when history is closed and reopened.
        static NEXT: AtomicU64 = AtomicU64::new(1 << 63);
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
        self.cancel_search()?;
        self.closed = true;
        Ok(())
    }

    pub fn set_query(&mut self, query: String, filter: Filter) -> io::Result<()> {
        if query.len() > MAX_QUERY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "query exceeds the IPC byte limit",
            ));
        }
        self.query = query;
        self.filter = filter;
        if filter == Filter::Semantic {
            self.org.tag = None;
            self.org.folder = None;
        }
        self.selected = 0;
        self.refresh()
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        self.cancel_search()?;
        self.hits.clear();
        self.cursor = None;
        self.org.clear_details();
        self.preview.image = None;
        if self.filter == Filter::Semantic {
            if self.query.trim().is_empty() || self.query.chars().any(char::is_control) {
                self.notice = "Type a phrase for semantic search".into();
                return Ok(());
            }
            self.notice.clear();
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
            favorites_only: self.filter == Filter::Favorites,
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
                self.paused = status.paused;
                self.total = status.total_events;
            }
            Message::HistoryOrgResponse(response) => self.response(id, response)?,
            Message::HistorySearchResults(page)
                if self.filter != Filter::Semantic
                    && self.search.is_some_and(|(current, _)| current == id) =>
            {
                let (_, append) = self.search.take().unwrap();
                self.status = None;
                self.cursor = page.next_cursor;
                self.total = page.total_events;
                self.paused = page.paused;
                self.hits.extend(page.hits);
                if !append {
                    self.move_selection(0);
                }
            }
            Message::HistoryActionResult(result)
                if self.action.is_some_and(|(current, _)| current == id) =>
            {
                let (_, action) = self.action.take().unwrap();
                self.status = None;
                self.paused = result.paused;
                self.notice = result.message;
                if result.ok {
                    match action {
                        Action::Paste { .. } => self.close()?,
                        Action::CopyPath { .. } | Action::SetPaused(_) => {}
                        _ => self.refresh()?,
                    }
                }
            }
            Message::HistoryChanged => self.refresh()?,
            Message::Error(code) => {
                if self.action.is_some_and(|(current, _)| current == id) {
                    self.action = None;
                } else if self.search.is_some_and(|(current, _)| current == id) {
                    self.search = None;
                } else if self.status == Some(id) {
                    self.status = None;
                } else if self.org.take(id).is_none() {
                    return Ok(());
                }
                self.notice = format!("History request failed ({code:?})");
            }
            _ => {}
        }
        Ok(())
    }

    pub fn show(&mut self, ui: &mut Ui<'_>) -> io::Result<()> {
        self.show_with_tag(ui, 0)
    }

    pub(crate) fn show_with_tag(&mut self, ui: &mut Ui<'_>, tag: u32) -> io::Result<()> {
        if ui.input().keys.contains(&Key::Escape) {
            return self.close();
        }
        if let Some(pending) = &self.recall {
            match pending.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                reply => {
                    self.recall = None;
                    self.notice = match reply {
                        Ok(Ok(Message::StatusResponse(_) | Message::Pong)) => String::new(),
                        Ok(Ok(Message::Error(code))) => {
                            format!("Capture recall unavailable ({code:?})")
                        }
                        _ => "Could not recall the latest capture".into(),
                    };
                }
            }
        }
        if let Some([path]) = ui.file_dialog_result("pin-file") {
            match crisp_ipc::PinFileDto::from_path(path) {
                Ok(file) => self.open_view = Some((Self::next_id(), Message::PinOpenFile(file))),
                Err(err) => self.notice = format!("Cannot pin file ({err})"),
            }
        }
        ui.column()
            .fill()
            .p(16)
            .gap(12)
            .children(|ui| -> io::Result<()> {
                let mut query = self.query.clone();
                let mut filter = self.filter;
                let mut pause = false;
                let mut submit = false;
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    let search = ui
                        .text_input(&mut query)
                        .w_fill()
                        .autofocus()
                        .clearable()
                        .placeholder("Search clipboard and OCR text")
                        .response();
                    submit = search.submitted();
                    if ui
                        .button(if self.history_card_layout {
                            "List"
                        } else {
                            "Card grid"
                        })
                        .clicked()
                    {
                        self.toggle_card_layout();
                    }
                    if ui
                        .button("Recall latest")
                        .disabled(self.recall.is_some())
                        .clicked()
                    {
                        match crate::client::request_async(
                            Message::CaptureRecall { offset: 0 },
                            ui.waker(),
                        ) {
                            Ok(pending) => self.recall = Some(pending),
                            Err(e) => self.notice = e.to_string(),
                        }
                    }
                    if ui.button("Pin file…").clicked() {
                        ui.show_file_dialog("pin-file", cpui::FileDialog::open_file());
                    }
                    pause = ui
                        .button(if self.paused {
                            "Resume history"
                        } else {
                            "Pause history"
                        })
                        .disabled(self.action.is_some())
                        .clicked();
                });
                ui.row().gap(6).items_center().children(|ui| {
                    for (mode, label) in [
                        (Filter::All, "Words"),
                        (Filter::Favorites, "Favorites"),
                        (Filter::Substring, "Substring"),
                        (Filter::Semantic, "Semantic"),
                    ] {
                        if ui
                            .button(label)
                            .small()
                            .when(mode == filter, |b| b.primary())
                            .clicked()
                        {
                            filter = mode;
                        }
                    }
                    for (title, message) in [
                        ("Shelf", Message::ShelfOpen),
                        ("Draw", Message::FullScreenDrawOpen),
                        ("Collage", Message::CollageOpen(vec![])),
                        ("Settings", Message::SettingsOpen),
                    ] {
                        if ui.button(title).small().clicked() {
                            self.open_view = Some((Self::next_id(), message));
                        }
                    }
                    ui.text(format_args!("{} entries", self.total))
                        .muted()
                        .text_sm();
                    if self.search.is_some() {
                        ui.text("Searching…").muted().text_sm();
                    }
                });
                if query.len() > MAX_QUERY_BYTES {
                    while query.len() > MAX_QUERY_BYTES {
                        query.pop();
                    }
                    self.notice = "Search shortened to fit the 1 KiB limit".into();
                }
                if query != self.query || filter != self.filter {
                    self.set_query(query, filter)?;
                }
                if pause {
                    self.toggle_paused()?;
                }
                self.queue_bar(ui)?;
                let cards = self.history_card_layout;
                let columns = if cards { 2 } else { 1 };
                if ui.input().preedit.is_empty() && !self.org.snippets_tab {
                    for key in &ui.input().keys {
                        match key {
                            Key::Down => self.move_selection(columns as isize),
                            Key::Up => self.move_selection(-(columns as isize)),
                            Key::Left if cards && self.query.is_empty() => self.move_selection(-1),
                            Key::Right if cards && self.query.is_empty() => self.move_selection(1),
                            _ => {}
                        }
                    }
                    if submit || (!self.org.sidebar && ui.key_pressed(Key::Enter)) {
                        self.paste(ui.input().shift)?;
                    }
                }
                let mut more = false;
                ui.row().fill().gap(12).children(|ui| -> io::Result<()> {
                    if self.org.sidebar {
                        self.groups(ui)?;
                    }
                    if self.org.snippets_tab {
                        return self.snippets(ui);
                    }
                    let mut select = None;
                    let width = if cards {
                        let sidebar = if self.org.sidebar { 197. } else { 0. };
                        ((ui.window_size().0 - sidebar) * 0.48).clamp(330., 560.)
                    } else {
                        270.
                    };
                    ui.column().w(width).h_fill().gap(6).children(|ui| {
                        let list = ui
                            .list(self.hits.len().div_ceil(columns))
                            .w(Sizing::FILL)
                            .h(Sizing::FILL)
                            .row_height(if cards { 98 } else { 38 })
                            .show(|ui, row| {
                                ui.row().w_fill().gap(6).children(|ui| {
                                    for i in row * columns..(row + 1) * columns {
                                        if let Some(hit) = self.hits.get(i) {
                                            if entry(ui, hit, i == self.selected, cards) {
                                                select = Some(i);
                                            }
                                        } else {
                                            ui.column().w_fill().children(|_| {});
                                        }
                                    }
                                });
                            });
                        if std::mem::take(&mut self.reveal) && !self.hits.is_empty() {
                            ui.scroll_to_row(&list, self.selected / columns);
                        }
                        if self.cursor.is_some() {
                            more = ui
                                .button("Load more")
                                .w_fill()
                                .disabled(self.search.is_some())
                                .clicked();
                        }
                    });
                    if let Some(index) = select {
                        self.select(index);
                    }
                    let mut jump = None;
                    let (result, preview) = ui
                        .scroll()
                        .fill()
                        .p(12)
                        .gap(10)
                        .bg_muted()
                        .rounded_md()
                        .children_with_response(|ui| -> io::Result<()> {
                            if self.preview.image.is_some() {
                                ui.custom_area(tag, Sizing::FILL, 180)
                                    .revision(self.preview.revision);
                                if self.preview.focus.is_some()
                                    && ui.button("Show all matches").small().clicked()
                                {
                                    jump = Some(None);
                                }
                            } else if self.selected().is_some_and(|h| h.has_image) {
                                ui.text("Preview unavailable").muted().text_sm();
                            }
                            if let Some(event_id) = self.selected().map(|h| h.event_id) {
                                self.inspector(ui, event_id)?;
                            }
                            if let Some(hit) = self.selected() {
                                if let Some(source) = &hit.source_app {
                                    ui.text(source).font_semibold();
                                }
                                ui.flow().w_fill().gap(5).children(|ui| {
                                    for name in &hit.format_names {
                                        ui.badge(name);
                                    }
                                });
                                ui.text(&hit.preview_text).w_fill().selectable();
                                if !hit.ocr_highlights.is_empty() {
                                    ui.text("OCR matches").font_semibold();
                                }
                                for (i, span) in hit.ocr_highlights.iter().enumerate() {
                                    if ui
                                        .button(&span.text)
                                        .small()
                                        .when(self.preview.focus == Some(i), |b| b.primary())
                                        .clicked()
                                    {
                                        jump = Some(Some(i));
                                    }
                                }
                            } else if self.search.is_none() {
                                ui.text("No matches").muted();
                            }
                            Ok(())
                        });
                    if let Some(focus) = jump {
                        self.preview.focus = focus;
                        self.preview.revision += 1;
                        ui.set_scroll_offset(&preview, 0);
                        ui.request_repaint();
                    }
                    result
                })?;
                if more {
                    self.load_more()?;
                }
                if !self.org.snippets_tab
                    && let Some(hit) = self.selected()
                {
                    let event_id = hit.event_id;
                    let mut chosen = None;
                    let mut stage = false;
                    ui.row()
                        .gap(6)
                        .disabled(self.action.is_some())
                        .children(|ui| {
                            stage = ui.button("Stage").clicked();
                            for (title, action) in [
                                (
                                    "Paste",
                                    Action::Paste {
                                        event_id,
                                        plain_text: false,
                                    },
                                ),
                                (
                                    "Plain text",
                                    Action::Paste {
                                        event_id,
                                        plain_text: true,
                                    },
                                ),
                                ("Copy path", Action::CopyPath { event_id }),
                                (
                                    if hit.favorite {
                                        "Unfavorite"
                                    } else {
                                        "Favorite"
                                    },
                                    Action::ToggleFavorite { event_id },
                                ),
                                (
                                    if hit.pinned { "Unpin" } else { "Pin" },
                                    Action::TogglePin { event_id },
                                ),
                                ("Delete", Action::Delete { event_id }),
                            ] {
                                if ui
                                    .button(title)
                                    .when(title == "Paste", |b| b.primary())
                                    .when(title == "Delete", |b| b.danger())
                                    .clicked()
                                {
                                    chosen = Some(action);
                                }
                            }
                        });
                    if stage {
                        self.send(crate::shelf::Shelf::add(event_id))?;
                    }
                    if let Some(action) = chosen {
                        self.act(action)?;
                    }
                }
                if !self.notice.is_empty() {
                    ui.text(&self.notice).muted().truncate();
                }
                Ok(())
            })
    }
}

/// Only materialize visible rows. A chip and its label share the same click target.
fn entry(ui: &mut Ui<'_>, hit: &HistoryHitDto, selected: bool, card: bool) -> bool {
    let theme = ui.theme();
    let swatch = parse_color_swatch(&hit.preview_text);
    let mut lines = hit.preview_text.lines();
    let fallback = if hit.has_image {
        "Image"
    } else {
        "Clipboard item"
    };
    let first = lines.next().unwrap_or(fallback);
    let marker = if hit.favorite {
        "★ "
    } else if hit.pinned {
        "◆ "
    } else {
        ""
    };
    let (_, area) = ui
        .column()
        .w_fill()
        .h(if card { 92 } else { 34 })
        .px(8)
        .gap(4)
        .justify_center()
        .rounded_md()
        .bordered()
        .bg_surface()
        .when(selected, |c| c.bg(theme.selection).border(1, theme.accent))
        .hover(|s| s.border(1, theme.accent))
        .children_with_response(|ui| {
            ui.row().w_fill().items_center().gap(6).children(|ui| {
                let title = if let Some((r, g, b, hex)) = &swatch {
                    let color = cpui::Color::hex(u32::from_be_bytes([0, *r, *g, *b]));
                    ui.column()
                        .w(if card { 36 } else { 22 })
                        .h(22)
                        .bg(color)
                        .rounded_md()
                        .bordered()
                        .children(|_| {});
                    hex.as_str()
                } else {
                    first
                };
                let title = title.chars().take(64).collect::<String>();
                ui.text(format_args!("{marker}{title}"))
                    .font_semibold()
                    .truncate()
                    .w_fill();
            });
            if card {
                let detail = if swatch.is_some() {
                    first
                } else {
                    lines.next().unwrap_or_default()
                };
                if !detail.is_empty() {
                    ui.text(detail.chars().take(64).collect::<String>())
                        .w_fill()
                        .truncate()
                        .text_sm();
                }
                ui.text(hit.source_app.as_deref().unwrap_or(fallback))
                    .w_fill()
                    .text_sm()
                    .muted()
                    .truncate();
            }
        });
    area.clicked()
}
