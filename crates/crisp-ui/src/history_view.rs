//! The agent owns the clipboard and storage. Only the interactive host reads
//! the shared channel, so opening history never races a snapshot handle.
mod organization;
mod preview;
mod swatch;
use crate::{
    i18n::{Locale, t},
    icon_button, locale, theme,
};
use cpui::{IconName, Key, Options, Shortcut, Ui};
use crisp_core::{ClipboardProjectionMode, EventId, SessionId};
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Collection {
    All,
    Favorites,
    Images,
    Snippets,
}

pub struct HistoryView {
    collection: Collection,
    list_width: f32,
    projection: Option<(bool, ClipboardProjectionMode)>,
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
    history_card_layout: bool,
    paused: bool,
    total: Option<u64>,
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
            total: None,
            collection: Collection::All,
            list_width: 410.,
            projection: None,
            language: Locale::En,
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
        self.notice.clear();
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
                self.notice = t(
                    self.language,
                    "输入短语开始语义搜索",
                    "Type a phrase for semantic search",
                )
                .into();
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
                self.projection = Some((status.smart_paste_owned, status.projection));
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
                self.notice = result.message;
                if result.ok {
                    match action {
                        Action::Paste { .. } => self.close()?,
                        Action::CopyPath { .. } | Action::SetPaused(_) => {}
                        _ => self.refresh()?,
                    }
                }
            }
            Message::HistoryChanged => {
                self.projection = None;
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
                } else if self.org.take(id).is_none() {
                    return Ok(());
                }
                self.notice = format!(
                    "{} ({code:?})",
                    t(self.language, "历史记录请求失败", "History request failed")
                );
            }
            _ => {}
        }
        Ok(())
    }

    fn append_hits(&mut self, hits: Vec<HistoryHitDto>) {
        self.hits
            .extend(hits.into_iter().filter(|hit| match self.collection {
                Collection::Images => hit.has_image,
                Collection::Favorites if self.filter == Filter::Semantic => hit.favorite,
                _ => true,
            }));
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
        let l = locale(ui);
        self.language = l;
        if ui.input().preedit.is_empty() && ui.key_pressed(Key::Escape) {
            if self.collection == Collection::Snippets {
                if self.org.snippet_query.is_empty() {
                    return self.close();
                }
                self.org.snippet_query.clear();
            } else if self.query.is_empty() {
                return self.close();
            } else {
                self.start_search(String::new(), self.filter)?;
            }
            ui.take_key(Key::Escape);
        }
        if let Some(pending) = &self.recall {
            match pending.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                reply => {
                    self.recall = None;
                    self.notice = match reply {
                        Ok(Ok(Message::StatusResponse(_) | Message::Pong)) => String::new(),
                        Ok(Ok(Message::Error(code))) => {
                            format!(
                                "{} ({code:?})",
                                t(l, "无法打开最近截屏", "Capture recall unavailable")
                            )
                        }
                        _ => t(l, "无法打开最近截屏", "Could not recall the latest capture").into(),
                    };
                }
            }
        }
        if let Some([path]) = ui.file_dialog_result("pin-file") {
            match crisp_ipc::PinFileDto::from_path(path) {
                Ok(file) => self.open_view = Some((Self::next_id(), Message::PinOpenFile(file))),
                Err(err) => {
                    self.notice = format!("{} ({err})", t(l, "无法贴出文件", "Cannot pin file"))
                }
            }
        }
        let palette = crate::palette(ui);
        ui.column().fill().gap(0).children(|ui| -> io::Result<()> {
            ui.row().fill().gap(0).children(|ui| -> io::Result<()> {
                self.rail(ui, l)?;
                ui.column()
                    .w(1)
                    .h_fill()
                    .bg(palette.hairline)
                    .children(|_| {});
                ui.column().fill().gap(0).children(|ui| {
                    if self.collection == Collection::Snippets {
                        return self.snippets(ui, l);
                    }
                    self.toolbar(ui, l)?;
                    ui.row().w_fill().h(1).bg(palette.hairline).children(|_| {});
                    let mut width = self.list_width;
                    let mut more = Ok(false);
                    let result = ui
                        .resizable(&mut width)
                        .min(260)
                        .min_rest(354)
                        .max(760)
                        .first(|ui| more = self.results(ui, l))
                        .second(|ui| self.inspector(ui, tag, l));
                    self.list_width = width;
                    result?;
                    if more? {
                        self.load_more()?;
                    }
                    Ok(())
                })
            })?;
            self.telemetry(ui, l);
            Ok(())
        })
    }

    fn rail(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        let palette = crate::palette(ui);
        ui.column()
            .w(192)
            .h_fill()
            .gap(0)
            .bg(palette.rail_bg)
            .children(|ui| {
                theme::panel_header(
                    ui,
                    IconName::Clipboard,
                    t(l, "剪贴板", "Clipboard"),
                    "",
                    |_| {},
                );
                ui.scroll()
                    .fill()
                    .px(8)
                    .pb(8)
                    .gap(2)
                    .children(|ui| -> io::Result<()> {
                        let mut collection = self.collection;
                        let grouped = self.org.tag.is_some() || self.org.folder.is_some();
                        let total = self.total.map_or_else(|| "…".into(), |n| n.to_string());
                        let all = ui
                            .sidebar_item(&mut collection, Collection::All, t(l, "全部", "All"))
                            .icon(IconName::Clipboard)
                            .badge(total)
                            .clicked();
                        ui.sidebar_item(
                            &mut collection,
                            Collection::Favorites,
                            t(l, "收藏", "Favorites"),
                        )
                        .icon(IconName::Star);
                        ui.sidebar_item(
                            &mut collection,
                            Collection::Images,
                            t(l, "图像与媒体", "Images & media"),
                        )
                        .icon(IconName::Image);
                        ui.sidebar_item(
                            &mut collection,
                            Collection::Snippets,
                            t(l, "代码与片段", "Code & snippets"),
                        )
                        .icon(IconName::FileCode);
                        if collection != self.collection || (all && grouped) {
                            self.collection = collection;
                            if collection == Collection::Snippets {
                                self.cancel_search()?;
                                self.organize(Request::ListSnippets)?;
                            } else {
                                self.org.tag = None;
                                self.org.folder = None;
                                self.selected = 0;
                                self.refresh()?;
                            }
                        }
                        self.groups(ui, l)
                    })?;
                ui.row().w_fill().h(1).bg(palette.hairline).children(|_| {});
                ui.column().w_fill().p(8).gap(2).children(|ui| {
                    for (name, icon, message) in [
                        (
                            t(l, "暂存架", "Staging Shelf"),
                            IconName::Layers,
                            Message::ShelfOpen,
                        ),
                        (
                            t(l, "拼图", "Collage"),
                            IconName::SplitView,
                            Message::CollageOpen(vec![]),
                        ),
                        (
                            t(l, "白板", "Whiteboard"),
                            IconName::Brush,
                            Message::FullScreenDrawOpen,
                        ),
                        (
                            t(l, "设置", "Settings"),
                            IconName::Settings,
                            Message::SettingsOpen,
                        ),
                    ] {
                        if ui.sidebar_item(&mut false, true, name).icon(icon).changed() {
                            self.open_view = Some((Self::next_id(), message));
                        }
                    }
                });
                Ok(())
            })
    }

    fn toolbar(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        let was_empty = self.query.is_empty();
        let mut query = self.query.clone();
        let mut mode = self.filter;
        let mut pause = false;
        let mut submit = false;
        let mut focused = false;
        ui.row()
            .w_fill()
            .items_center()
            .p(12)
            .gap(6)
            .children(|ui| {
                let hint = t(l, "搜索剪贴板与识别文字", "Search clipboard and OCR text");
                let search = ui
                    .text_input(&mut query)
                    .w_fill()
                    .autofocus()
                    .clearable()
                    .icon(IconName::Search)
                    .placeholder(hint)
                    .aria_label(hint)
                    .response();
                focus_search(ui, &search);
                submit = search.submitted();
                focused = search.focused();
                ui.segmented(&mut mode)
                    .small()
                    .aria_label(t(l, "搜索方式", "Search mode"))
                    .children(|group| {
                        group.item(Filter::All, t(l, "分词", "Words"));
                        group.item(Filter::Substring, t(l, "子串", "Substring"));
                        group.item(Filter::Semantic, t(l, "语义", "Semantic"));
                    });
                let (icon, name) = if self.history_card_layout {
                    (IconName::List, t(l, "列表", "List"))
                } else {
                    (IconName::Card, t(l, "卡片网格", "Card grid"))
                };
                if icon_button(ui, icon, name, false, false) {
                    self.toggle_card_layout();
                }
                ui.vertical_separator();
                if icon_button(
                    ui,
                    IconName::History,
                    t(l, "最近截屏", "Recall latest"),
                    false,
                    self.recall.is_some(),
                ) {
                    match crate::client::request_async(
                        Message::CaptureRecall { offset: 0 },
                        ui.waker(),
                    ) {
                        Ok(pending) => self.recall = Some(pending),
                        Err(e) => self.notice = e.to_string(),
                    }
                }
                if icon_button(
                    ui,
                    IconName::Pin,
                    t(l, "贴出文件…", "Pin file…"),
                    false,
                    false,
                ) {
                    ui.show_file_dialog("pin-file", cpui::FileDialog::open_file());
                }
                let (icon, name) = if self.paused {
                    (IconName::Play, t(l, "恢复监听", "Resume history"))
                } else {
                    (IconName::Pause, t(l, "暂停监听", "Pause history"))
                };
                pause = icon_button(
                    ui,
                    icon,
                    name,
                    self.paused,
                    self.action.is_some() || self.total.is_none(),
                );
            });
        if query.len() > MAX_QUERY_BYTES {
            while query.len() > MAX_QUERY_BYTES {
                query.pop();
            }
            self.notice = t(
                l,
                "搜索词已截短至 1 KiB",
                "Search shortened to fit the 1 KiB limit",
            )
            .into();
        }
        if query != self.query || mode != self.filter {
            self.start_search(query, mode)?;
        }
        if pause {
            self.toggle_paused()?;
        }
        if ui.input().preedit.is_empty() {
            let cards = self.history_card_layout;
            let step = if cards { 2 } else { 1 };
            for key in &ui.input().keys {
                if !focused && !ui.key_pressed(*key) {
                    continue;
                }
                match key {
                    Key::Down => self.move_selection(step),
                    Key::Up => self.move_selection(-step),
                    Key::Left if cards && self.query.is_empty() => self.move_selection(-1),
                    Key::Right if cards && self.query.is_empty() => self.move_selection(1),
                    _ => {}
                }
            }
            if submit || ui.key_pressed(Key::Enter) {
                self.paste(
                    ui.input().shift
                        || ui
                            .input()
                            .shortcuts
                            .contains(&Shortcut::new(Key::Enter).shift()),
                )?;
            } else if let Some(event_id) = self.selected().map(|hit| hit.event_id) {
                if ui.shortcut_pressed(Shortcut::command('p')) {
                    self.act(Action::TogglePin { event_id })?;
                } else if ui.shortcut_pressed(Shortcut::command('d')) {
                    self.act(Action::ToggleFavorite { event_id })?;
                } else if [Key::Backspace, Key::Delete].into_iter().any(|key| {
                    // Editing the last character must never delete a history item.
                    if focused {
                        was_empty && self.query.is_empty() && ui.input().keys.contains(&key)
                    } else {
                        ui.key_pressed(key)
                    }
                }) {
                    self.act(Action::Delete { event_id })?;
                }
            }
        }
        Ok(())
    }

    fn results(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<bool> {
        let cards = self.history_card_layout;
        let columns = if cards { 2 } else { 1 };
        let rows = self.hits.len().div_ceil(columns);
        let height = if cards { 110 } else { 66 };
        let mut select = None;
        let mut first = None;
        let mut near_end = rows == 0;
        ui.column().fill().p(10).gap(6).children(|ui| {
            if rows == 0 {
                if self.search.is_none() && self.cursor.is_none() {
                    ui.empty(t(l, "没有匹配项", "No matches"))
                        .icon(IconName::Search)
                        .children(|_| {});
                }
                return;
            }
            let list = ui
                .list(rows)
                .fill()
                .row_height(height)
                .scrollbar_gutter()
                .show(|ui, row| {
                    // Fixed-height virtual lists start with the top visible row.
                    let base = *first.get_or_insert(row * columns);
                    ui.row().w_fill().gap(7).children(|ui| {
                        for i in row * columns..(row + 1) * columns {
                            if let Some(hit) = self.hits.get(i) {
                                if entry(ui, hit, i == self.selected, cards, l, i - base) {
                                    select = Some(i);
                                }
                            } else {
                                ui.column().w_fill().children(|_| {});
                            }
                        }
                    });
                });
            if std::mem::take(&mut self.reveal) {
                ui.scroll_to_row(&list, self.selected / columns);
            }
            near_end = ui.scroll_metrics(&list).is_some_and(|m| {
                m.offset + m.viewport + 2. * height as f32 >= rows as f32 * height as f32
            });
        });
        if let Some(i) = select {
            self.select(i);
        }
        if let Some(base) = first
            && ui.input().preedit.is_empty()
        {
            for (offset, digit) in ('1'..='9').enumerate() {
                let key = Shortcut::command(digit);
                let plain_text = ui.shortcut_pressed(key.shift());
                if (plain_text || ui.shortcut_pressed(key))
                    && let Some(hit) = self.hits.get(base + offset)
                {
                    self.act(Action::Paste {
                        event_id: hit.event_id,
                        plain_text,
                    })?;
                    break;
                }
            }
        }
        Ok(near_end && self.cursor.is_some() && self.search.is_none())
    }

    fn telemetry(&self, ui: &mut Ui<'_>, l: Locale) {
        let count = self.total.map_or_else(
            || "…".into(),
            |n| format!("{n} {}", t(l, "条记录", "entries")),
        );
        let state = match (self.total, self.paused) {
            (None, _) => t(l, "监听状态未知", "Monitor unknown"),
            (_, true) => t(l, "已暂停", "Paused"),
            (_, false) => t(l, "监听中", "Active"),
        };
        let privacy = match self.projection {
            None => t(l, "路径状态未知", "Path status unknown"),
            Some((false, _)) => t(l, "未持有剪贴板", "Clipboard unowned"),
            Some((true, ClipboardProjectionMode::ImageOnly)) => t(l, "仅图像", "Image only"),
            Some((true, ClipboardProjectionMode::Terminal)) => t(l, "终端路径", "Terminal path"),
            Some((true, ClipboardProjectionMode::FileManager)) => {
                t(l, "文件管理器", "File manager")
            }
        };
        let queue = format!("{} · {}", t(l, "队列", "Queue"), self.org.queue_count());
        let status = if self.search.is_some() {
            t(l, "搜索中…", "Searching…")
        } else if self.notice.is_empty() && self.collection != Collection::Snippets {
            if cfg!(target_os = "macos") {
                t(
                    l,
                    "⌘F 搜索 · ↑↓ 选择 · ⌘1–9 / Enter 粘贴 · ⇧ 纯文本",
                    "⌘F Search · ↑↓ Select · ⌘1–9 / Enter Paste · ⇧ Plain text",
                )
            } else {
                t(
                    l,
                    "Ctrl+F 搜索 · ↑↓ 选择 · Ctrl+1–9 / Enter 粘贴 · Shift 纯文本",
                    "Ctrl+F Search · ↑↓ Select · Ctrl+1–9 / Enter Paste · Shift Plain text",
                )
            }
        } else {
            &self.notice
        };
        theme::status_bar(
            ui,
            crate::palette(ui),
            &[&count, state, status],
            &[privacy, &queue],
        );
    }
}

