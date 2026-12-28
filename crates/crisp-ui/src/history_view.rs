//! The agent owns the clipboard and storage. Only the interactive host reads
//! the shared channel, so opening history never races a snapshot handle.
use cpui::{Key, Options, Sizing, Ui};
use crisp_core::SessionId;
use crisp_ipc::{
    Channel, Frame, HistoryActionDto as Action, HistoryCursorDto, HistoryHitDto, HistorySearchDto,
    MAX_QUERY_BYTES, Message,
};
use std::{
    io,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Favorites,
    Substring,
}

pub struct HistoryView {
    writer: Channel,
    session: SessionId,
    query: String,
    filter: Filter,
    hits: Vec<HistoryHitDto>,
    cursor: Option<HistoryCursorDto>,
    selected: usize,
    reveal: bool,
    paused: bool,
    total: u64,
    status: Option<u64>,
    search: Option<(u64, bool)>,
    action: Option<(u64, Action)>,
    notice: String,
    closed: bool,
}

impl HistoryView {
    pub fn new(channel: &Channel, session: SessionId) -> io::Result<Self> {
        let mut view = Self {
            writer: channel.try_clone()?,
            session,
            query: String::new(),
            filter: Filter::All,
            hits: Vec::new(),
            cursor: None,
            selected: 0,
            reveal: false,
            paused: false,
            total: 0,
            status: None,
            search: None,
            action: None,
            notice: String::new(),
            closed: false,
        };
        view.status = Some(view.send(Message::ClipboardStatusRequest)?);
        view.refresh()?;
        Ok(view)
    }

    pub fn options() -> Options {
        Options::new("Clipboard history")
            .size(920, 590)
            .min_size(740, 420)
            .centered()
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

    fn send(&self, message: Message) -> io::Result<u64> {
        // Never reuse an outstanding ID when history is closed and reopened.
        static NEXT: AtomicU64 = AtomicU64::new(1 << 63);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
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
        self.selected = 0;
        self.refresh()
    }

    pub fn refresh(&mut self) -> io::Result<()> {
        self.cancel_search()?;
        self.hits.clear();
        self.cursor = None;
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
            tag: None,
            folder_id: None,
            limit: 64,
            cursor,
        }))?;
        self.search = Some((id, cursor.is_some()));
        Ok(())
    }

    pub fn move_selection(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.hits.len().saturating_sub(1));
        self.reveal = true;
    }

    pub fn act(&mut self, action: Action) -> io::Result<()> {
        if self.action.is_none() {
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
        let id = frame.request_id;
        match frame.message {
            Message::ClipboardStatusResponse(status) if self.status == Some(id) => {
                self.status = None;
                self.paused = status.paused;
                self.total = status.total_events;
            }
            Message::HistorySearchResults(page)
                if self.search.is_some_and(|(current, _)| current == id) =>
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
                } else {
                    return Ok(());
                }
                self.notice = format!("History request failed ({code:?})");
            }
            _ => {}
        }
        Ok(())
    }

    pub fn show(&mut self, ui: &mut Ui<'_>) -> io::Result<()> {
        if ui.input().keys.contains(&Key::Escape) {
            return self.close();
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
                        (Filter::All, "All"),
                        (Filter::Favorites, "Favorites"),
                        (Filter::Substring, "Substring"),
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
                if ui.input().preedit.is_empty() {
                    for key in &ui.input().keys {
                        match key {
                            Key::Down => self.move_selection(1),
                            Key::Up => self.move_selection(-1),
                            _ => {}
                        }
                    }
                    if submit || ui.key_pressed(Key::Enter) {
                        self.paste(ui.input().shift)?;
                    }
                }
                let mut more = false;
                ui.row().fill().gap(14).children(|ui| {
                    ui.column().w(312).h_fill().gap(6).children(|ui| {
                        let list = ui
                            .list(self.hits.len())
                            .w(Sizing::FILL)
                            .h(Sizing::FILL)
                            .row_height(38)
                            .show(|ui, i| {
                                let hit = &self.hits[i];
                                let first =
                                    hit.preview_text.lines().next().unwrap_or(if hit.has_image {
                                        "Image"
                                    } else {
                                        "Clipboard item"
                                    });
                                let title: String = first.chars().take(40).collect();
                                let marker = if hit.favorite {
                                    "★ "
                                } else if hit.pinned {
                                    "◆ "
                                } else {
                                    ""
                                };
                                if ui
                                    .button(format_args!("{marker}{title}"))
                                    .w_fill()
                                    .when(i == self.selected, |b| b.primary())
                                    .clicked()
                                {
                                    self.selected = i;
                                }
                            });
                        if std::mem::take(&mut self.reveal) && !self.hits.is_empty() {
                            ui.scroll_to_row(&list, self.selected);
                        }
                        if self.cursor.is_some() {
                            more = ui
                                .button("Load more")
                                .w_fill()
                                .disabled(self.search.is_some())
                                .clicked();
                        }
                    });
                    ui.scroll()
                        .fill()
                        .p(12)
                        .gap(10)
                        .bg_muted()
                        .rounded_md()
                        .children(|ui| {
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
                                for span in &hit.ocr_highlights {
                                    ui.text(&span.text).w_fill().selectable();
                                }
                            } else if self.search.is_none() {
                                ui.text("No matches").muted();
                            }
                        });
                });
                if more {
                    self.load_more()?;
                }
                if let Some(hit) = self.selected() {
                    let event_id = hit.event_id;
                    let mut chosen = None;
                    ui.row()
                        .gap(6)
                        .disabled(self.action.is_some())
                        .children(|ui| {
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
