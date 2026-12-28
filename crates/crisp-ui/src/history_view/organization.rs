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
    pub(super) snippets_tab: bool,
    pub(super) sidebar: bool,
    name: String,
    transforms: bool,
    queue_known: bool,
}

impl Organization {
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
            self.notice = "Waiting for history requests…".into();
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
                self.hits = hits;
                self.select(0);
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
                    self.notice = "Queue empty".into();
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

    pub(super) fn queue_bar(&mut self, ui: &mut Ui<'_>) -> io::Result<()> {
        use Request::*;
        let mut request = None;
        ui.row().w_fill().gap(6).items_center().children(|ui| {
            let count = if self.org.queue_known {
                self.org.queue.len().to_string()
            } else {
                "…".into()
            };
            if ui
                .button(format_args!("Queue · {count}"))
                .small()
                .tooltip("Refresh queue")
                .clicked()
            {
                request = Some(QueueStatus);
            }
            if let Some(event) = self.org.queue.first() {
                ui.text(format_args!("Next #{}", event.0)).text_sm();
            }
            if let Some(hit) = self.selected()
                && ui.button("Enqueue").small().clicked()
            {
                request = Some(QueueEnqueue(hit.event_id));
            }
            if ui
                .button("Paste next")
                .small()
                .disabled(self.action.is_some() || self.org.popping())
                .clicked()
            {
                request = Some(QueuePopNext);
            }
            if ui.button("Clear queue").small().clicked() {
                request = Some(QueueClear);
            }
            if ui
                .button("Groups & tags")
                .small()
                .when(self.org.sidebar, |b| b.primary())
                .clicked()
            {
                self.org.sidebar = !self.org.sidebar;
                if self.org.sidebar {
                    request = Some(ListFolders);
                }
            }
            if ui
                .button("Snippets")
                .small()
                .when(self.org.snippets_tab, |b| b.primary())
                .clicked()
            {
                self.org.snippets_tab = !self.org.snippets_tab;
                if self.org.snippets_tab {
                    request = Some(ListSnippets);
                }
            }
        });
        if let Some(r) = request {
            self.organize(r)?;
        }
        Ok(())
    }

    pub(super) fn groups(&mut self, ui: &mut Ui<'_>) -> io::Result<()> {
        use Request::*;
        let mut folder = self.org.folder;
        let mut tag = self.org.tag.clone();
        let mut request = None;
        ui.scroll().w(185).h_fill().gap(6).children(|ui| {
            ui.text("Groups").font_semibold();
            if ui
                .button("All folders")
                .small()
                .w_fill()
                .when(folder.is_none(), |b| b.primary())
                .clicked()
            {
                folder = None;
            }
            // Moving the current hit must not switch the search into the
            // destination folder before we have captured its event ID.
            for (level, f) in self.org.tree() {
                ui.row().w_fill().gap(3).children(|ui| {
                    if ui
                        .button(format_args!("{}{}", "  ".repeat(level.min(6)), f.name))
                        .small()
                        .w_fill()
                        .when(folder == Some(f.id), |b| b.primary())
                        .clicked()
                    {
                        folder = Some(f.id);
                    }
                    if let Some(hit) = self.selected()
                        && ui
                            .button("→")
                            .small()
                            .tooltip("Move selected item here")
                            .clicked()
                    {
                        request = Some(MoveToFolder {
                            event_id: hit.event_id,
                            folder_id: Some(f.id),
                        });
                    }
                });
            }
            ui.text_input(&mut self.org.name)
                .w_fill()
                .max_length(64)
                .placeholder("Name, tag or shortcut");
            let name = self.org.name.trim().to_string();
            let valid = !name.is_empty() && !name.chars().any(char::is_control);
            ui.flow().w_fill().gap(4).children(|ui| {
                if ui.button("+ Folder").small().disabled(!valid).clicked() {
                    request = Some(CreateFolder {
                        parent_id: folder,
                        name: name.clone(),
                    });
                }
                if let Some(id) = folder
                    && ui.button("Delete").small().danger().clicked()
                {
                    request = Some(DeleteFolder(id));
                }
                if let Some(hit) = self.selected() {
                    let event_id = hit.event_id;
                    if ui.button("Move to root").small().clicked() {
                        request = Some(MoveToFolder {
                            event_id,
                            folder_id: None,
                        });
                    }
                    if ui.button("+ Snippet").small().disabled(!valid).clicked() {
                        request = Some(SetSnippet {
                            event_id,
                            shortcut: name.clone(),
                        });
                    }
                    if ui.button("+ Tag").small().disabled(!valid).clicked() {
                        request = Some(AddTag {
                            event_id,
                            tag: name.clone(),
                        });
                    }
                    if ui.button("− Tag").small().disabled(!valid).clicked() {
                        request = Some(RemoveTag {
                            event_id,
                            tag: name.clone(),
                        });
                    }
                }
            });
            ui.text("Tag filter").font_semibold();
            ui.flow().w_fill().gap(4).children(|ui| {
                if ui
                    .button("Filter by name")
                    .small()
                    .disabled(!valid)
                    .clicked()
                {
                    if !self.org.tags.contains(&name) {
                        self.org.tags.push(name.clone());
                    }
                    tag = Some(name);
                }
                if ui.button("All tags").small().clicked() {
                    tag = None;
                }
                for t in &self.org.tags {
                    if ui
                        .button(t)
                        .small()
                        .when(tag.as_ref() == Some(t), |b| b.primary())
                        .clicked()
                    {
                        tag = Some(t.clone());
                    }
                }
            });
        });
        if folder != self.org.folder || tag != self.org.tag {
            self.set_group(folder, tag)?;
        }
        if let Some(r) = request {
            self.organize(r)?;
        }
        Ok(())
    }