fn focus_search(ui: &mut Ui<'_>, search: &cpui::Response) {
    if ui.input().preedit.is_empty() && ui.shortcut_pressed(Shortcut::command('f')) {
        ui.focus(search);
    }
}

/// Only materialize visible rows. A chip and its label share the same click target.
fn entry(
    ui: &mut Ui<'_>,
    hit: &HistoryHitDto,
    selected: bool,
    card: bool,
    l: Locale,
    offset: usize,
) -> bool {
    let theme = ui.theme();
    let swatch = parse_color_swatch(&hit.preview_text);
    let mut lines = hit.preview_text.lines();
    let fallback = if hit.has_image {
        t(l, "图像", "Image")
    } else {
        t(l, "剪贴板项目", "Clipboard item")
    };
    let first = lines.next().unwrap_or(fallback);
    let (_, area) = ui
        .column()
        .w_fill()
        .h(if card { 102 } else { 59 })
        .px(10)
        .gap(5)
        .justify_center()
        .rounded_lg()
        .bordered()
        .bg_surface()
        .overflow_hidden()
        .when(selected, |c| c.bg(theme.selection).border(1, theme.accent))
        .hover(|s| s.border(1, theme.accent))
        .children_with_response(|ui| {
            ui.row().w_fill().items_center().gap(6).children(|ui| {
                let title = if let Some((r, g, b, hex)) = &swatch {
                    ui.column()
                        .w(if card { 32 } else { 20 })
                        .h(20)
                        .bg(cpui::Color::hex(u32::from_be_bytes([0, *r, *g, *b])))
                        .rounded_md()
                        .bordered()
                        .children(|_| {});
                    hex.as_str()
                } else {
                    ui.icon(if hit.has_image {
                        IconName::Image
                    } else {
                        IconName::FileText
                    })
                    .text_color(theme.muted_foreground);
                    first
                };
                ui.text(title.chars().take(72).collect::<String>())
                    .font_semibold()
                    .truncate()
                    .w_fill();
                if hit.favorite {
                    ui.icon(IconName::Star).size(14).text_color(theme.accent);
                }
                if hit.pinned {
                    ui.icon(IconName::Pin).size(14).text_color(theme.accent);
                }
                if offset < 9 {
                    ui.kbd(offset + 1);
                }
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
            }
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                ui.badge(
                    hit.source_app
                        .as_deref()
                        .unwrap_or(fallback)
                        .chars()
                        .take(if card { 16 } else { 28 })
                        .collect::<String>(),
                );
                ui.text(format_args!("#{}", hit.event_id.0))
                    .muted()
                    .text_sm()
                    .truncate()
                    .w_fill();
            });
        });
    area.clicked()
}
