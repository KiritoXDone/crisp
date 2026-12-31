//! The list's context menu and the inspector share item actions and key hints.
use super::{
    preview::{Drawer, Kind},
    *,
};
use crate::commands::{Chord, Item, Keys};

// Resolve bindings only while a menu is open. A chord needs both strokes,
// whereas CPUI has a dedicated right-aligned slot for a single shortcut.
pub(super) struct Menu<'a> {
    keys: Keys<'a>,
    items: Vec<Item>,
}

impl<'a> Menu<'a> {
    pub fn new(keys: Keys<'a>, l: Locale) -> Self {
        Self {
            keys,
            items: crate::commands::list("history", l),
        }
    }

    pub fn item<'u, 'ui>(
        &self,
        ui: &'u mut Ui<'ui>,
        id: &str,
        label: &str,
    ) -> cpui::Element<'u, 'ui, cpui::MenuItem> {
        let item = self
            .items
            .iter()
            .find(|i| i.id == id)
            .expect("history menu command");
        match self.keys.hint(id, item.default) {
            Some(Chord(key, None)) => ui.menu_item(label).shortcut(key),
            Some(chord) => ui.menu_item(format_args!("{label}  {chord}")),
            None => ui.menu_item(label),
        }
        .icon(item.icon)
    }
}

impl HistoryView {
    pub(super) fn item_actions(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        keys: Keys<'_>,
        from_row: bool,
    ) -> io::Result<()> {
        let Some(hit) = self.selected() else {
            return Ok(());
        };
        let event_id = hit.event_id;
        let (favorite, pinned, ocr) = (hit.favorite, hit.pinned, !hit.ocr_highlights.is_empty());
        let kind = self.preview.kind;
        let active = !from_row && self.preview.transform.is_some();
        let busy = self.action.is_some() || self.org.popping();
        let menu = Menu::new(keys, l);
        if from_row {
            let label = if self.preview_visible {
                t(l, "收起预览", "Hide preview")
            } else {
                t(l, "预览", "Preview")
            };
            if menu
                .item(ui, "preview", label)
                .icon(IconName::Eye)
                .clicked()
            {
                self.toggle_preview(ui);
            }
            ui.menu_separator();
        }
        let label = if active {
            t(l, "复制处理结果", "Copy result")
        } else {
            t(l, "复制", "Copy")
        };
        if menu
            .item(ui, "copy", label)
            .disabled(busy || (active && self.transformed().is_none()))
            .clicked()
        {
            if from_row {
                self.act(Action::Copy { event_id })?;
            } else {
                self.copy_selected(event_id, false)?;
            }
        }
        let secondary = match kind {
            Kind::Image if ocr => Some(t(l, "复制文字", "Copy text")),
            Kind::Image => None,
            Kind::Color(_) => Some(t(l, "复制 RGB", "Copy RGB")),
            Kind::Text => Some(t(l, "纯文本", "Plain text")),
        };
        if let Some(label) = secondary
            && menu.item(ui, "secondary", label).disabled(busy).clicked()
        {
            self.activate(ui, true, l)?;
        }
        if kind == Kind::Image
            && menu
                .item(ui, "path", t(l, "复制路径", "Copy path"))
                .disabled(busy)
                .clicked()
        {
            self.act(Action::CopyPath { event_id })?;
        }
        ui.menu_separator();
        if kind == Kind::Text
            && menu
                .item(ui, "transform", t(l, "文本处理", "Transform"))
                .clicked()
        {
            self.toggle_drawer(ui, event_id, Drawer::Transform)?;
        }
        if kind == Kind::Image {
            let label = if pinned {
                t(l, "取消置顶", "Unpin")
            } else {
                t(l, "置顶贴图", "Pin")
            };
            if menu.item(ui, "pin", label).disabled(busy).clicked() {
                self.act(Action::TogglePin { event_id })?;
            }
        }
        if !matches!(kind, Kind::Color(_))
            && menu.item(ui, "stage", t(l, "暂存", "Stage")).clicked()
        {
            self.open_view = Some((Self::next_id(), crate::shelf::Shelf::add(event_id)));
        }
        let fav = if favorite {
            t(l, "取消收藏", "Unfavorite")
        } else {
            t(l, "收藏", "Favorite")
        };
        if menu.item(ui, "favorite", fav).disabled(busy).clicked() {
            self.act(Action::ToggleFavorite { event_id })?;
        }
        if menu
            .item(ui, "tags", t(l, "归档与标签", "Tag & Folder"))
            .clicked()
        {
            self.toggle_drawer(ui, event_id, Drawer::Organize)?;
        }
        if !self.org.queue_open()
            && menu
                .item(ui, "enqueue", t(l, "加入粘贴队列", "Enqueue"))
                .disabled(busy)
                .clicked()
        {
            self.organize(Request::QueueEnqueue(event_id))?;
        }
        ui.menu_separator();
        if menu
            .item(ui, "delete", t(l, "删除", "Delete"))
            .danger()
            .disabled(busy)
            .clicked()
        {
            self.act(Action::Delete { event_id })?;
        }
        Ok(())
    }
}
