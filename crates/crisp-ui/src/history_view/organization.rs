use super::*;
use crisp_ipc::{
    FolderDto, FormatDetailDto, SnippetDto, TextTransformKind as Transform, TimelineNodeDto,
};

pub const TRANSFORMS: [(Transform, &str); 11] = [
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
];

#[derive(Default)]
pub struct Organization {
    pending: Vec<(u64, Request)>,
    pub folders: Vec<FolderDto>,
    pub snippets: Vec<SnippetDto>,
    pub queue: Vec<EventId>,
    pub formats: Vec<FormatDetailDto>,
    pub timeline: Vec<TimelineNodeDto>,
    pub transformed: Option<(EventId, String)>,
    pub tags: Vec<String>,
    pub(super) folder: Option<i64>,
    pub(super) tag: Option<String>,
    pub(super) initialized: bool,
    pub(super) snippet_query: String,
    group_name: String,
    name: String,

    queue_known: bool,
}

impl Organization {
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
            self.query = query.clone();
            self.filter = Filter::Semantic;
            self.org.tag = None;
            self.org.folder = None;
            self.hits.clear();
            self.cursor = None;
            self.select(0);
            let id = self.send(Message::HistoryOrgRequest(Request::SemanticSearch {
                query,
                limit,
            }))?;
            self.search = Some((id, false));
            return Ok(());
        }
        if self.org.pending.len() >= 64 {
            self.notice = t(
                self.language,
                "正在等待历史请求…",
                "Waiting for history requests…",
            )
            .into();
            return Ok(());
        }
        if matches!(request, Request::QueuePopNext) && (self.action.is_some() || self.org.popping())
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
            if self.filter == Filter::Semantic && self.search == Some((id, false)) {
                self.search = None;
                self.append_hits(hits);
                self.select(0);
                self.reveal = true;
            }
            return Ok(());
        }
        let Some(request) = self.org.take(id) else {
            return Ok(());
        };
        let selected = self.selected().map(|h| h.event_id);
        use Request::*;
        match (request, response) {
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
            (ApplyTransform { .. }, Reply::Transformed { event_id, preview }) => {
                self.org.transformed = Some((event_id, preview))
            }
            (QueueStatus | QueueClear | QueueEnqueue(_), Reply::Queue(items)) => {
                self.org.queue_known = true;
                self.org.queue = items;
            }
            (QueuePopNext, Reply::QueueNext(next)) => {
                if let Some(event_id) = next {
                    self.act(Action::Paste {
                        event_id,
                        plain_text: false,
                    })?;
                } else {
                    self.notice = t(self.language, "队列为空", "Queue empty").into();
                }
                self.organize(QueueStatus)?;
            }
            (request, Reply::Ack(text)) => {
                self.notice = text;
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
                    AddTag { tag, .. } => {
                        if !self.org.tags.contains(&tag) {
                            self.org.tags.push(tag);
                        }
                        self.refresh()?;
                    }
                    MoveToFolder { .. } | RemoveTag { .. } => self.refresh()?,
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub fn set_group(&mut self, folder: Option<i64>, tag: Option<String>) -> io::Result<()> {
        self.org.folder = folder;
        self.org.tag = tag;
        if self.filter == Filter::Semantic {
            self.filter = Filter::All;
        }
        self.selected = 0;
        self.refresh()
    }

    pub(super) fn groups(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        use Request::*;
        let mut folder = self.org.folder;
        let mut tag = self.org.tag.clone();
        let mut request = None;
        ui.row()
            .w_fill()
            .items_center()
            .gap(4)
            .pt(10)
            .children(|ui| {
                ui.icon(IconName::Folder).size(15);
                ui.text(t(l, "文件夹", "Folders"))
                    .w_fill()
                    .font_semibold()
                    .text_sm();
                if icon_button(
                    ui,
                    IconName::Refresh,
                    t(l, "刷新文件夹", "Refresh folders"),
                    false,
                    false,
                ) {
                    request = Some(ListFolders);
                }
            });
        if folder.is_some()
            && ui
                .button(t(l, "全部文件夹", "All folders"))
                .small()
                .ghost()
                .w_fill()
                .clicked()
        {
            folder = None;
        }
        for (level, f) in self.org.tree() {
            ui.sidebar_item(
                &mut folder,
                Some(f.id),
                format_args!("{}{}", "  ".repeat(level.min(5)), f.name),
            )
            .icon(IconName::Folder)
            .tooltip(&f.name);
        }
        let hint = t(l, "文件夹或标签名", "Folder or tag name");
        ui.text_input(&mut self.org.group_name)
            .small()
            .max_length(64)
            .w_fill()
            .placeholder(hint)
            .aria_label(hint);
        let name = self.org.group_name.trim();
        let valid = !name.is_empty() && !name.chars().any(char::is_control);
        ui.row().w_fill().gap(4).children(|ui| {
            if ui
                .button(t(l, "新建文件夹", "New folder"))
                .icon(IconName::FolderPlus)
                .w_fill()
                .small()
                .disabled(!valid)
                .clicked()
            {
                request = Some(CreateFolder {
                    parent_id: folder,
                    name: name.into(),
                });
            }
            if let Some(id) = folder
                && icon_button(
                    ui,
                    IconName::Trash,
                    t(l, "删除文件夹", "Delete folder"),
                    false,
                    false,
                )
            {
                request = Some(DeleteFolder(id));
            }
        });
        ui.row()
            .w_fill()
            .items_center()
            .gap(4)
            .pt(10)
            .children(|ui| {
                ui.icon(IconName::Tag).size(15);
                ui.text(t(l, "标签", "Tags")).font_semibold().text_sm();
            });
        if ui
            .button(t(l, "按名称筛选", "Filter by name"))
            .small()
            .w_fill()
            .disabled(!valid)
            .clicked()
        {
            if !self.org.tags.iter().any(|s| s == name) {
                self.org.tags.push(name.into());
            }
            tag = Some(name.into());
        }
        if tag.is_some()
            && ui
                .button(t(l, "全部标签", "All tags"))
                .small()
                .ghost()
                .w_fill()
                .clicked()
        {
            tag = None;
        }
        for name in &self.org.tags {
            ui.sidebar_item(&mut tag, Some(name.clone()), name)
                .icon(IconName::Tag)
                .tooltip(name);
        }
        if folder != self.org.folder || tag != self.org.tag {
            if self.collection == Collection::Snippets {
                self.collection = Collection::All;
            }
            self.set_group(folder, tag)?;
        }
        if let Some(request) = request {
            self.organize(request)?;
        }
        Ok(())
    }

    pub(super) fn snippets(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        let mut remove = None;
        let mut paste = None;
        theme::panel_header(
            ui,
            IconName::FileCode,
            t(l, "代码与片段", "Code & snippets"),
            t(l, "在整理中设置快捷短语", "Set shortcuts in Organize"),
            |_| {},
        );
        ui.column().w_fill().px(14).children(|ui| {
            let search = ui
                .text_input(&mut self.org.snippet_query)
                .icon(IconName::Search)
                .autofocus()
                .clearable()
                .w_fill()
                .placeholder(t(l, "搜索片段", "Search snippets"))
                .response();
            focus_search(ui, &search);
        });
        let query = self.org.snippet_query.to_lowercase();
        ui.scroll().fill().p(14).gap(8).children(|ui| {
            for s in &self.org.snippets {
                if !query.is_empty()
                    && !s.shortcut.to_lowercase().contains(&query)
                    && !s.preview.to_lowercase().contains(&query)
                {
                    continue;
                }
                ui.row()
                    .w_fill()
                    .gap(8)
                    .p(8)
                    .bg_surface()
                    .bordered()
                    .rounded_lg()
                    .items_center()
                    .children(|ui| {
                        if ui.button(&s.shortcut).small().clicked() {
                            paste = Some(s.event_id);
                        }
                        ui.text(&s.preview).w_fill().truncate();
                        if icon_button(
                            ui,
                            IconName::Trash,
                            t(l, "移除片段", "Remove snippet"),
                            false,
                            false,
                        ) {
                            remove = Some(s.event_id);
                        }
                    });
            }
        });
        if let Some(id) = remove {
            self.organize(Request::RemoveSnippet(id))?;
        }
        if let Some(event_id) = paste {
            self.act(Action::Paste {
                event_id,
                plain_text: false,
            })?;
        }
        Ok(())
    }

    pub(super) fn organize_item(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        use Request::*;
        let mut request = None;
        if let Some((event_id, favorite, pinned)) =
            self.selected().map(|h| (h.event_id, h.favorite, h.pinned))
        {
            ui.flow().w_fill().gap(6).children(|ui| -> io::Result<()> {
                if ui
                    .button(if favorite {
                        t(l, "取消收藏", "Unfavorite")
                    } else {
                        t(l, "收藏", "Favorite")
                    })
                    .icon(IconName::Star)
                    .small()
                    .when(favorite, |b| b.primary())
                    .clicked()
                {
                    self.act(Action::ToggleFavorite { event_id })?;
                }
                if ui
                    .button(if pinned {
                        t(l, "取消置顶", "Unpin")
                    } else {
                        t(l, "置顶", "Pin")
                    })
                    .icon(IconName::Pin)
                    .small()
                    .when(pinned, |b| b.primary())
                    .clicked()
                {
                    self.act(Action::TogglePin { event_id })?;
                }
                if ui
                    .button(t(l, "暂存", "Stage"))
                    .icon(IconName::Layers)
                    .small()
                    .clicked()
                {
                    self.open_view = Some((Self::next_id(), crate::shelf::Shelf::add(event_id)));
                }
                Ok(())
            })?;
            ui.separator();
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
            ui.text_input(&mut self.org.name)
                .w_fill()
                .max_length(64)
                .placeholder(label)
                .aria_label(label);
            let name = self.org.name.trim();
            let valid = !name.is_empty() && !name.chars().any(char::is_control);
            ui.flow().w_fill().gap(4).disabled(!valid).children(|ui| {
                if ui.button(t(l, "添加标签", "Add tag")).small().clicked() {
                    request = Some(AddTag {
                        event_id,
                        tag: name.into(),
                    });
                }
                if ui.button(t(l, "移除标签", "Remove tag")).small().clicked() {
                    request = Some(RemoveTag {
                        event_id,
                        tag: name.into(),
                    });
                }
                if ui
                    .button(t(l, "设置快捷短语", "Set shortcut"))
                    .small()
                    .clicked()
                {
                    request = Some(SetSnippet {
                        event_id,
                        shortcut: name.into(),
                    });
                }
            });
            ui.separator();
        }
        ui.row().w_fill().gap(6).items_center().children(|ui| {
            ui.text(format_args!(
                "{} · {}",
                t(l, "粘贴队列", "Paste queue"),
                self.org.queue_count()
            ))
            .font_semibold()
            .w_fill();
            if let Some(first) = self.org.queue.first() {
                ui.text(format_args!("{} #{}", t(l, "下一个", "Next"), first.0))
                    .text_sm()
                    .muted();
            }
            if icon_button(
                ui,
                IconName::Refresh,
                t(l, "刷新队列", "Refresh queue"),
                false,
                false,
            ) {
                request = Some(QueueStatus);
            }
        });
        ui.flow().w_fill().gap(4).children(|ui| {
            if let Some(hit) = self.selected()
                && ui.button(t(l, "加入队列", "Enqueue")).small().clicked()
            {
                request = Some(QueueEnqueue(hit.event_id));
            }
            if ui
                .button(t(l, "粘贴下一个", "Paste next"))
                .small()
                .disabled(self.action.is_some() || self.org.popping())
                .clicked()
            {
                request = Some(QueuePopNext);
            }
            if ui.button(t(l, "清空队列", "Clear queue")).small().clicked() {
                request = Some(QueueClear);
            }
        });
        if let Some(request) = request {
            self.organize(request)?;
        }
        Ok(())
    }
}