    pub(super) fn snippets(&mut self, ui: &mut Ui<'_>) -> io::Result<()> {
        let mut remove = None;
        let mut paste = None;
        ui.scroll().fill().gap(6).children(|ui| {
            ui.text("Set shortcuts under Groups & tags")
                .muted()
                .text_sm();
            for s in &self.org.snippets {
                ui.row().w_fill().gap(6).items_center().children(|ui| {
                    if ui.button(&s.shortcut).small().clicked() {
                        paste = Some(s.event_id);
                    }
                    ui.text(&s.preview).w_fill().truncate();
                    if ui.button("Remove").small().clicked() {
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

    pub(super) fn inspector(&mut self, ui: &mut Ui<'_>, event_id: EventId) -> io::Result<()> {
        let mut request = None;
        ui.flow().w_fill().gap(4).children(|ui| {
            if ui.button("Formats").small().clicked() {
                request = Some(Request::GetFormats(event_id));
            }
            if ui.button("Timeline").small().clicked() {
                request = Some(Request::GetTimeline(event_id));
            }
            if ui.button("Transform").small().clicked() {
                self.org.transforms = !self.org.transforms;
            }
        });
        if self.org.transforms {
            ui.flow().w_fill().gap(4).children(|ui| {
                for (transform, label) in TRANSFORMS {
                    if ui.button(label).small().clicked() {
                        request = Some(Request::ApplyTransform {
                            event_id,
                            transform,
                        });
                    }
                }
            });
            if let Some((_, text)) = &self.org.transformed {
                ui.text(text).w_fill().selectable();
                if ui.button("Copy preview").small().clicked() {
                    ui.copy_text(text);
                }
            }
        }
        for f in &self.org.formats {
            ui.text(format_args!(
                "{} · {} B · {} #{} · {}",
                f.format_name, f.byte_len, f.platform, f.item_order, f.transfer_semantics
            ))
            .w_fill()
            .text_sm();
        }
        for node in &self.org.timeline {
            let parent = node
                .provenance_parent_id
                .map(|p| format!("#{} → ", p.0))
                .unwrap_or_default();
            ui.text(format_args!(
                "{parent}#{} · {:?} · {}",
                node.event_id.0, node.origin, node.preview
            ))
            .w_fill()
            .text_sm();
        }
        if let Some(r) = request {
            self.organize(r)?;
        }
        Ok(())
    }
}
