use super::*;
use crisp_ipc::{
    FolderDto, FormatDetailDto, SnippetDto, TextTransformKind as Transform, TimelineNodeDto,
};

pub const TRANSFORMS: [(Transform, &str); 12] = [
    (Transform::Trim, "Trim"),
    (Transform::PlainText, "Plain text"),
    (Transform::JsonPretty, "Format JSON"),
    (Transform::JsonMinify, "Minify JSON"),
    (Transform::UrlEncode, "URL encode"),
    (Transform::UrlDecode, "URL decode"),
    (Transform::Base64Encode, "Base64 encode"),
    (Transform::Base64Decode, "Base64 decode"),
    (Transform::Uppercase, "Uppercase"),
    (Transform::Lowercase, "Lowercase"),
    (Transform::TitleCase, "Title case"),
    (Transform::SingleLine, "Single line"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Special {
    Snippets,
    Queue,
}

#[derive(Default)]
pub struct Organization {
    pending: Vec<(u64, Request)>,
    pub folders: Vec<FolderDto>,
    pub snippets: Vec<SnippetDto>,
    pub queue: Vec<EventId>,
    pub formats: Vec<FormatDetailDto>,
    pub timeline: Vec<TimelineNodeDto>,
    pub transformed: Option<(EventId, String)>,
    pub tags: Vec<(String, u64)>,
    pub(super) folder: Option<i64>,
    pub(super) tag: Option<String>,
    pub(super) initialized: bool,
    pub(super) snippet_query: String,
    pub(super) special: Option<Special>,
    pub(super) selected_snippet: Option<EventId>,
    group_name: String,
    name: String,

    queue_known: bool,
}

impl Organization {
    pub(super) fn grouped(&self) -> bool {
        self.folder.is_some() || self.tag.is_some() || self.special.is_some()
    }

    pub(super) fn snippets_open(&self) -> bool {
        self.special == Some(Special::Snippets)
    }
    pub(super) fn queue_open(&self) -> bool {
        self.special == Some(Special::Queue)
    }

    pub(super) fn clear_transform(&mut self) {
        self.transformed = None;
        self.pending
            .retain(|(_, r)| !matches!(r, Request::ApplyTransform { .. }));
    }

    pub(super) fn queue_count(&self) -> String {
        if self.queue_known {
            self.queue.len().to_string()
        } else {
            "…".into()
        }
    }

    pub(super) fn popping(&self) -> bool {
        self.pending
            .iter()
            .any(|(_, r)| matches!(r, Request::QueuePopNext))
    }
    pub(super) fn clear_details(&mut self) {
        self.name.clear();
        self.formats.clear();
        self.timeline.clear();
        self.transformed = None;
        self.pending.retain(|(_, r)| {
            !matches!(
                r,
                Request::GetFormats(_) | Request::GetTimeline(_) | Request::ApplyTransform { .. }
            )
        });
    }

    pub(super) fn take(&mut self, id: u64) -> Option<Request> {
        let index = self.pending.iter().position(|(key, _)| *key == id)?;
        Some(self.pending.swap_remove(index).1)
    }

    /// Walk each folder once, including orphans and malformed cycles.
    pub fn tree(&self) -> Vec<(usize, &FolderDto)> {
        let mut rows = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut stack: Vec<_> = self.folders.iter().rev().map(|f| (0, f)).collect();
        stack.extend(
            self.folders
                .iter()
                .rev()
                .filter(|f| f.parent_id.is_none())
                .map(|f| (0, f)),
        );
        while let Some((level, item)) = stack.pop() {
            if seen.insert(item.id) {
                rows.push((level, item));
                stack.extend(
                    self.folders
                        .iter()
                        .rev()
                        .filter(|f| f.parent_id == Some(item.id))
                        .map(|f| (level + 1, f)),
                );
            }
        }
        rows
    }
}

impl HistoryView {
    pub fn organization(&self) -> &Organization {
        &self.org
    }

    pub(super) fn fetch_semantic(&mut self, limit: u16) -> io::Result<()> {
        let query = self.query.clone();
        let id = self.send(match self.collection {
            Collection::All => Message::HistoryOrgRequest(Request::SemanticSearch { query, limit }),
            collection => Message::HistorySemantic {
                collection,
                query,
                limit,
            },
        })?;
        self.search = Some(id);
        Ok(())
    }

    pub fn organize(&mut self, request: Request) -> io::Result<()> {
        if let Request::SemanticSearch { query, limit } = request {
            if query.trim().is_empty()
                || query.chars().any(char::is_control)
                || query.len() > MAX_QUERY_BYTES
                || !(1..=crisp_ipc::MAX_HITS).contains(&(limit as usize))
            {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            self.cancel_search()?;
            self.query = query;
            self.filter = Filter::Semantic;
            self.org.tag = None;
            self.org.folder = None;
            self.org.special = None;
            self.restore_selection = None;
            self.clear_results();
            return self.fetch_semantic(limit);
        }
        if self.org.pending.len() >= 64 {
            self.notify(
                t(
                    self.language,
                    "正在等待历史请求…",
                    "Waiting for history requests…",
                )
                .into(),
            );
            return Ok(());
        }
        if matches!(request, Request::QueuePopNext)
            && (self.closed
                || self.pending_delete.is_some()
                || self.action.is_some()
                || self.org.popping())
        {
            return Ok(());
        }
        let id = self.send(Message::HistoryOrgRequest(request.clone()))?;
        // A newer read supersedes the old one, including after a mutation.
        if matches!(
            request,
            Request::GetTimeline(_)
                | Request::GetFormats(_)
                | Request::ListFolders
                | Request::ListTags
                | Request::ListSnippets
                | Request::QueueStatus
                | Request::ApplyTransform { .. }
        ) {
            self.org
                .pending
                .retain(|(_, r)| std::mem::discriminant(r) != std::mem::discriminant(&request));
        }
        self.org.pending.push((id, request));
        Ok(())
    }

    pub(super) fn response(&mut self, id: u64, response: Reply) -> io::Result<()> {
        if let Reply::SemanticHits(hits) = response {
            if self.filter == Filter::Semantic && self.search == Some(id) {
                self.search = None;
                self.append_hits(hits)?;
            }
            return Ok(());
        }
        let Some(request) = self.org.take(id) else {
            return Ok(());
        };
        let selected = self.selected().map(|h| h.event_id);
        use Request::*;
        match (request, response) {
            (ListTags, Reply::Tags(tags)) => self.org.tags = tags,
            (ListFolders | CreateFolder { .. } | DeleteFolder(_), Reply::Folders(items)) => {
                self.org.folders = items
            }
            (ListSnippets | SetSnippet { .. } | RemoveSnippet(_), Reply::Snippets(items)) => {
                self.org.snippets = items
            }
            (GetTimeline(event), Reply::Timeline(mut items)) if Some(event) == selected => {
                items.sort_by_key(|n| n.event_id.0);
                self.org.timeline = items;
            }
            (GetFormats(event), Reply::Formats(items)) if Some(event) == selected => {
                self.org.formats = items
            }
            (
                ApplyTransform {
                    event_id: expected, ..
                },
                Reply::Transformed { event_id, preview },
            ) if event_id == expected && Some(event_id) == selected => {
                self.org.transformed = Some((event_id, preview))
            }
            (QueueStatus | QueueClear | QueueEnqueue(_), Reply::Queue(items)) => {
                self.update_queue(items)?;
            }
            (QueuePopNext, Reply::QueueNext(Some(_))) => self.close()?,
            (QueuePopNext, Reply::QueueNext(None)) => {
                self.update_queue(Vec::new())?;
                self.notify(t(self.language, "队列为空", "Queue empty").into());
            }
            (request, Reply::Ack(text)) => {
                self.notify(text);
                match request {
                    DeleteFolder(folder) => {
                        if self.org.folder == Some(folder) {
                            self.set_group(None, self.org.tag.clone())?;
                        }
                        self.organize(ListFolders)?;
                    }
                    CreateFolder { .. } => self.organize(ListFolders)?,
                    SetSnippet { .. } | RemoveSnippet(_) => self.organize(ListSnippets)?,
                    QueueClear | QueueEnqueue(_) => self.organize(QueueStatus)?,
                    AddTag { .. } | RemoveTag { .. } => {
                        if self.org.initialized
                            && !self.org.pending.iter().any(|(_, r)| matches!(r, ListTags))
                        {
                            self.organize(ListTags)?;
                        }
                        self.refresh_after(id)?;
                    }
                    MoveToFolder { .. } => self.refresh_after(id)?,
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn update_queue(&mut self, items: Vec<EventId>) -> io::Result<()> {
        let changed = !self.org.queue_known || self.org.queue != items;
        self.org.queue_known = true;
        self.org.queue = items;
        if changed && self.org.queue_open() {
            if self.org.queue.is_empty() {
                // The agent has already confirmed there are no live entries.
                // Invalidate any older page before it can repopulate the list.
                self.cancel_search()?;
                self.restore_selection = None;
                self.clear_results();
                self.set_preview_visible(false);
            } else if self.search.is_none() {
                self.refresh()?;
            }
        }
        Ok(())
    }

    pub fn set_group(&mut self, folder: Option<i64>, tag: Option<String>) -> io::Result<()> {
        self.org.special = None;
        self.org.folder = folder;
        self.org.tag = tag;
        if self.filter == Filter::Semantic {
            self.filter = Filter::All;
        }
        self.reload(false)
    }

    pub(super) fn open_special(&mut self, group: Special) -> io::Result<()> {
        self.org.special = Some(group);
        self.org.folder = None;
        self.org.tag = None;
        self.filter = Filter::All;
        self.org.snippet_query.clear();
        self.collection = Collection::All;
        self.reload(false)
    }

    pub(super) fn active_group(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        let snippets = t(l, "快捷片段", "Snippets");
        let queue = t(l, "粘贴队列", "Paste queue");
        let folders = t(l, "文件夹", "Folders");
        let label = match self.org.special {
            Some(Special::Snippets) => snippets,
            Some(Special::Queue) => queue,
            None => self
                .org
                .tag
                .as_deref()
                .or_else(|| {
                    self.org
                        .folders
                        .iter()
                        .find(|f| Some(f.id) == self.org.folder)
                        .map(|f| f.name.as_str())
                })
                .unwrap_or(folders),
        };
        let short = label
            .chars()
            .take(if label.is_ascii() { 12 } else { 7 })
            .collect::<String>();
        let text = format!("{short} ×");
        let selection = crate::palette(ui).selected;
        let (clicked, area) = ui
            .row()
            .bg(selection)
            .rounded(6)
            .px(4)
            .children_with_response(|ui| {
                ui.button(text)
                    .link()
                    .small()
                    .when(short != label, |b| b.tooltip(label))
                    .clicked()
            });
        if clicked || area.clicked() {
            self.set_group(None, None)?;
        }
        Ok(())
    }

    pub(super) fn groups(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        let folders = t(l, "文件夹", "Folders");
        let trigger = ui
            .button(t(l, "分组与标签", "Groups & tags"))
            .aria_label(t(l, "分组", "Groups"))
            .icon_end(IconName::ChevronDown)
            .icon_size(13)
            .small()
            .ghost()
            .response();
        let mut request = None;
        let mut folder = None;
        ui.popover(&trigger)
            .align(cpui::Align::Start)
            .w(210)
            .children(|ui| {
                ui.column().w_fill().gap(4).children(|ui| {
                    if ui
                        .button(t(l, "筛选侧栏", "Filter sidebar"))
                        .icon(IconName::Search)
                        .small()
                        .ghost()
                        .clicked()
                    {
                        self.show_navigation_filter = true;
                        ui.close_popover();
                        ui.request_repaint();
                    }
                    ui.text(folders).font_semibold().text_sm().muted();
                    if !self.org.folders.is_empty() {
                        let height = (ui.window_size().1 * 0.3).max(92.);
                        ui.scroll().w_fill().max_h(height).gap(2).children(|ui| {
                            for (depth, f) in self.org.tree() {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .gap(4)
                                    .pl(depth.min(4) * 8)
                                    .children(|ui| {
                                        if ui
                                            .button(f.name.chars().take(14).collect::<String>())
                                            .small()
                                            .ghost()
                                            .icon(IconName::Folder)
                                            .aria_label(format!(
                                                "{} · {}",
                                                t(l, "文件夹", "Folder"),
                                                f.name
                                            ))
                                            .when(f.name.chars().count() > 14, |b| {
                                                b.tooltip(&f.name)
                                            })
                                            .clicked()
                                        {
                                            folder = Some(f.id);
                                        }
                                        ui.spacer();
                                        if icon_button(
                                            ui,
                                            IconName::Trash,
                                            t(l, "删除文件夹", "Delete folder"),
                                            false,
                                            false,
                                        ) {
                                            request = Some(Request::DeleteFolder(f.id));
                                        }
                                    });
                            }
                        });
                    }
                    ui.row().w_fill().items_center().gap(3).children(|ui| {
                        let hint = t(l, "新文件夹名称", "New folder name");
                        ui.text_input(&mut self.org.group_name)
                            .small()
                            .max_length(64)
                            .w_fill()
                            .placeholder(hint)
                            .aria_label(hint);
                        let name = self.org.group_name.trim();
                        if icon_button(
                            ui,
                            IconName::FolderPlus,
                            t(l, "新建文件夹", "New folder"),
                            false,
                            !valid_name(name),
                        ) {
                            request = Some(Request::CreateFolder {
                                parent_id: None,
                                name: name.into(),
                            });
                        }
                    });
                });
                if folder.is_some() {
                    ui.close_popover();
                }
            });
        if let Some(request) = request {
            self.organize(request)?;
            self.org.group_name.clear();
        } else if folder.is_some() {
            self.collection = Collection::All;
            self.org.group_name.clear();
            self.set_group(folder, None)?;
            if ui.window_size().0 < FULL_RAIL_MIN {
                self.set_sidebar_visible(false);
            }
        }
        Ok(())
    }

    pub(super) fn snippets(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        keys: crate::commands::Keys<'_>,
        visible: bool,
    ) -> io::Result<()> {
        let query = self.org.snippet_query.to_lowercase();
        let items = self
            .org
            .snippets
            .iter()
            .filter(|s| {
                query.is_empty()
                    || s.shortcut.to_lowercase().contains(&query)
                    || s.preview.to_lowercase().contains(&query)
            })
            .collect::<Vec<_>>();
        let mut selected = items
            .iter()
            .position(|s| Some(s.event_id) == self.org.selected_snippet)
            .unwrap_or(0);
        let mut remove = None;
        let mut toggle = false;
        let mut paste = None;
        let mut copy = None;
        if !self.navigation_focused && ui.input().preedit.is_empty() {
            if keys.command.is_none() && ui.input().keys.contains(&Key::Down) {
                selected = (selected + 1).min(items.len().saturating_sub(1));
            }
            if keys.command.is_none() && ui.input().keys.contains(&Key::Up) {
                selected = selected.saturating_sub(1);
            }
            let event = items.get(selected).map(|s| s.event_id);
            let enter = ui.input().keys.contains(&Key::Enter);
            let shift = ui.input().shift
                || ui
                    .input()
                    .shortcuts
                    .contains(&Shortcut::new(Key::Enter).shift());
            if keys.on("snippet-remove") && event == self.org.selected_snippet {
                remove = event;
            } else if keys.on("copy") {
                copy = event;
            } else if keys.hit("paste", enter && !shift) {
                paste = event.map(|id| (id, false));
            } else if keys.hit("secondary", enter && shift) {
                paste = event.map(|id| (id, true));
            }
        }
        let p = crate::palette(ui);
        let row_height = if self.compact { 28 } else { 34 };
        let list = visible.then(|| {
            ui.list(items.len())
                .fill()
                .row_height(row_height)
                .show(|ui, i| {
                    let s = items[i];
                    let (_, row) = ui
                        .row()
                        .w_fill()
                        .px(8)
                        .h(row_height - 2)
                        .items_center()
                        .rounded(6)
                        .gap(6)
                        .when(i == selected, |r| r.bg(p.selected))
                        .when(i != selected, |r| r.hover(|s| s.bg(p.hover)))
                        .children_with_response(|ui| {
                            ui.text(&s.shortcut).font_medium().text_size(13).truncate();
                            ui.text(&s.preview).w_fill().truncate().text_sm();
                        });
                    if row.clicked() || row.secondary_clicked() {
                        ui.clear_focus();
                        ui.request_repaint();
                        selected = i;
                        let identity = (s.event_id, i);
                        if row.double_clicked() && self.feed.first_click == Some(identity) {
                            copy = Some(s.event_id);
                        }
                        self.feed.first_click = (row.clicks() == 1).then_some(identity);
                    }
                    if i == selected {
                        ui.key(("snippet-actions", s.event_id.0), |ui| {
                            ui.context_menu(&row).children(|ui| {
                                let menu = actions::Menu::new(keys, l);
                                let label = if self.preview_visible {
                                    t(l, "收起预览", "Hide preview")
                                } else {
                                    t(l, "预览", "Preview")
                                };
                                toggle = menu
                                    .item(ui, "preview", label)
                                    .icon(IconName::Eye)
                                    .clicked();
                                if menu.item(ui, "copy", t(l, "复制", "Copy")).clicked() {
                                    copy = Some(s.event_id);
                                }
                                ui.menu_separator();
                                if menu
                                    .item(ui, "snippet-remove", t(l, "移除片段", "Remove snippet"))
                                    .danger()
                                    .clicked()
                                {
                                    remove = Some(s.event_id);
                                }
                            });
                        });
                    }
                })
        });
        let event = items.get(selected).map(|s| s.event_id);
        if self.org.selected_snippet != event || self.reveal {
            self.org.selected_snippet = event;
            if let Some(list) = list {
                ui.scroll_to_row(&list, selected);
                self.reveal = false;
            }
        }
        if toggle {
            self.toggle_preview(ui);
        } else if let Some(id) = remove {
            self.organize(Request::RemoveSnippet(id))?;
        } else if let Some(event_id) = copy {
            self.act(Action::Copy { event_id })?;
        } else if let Some((event_id, plain_text)) = paste {
            self.act(Action::Paste {
                event_id,
                plain_text,
            })?;
        }
        Ok(())
    }

    pub(super) fn organize_item(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        keys: crate::commands::Keys<'_>,
    ) -> io::Result<()> {
        use Request::*;
        let mut request = None;
        if let Some(event_id) = self.selected().map(|hit| hit.event_id) {
            ui.text(t(l, "移至文件夹", "Move to folder"))
                .font_semibold();
            ui.flow().w_fill().gap(4).children(|ui| {
                if ui.button(t(l, "根目录", "Root")).small().clicked() {
                    request = Some(MoveToFolder {
                        event_id,
                        folder_id: None,
                    });
                }
                for (level, f) in self.org.tree() {
                    if ui
                        .button(format_args!("{}{}", "  ".repeat(level.min(5)), f.name))
                        .small()
                        .icon(IconName::Folder)
                        .clicked()
                    {
                        request = Some(MoveToFolder {
                            event_id,
                            folder_id: Some(f.id),
                        });
                    }
                }
            });
            ui.text(t(l, "标签与片段", "Tags & snippets"))
                .font_semibold();
            let label = t(l, "标签名或快捷短语", "Tag or shortcut");
            let input = ui
                .text_input(&mut self.org.name)
                .w_fill()
                .max_length(64)
                .placeholder(label)
                .aria_label(label)
                .response();
            let name = self.org.name.trim();
            let valid = valid_name(name);
            if !valid && matches!(keys.command, Some("tag-add" | "tag-remove" | "snippet-set")) {
                ui.focus(&input);
            }
            ui.flow().w_fill().gap(4).disabled(!valid).children(|ui| {
                if ui.button(t(l, "添加标签", "Add tag")).small().clicked()
                    || (valid && keys.on("tag-add"))
                {
                    request = Some(AddTag {
                        event_id,
                        tag: name.into(),
                    });
                }
                if ui.button(t(l, "移除标签", "Remove tag")).small().clicked()
                    || (valid && keys.on("tag-remove"))
                {
                    request = Some(RemoveTag {
                        event_id,
                        tag: name.into(),
                    });
                }
                if ui
                    .button(t(l, "设置快捷短语", "Set shortcut"))
                    .small()
                    .clicked()
                    || (valid && keys.on("snippet-set"))
                {
                    request = Some(SetSnippet {
                        event_id,
                        shortcut: name.into(),
                    });
                }
            });
            if ui
                .button(t(l, "移除片段", "Remove snippet"))
                .small()
                .ghost()
                .clicked()
            {
                request = Some(RemoveSnippet(event_id));
            }
            ui.separator();
        }
        if let Some(request) = request {
            self.organize(request)?;
        }
        Ok(())
    }

    pub(super) fn queue_actions(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        let mut request = None;
        ui.flow().w_fill().gap(4).children(|ui| {
            if ui
                .button(t(l, "复制下一条", "Copy next"))
                .small()
                .disabled(self.action.is_some() || self.org.popping())
                .clicked()
            {
                request = Some(Request::QueuePopNext);
            }
            if ui
                .button(t(l, "清空队列", "Clear queue"))
                .small()
                .ghost()
                .clicked()
            {
                request = Some(Request::QueueClear);
            }
        });
        if let Some(request) = request {
            self.organize(request)?;
        }
        Ok(())
    }
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= crisp_ipc::MAX_NAME_BYTES
        && !name.chars().any(char::is_control)
}
