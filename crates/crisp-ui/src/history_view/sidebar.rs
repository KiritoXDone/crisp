//! Finder-style navigation. Fixed collections stay reachable while tags scroll.
use super::{organization::Special, preview::Drawer, *};

fn tag_color(name: &str) -> cpui::Color {
    let colors = [
        0xe4655c, 0xe79440, 0xd6aa3b, 0x44ad78, 0x4b90e0, 0xa474d0, 0x9399a3,
    ];
    let index = name
        .bytes()
        .fold(0usize, |n, b| (n * 31 + b as usize) % colors.len());
    cpui::Color::hex(colors[index])
}

impl HistoryView {
    pub(super) fn sidebar(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        width: f32,
        keys: crate::commands::Keys<'_>,
        left: crate::theme::caption::Buttons,
    ) -> io::Result<()> {
        let p = crate::palette(ui);
        let style = crate::theme::navigation_style(ui);
        let bar = ui.title_bar_insets();
        let client = crate::theme::client_title_bar(bar);
        let inline_search = client && left.is_empty();
        let mut selected = (!self.org.grouped()).then_some(self.collection);
        let mut special = self.org.special;
        let mut chosen = None;
        ui.column()
            .w(width)
            .h_fill()
            .gap(3)
            .px(if client { 8 } else { 10 })
            .when(inline_search, |s| s.pt(12))
            .pb(12)
            .bg(p.rail_bg)
            .overflow_hidden()
            .children(|ui| {
                let placeholder = t(l, "筛选分组与标签", "Filter groups and tags");
                ui.row()
                    .w_fill()
                    .h(if inline_search {
                        31.
                    } else if client {
                        52.
                    } else {
                        bar.height.max(43.)
                    })
                    .when(!left.is_empty(), |row| row.pl(4))
                    .drag_window()
                    .items_center()
                    .gap(3)
                    .justify_end()
                    .children(|ui| {
                        if !left.is_empty() {
                            left.show(ui, l);
                            ui.spacer();
                        }
                        if inline_search {
                            self.navigation_focused =
                                ui.column().w_fill().pl(2).gap(0).children(|ui| {
                                    crate::theme::navigation_search(
                                        ui,
                                        &mut self.navigation_query,
                                        placeholder,
                                    )
                                    .focused()
                                });
                        }
                        if icon_button(
                            ui,
                            IconName::Sidebar,
                            t(l, "收起侧栏", "Hide sidebar"),
                            false,
                            false,
                        ) {
                            self.sidebar_visible = false;
                        }
                    });
                if !inline_search {
                    self.navigation_focused = crate::theme::navigation_search(
                        ui,
                        &mut self.navigation_query,
                        placeholder,
                    )
                    .focused();
                }
                let query = self.navigation_query.trim().to_lowercase();
                let matches = |text: &str| query.is_empty() || text.to_lowercase().contains(&query);
                ui.with_theme(style, |ui| {
                    for (scope, label, icon, id) in Self::collections(l) {
                        if keys.on(id) {
                            selected = Some(scope);
                        }
                        if !matches(label) {
                            continue;
                        }
                        ui.sidebar_item(&mut selected, Some(scope), label)
                            .icon(crate::theme::glyph(icon))
                            .hover_background(p.hover)
                            .when(scope == Collection::All, |row| {
                                row.badge(self.total.map_or_else(|| "…".into(), |n| n.to_string()))
                            });
                    }
                    for (value, label, icon) in [
                        (
                            Special::Snippets,
                            t(l, "快捷片段", "Snippets"),
                            IconName::Zap,
                        ),
                        (
                            Special::Queue,
                            t(l, "粘贴队列", "Paste queue"),
                            IconName::ListOrdered,
                        ),
                    ] {
                        if matches(label) {
                            ui.sidebar_item(&mut special, Some(value), label)
                                .icon(crate::theme::glyph(icon))
                                .hover_background(p.hover)
                                .when(value == Special::Queue, |item| {
                                    item.badge(self.org.queue_count())
                                });
                        }
                    }
                });
                ui.row()
                    .w_fill()
                    .h(35)
                    .items_center()
                    .pl(8)
                    .pt(6)
                    .children(|ui| {
                        ui.text(t(l, "标签", "Tags"))
                            .text_size(12)
                            .text_color(p.dim)
                            .w_fill();
                        if icon_button(
                            ui,
                            IconName::Plus,
                            t(l, "给当前记录添加标签", "Tag selected item"),
                            false,
                            self.selected().is_none() || self.org.snippets_open(),
                        ) {
                            self.set_preview_visible(true);
                            self.preview.drawer = Some(Drawer::Organize);
                        }
                    });
                let filtered = (!query.is_empty()).then(|| {
                    self.org
                        .tags
                        .iter()
                        .enumerate()
                        .filter_map(|(i, (name, _))| matches(name).then_some(i))
                        .collect::<Vec<_>>()
                });
                let count = filtered.as_ref().map_or(self.org.tags.len(), Vec::len);
                if count == 0 {
                    ui.column().w_fill().px(8).children(|ui| {
                        ui.text(if query.is_empty() {
                            t(l, "暂无标签", "No tags yet")
                        } else {
                            t(l, "没有匹配的标签", "No matching tags")
                        })
                        .text_color(p.dim)
                        .text_size(12);
                    });
                } else {
                    let active = self
                        .org
                        .tags
                        .iter()
                        .position(|(tag, _)| Some(tag) == self.org.tag.as_ref());
                    ui.list(count)
                        .fill()
                        .estimated_row_height(31)
                        .show(|ui, i| {
                            let i = filtered.as_ref().map_or(i, |items| items[i]);
                            let (tag, count) = &self.org.tags[i];
                            let mut current = active;
                            ui.with_theme(style, |ui| {
                                ui.sidebar_item(&mut current, Some(i), tag)
                                    .dot(tag_color(tag))
                                    .hover_background(p.hover)
                                    .badge(count);
                            });
                            if current != active {
                                chosen = Some(tag.clone());
                            }
                            ui.row().h(3).children(|_| {});
                        });
                }
            });
        if let Some(tag) = chosen {
            self.collection = Collection::All;
            return self.set_group(None, Some(tag));
        }
        if special != self.org.special
            && let Some(next) = special
        {
            return self.open_special(next);
        }
        if let Some(next) = selected {
            self.change_collection(next)?;
        }
        Ok(())
    }
}
