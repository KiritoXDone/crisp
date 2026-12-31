//! Finder-style navigation. Fixed collections stay reachable while tags scroll.
use super::{organization::Special, *};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Collection(Collection),
    Special(Special),
}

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
    ) -> io::Result<()> {
        let p = crate::palette(ui);
        let style = cpui::Theme {
            row_height: 30.,
            control_height: 30.,
            muted_foreground: ui.theme().muted_foreground,
            ..crate::theme::navigation_style(ui, p.hover)
        };
        let expanded = self.sidebar_visible;
        let active = self
            .org
            .special
            .map(Section::Special)
            .or_else(|| (!self.org.grouped()).then_some(Section::Collection(self.collection)));
        let mut choice = None;
        let mut chosen = None;
        ui.column()
            .w(width)
            .h_fill()
            .gap(3)
            .px(if expanded { 8 } else { 7 })
            .pb(12)
            .overflow_hidden()
            .children(|ui| {
                if self.show_navigation_filter
                    || self.navigation_focused
                    || !self.navigation_query.is_empty()
                {
                    let search = crate::theme::navigation_search(
                        ui,
                        &mut self.navigation_query,
                        t(l, "筛选侧栏", "Filter sidebar"),
                    );
                    if std::mem::take(&mut self.show_navigation_filter) {
                        ui.focus(&search);
                        self.navigation_focused = true;
                    } else {
                        self.navigation_focused = search.focused();
                    }
                }
                ui.row().h(4).children(|_| {});
                let query = self.navigation_query.trim().to_lowercase();
                let matches = |text: &str| query.is_empty() || text.to_lowercase().contains(&query);
                ui.with_theme(style, |ui| {
                    use Section::{Collection as Library, Special as Group};
                    for (item, label, icon, id) in [
                        (
                            Library(Collection::All),
                            t(l, "全部", "All"),
                            IconName::List,
                            "all",
                        ),
                        (
                            Library(Collection::Images),
                            t(l, "图片", "Images"),
                            IconName::Image,
                            "images",
                        ),
                        (
                            Library(Collection::Text),
                            t(l, "文本", "Text"),
                            IconName::Type,
                            "text",
                        ),
                        (
                            Library(Collection::Favorites),
                            t(l, "收藏", "Favorites"),
                            IconName::Star,
                            "favorites",
                        ),
                        (
                            Group(Special::Snippets),
                            t(l, "快捷片段", "Snippets"),
                            IconName::Zap,
                            "snippets",
                        ),
                        (
                            Group(Special::Queue),
                            t(l, "粘贴队列", "Paste queue"),
                            IconName::ListOrdered,
                            "queue",
                        ),
                    ] {
                        if keys.on(id) {
                            choice = Some(item);
                        }
                        if !matches(label) {
                            continue;
                        }
                        if item == Group(Special::Snippets) && query.is_empty() {
                            ui.row().h(6).children(|_| {});
                        }
                        let clicked = if expanded {
                            let mut selected = active;
                            ui.sidebar_item(&mut selected, Some(item), label)
                                .icon(crate::theme::glyph(icon))
                                .row_style(crate::theme::navigation_row)
                                .when(item == Library(Collection::All), |row| {
                                    row.badge(
                                        self.total.map_or_else(|| "…".into(), |n| n.to_string()),
                                    )
                                })
                                .when(item == Group(Special::Queue), |row| {
                                    row.badge(self.org.queue_count())
                                })
                                .clicked()
                        } else {
                            let buttons = cpui::Theme {
                                foreground: ui.theme().muted_foreground,
                                control_height_sm: 30.,
                                ..ui.theme()
                            };
                            ui.with_theme(buttons, |ui| {
                                icon_button(ui, icon, label, active == Some(item), false)
                            })
                        };
                        if clicked {
                            choice = Some(item);
                        }
                    }
                });
                if !expanded {
                    return Ok(());
                }
                ui.column().w_fill().px(8).py(6).children(hairline);
                let tools = cpui::Theme {
                    foreground: ui.theme().muted_foreground,
                    ..ui.theme()
                };
                ui.with_theme(tools, |ui| self.groups(ui, l))?;
                let filtered = (!query.is_empty()).then(|| {
                    self.org
                        .tags
                        .iter()
                        .enumerate()
                        .filter_map(|(i, (name, _))| matches(name).then_some(i))
                        .collect::<Vec<_>>()
                });
                let count = filtered.as_ref().map_or(self.org.tags.len(), Vec::len);
                // The agent sends a bounded page of tags. Exact-name filtering
                // also reaches tags beyond that page, without a second name field.
                if !query.is_empty()
                    && organization::valid_name(self.navigation_query.trim())
                    && !self
                        .org
                        .tags
                        .iter()
                        .any(|(tag, _)| tag == self.navigation_query.trim())
                    && ui
                        .button(t(l, "按标签名筛选", "Filter by tag name"))
                        .small()
                        .ghost()
                        .icon(IconName::Tag)
                        .clicked()
                {
                    chosen = Some(self.navigation_query.trim().to_owned());
                }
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
                        .estimated_row_height(33)
                        .show(|ui, i| {
                            let i = filtered.as_ref().map_or(i, |items| items[i]);
                            let (tag, count) = &self.org.tags[i];
                            let mut current = active;
                            ui.with_theme(style, |ui| {
                                let dot = cpui::Style::default()
                                    .w(8)
                                    .h(8)
                                    .rounded(4)
                                    .mx((ui.theme().font_size + 2. - 8.) * 0.5)
                                    .bg(tag_color(tag));
                                ui.sidebar_item(&mut current, Some(i), tag)
                                    .marker(&dot)
                                    .row_style(crate::theme::sidebar_row)
                                    .badge(count);
                            });
                            if current != active {
                                chosen = Some(tag.clone());
                            }
                            ui.row().h(3).children(|_| {});
                        });
                }
                Ok::<(), io::Error>(())
            })?;
        if chosen.is_none() && choice.is_none() {
            return Ok(());
        }
        self.navigation_query.clear();
        self.navigation_focused = false;
        if ui.window_size().0 < FULL_RAIL_MIN {
            self.set_sidebar_visible(false);
            self.set_preview_visible(false);
        }
        if let Some(tag) = chosen {
            self.collection = Collection::All;
            return self.set_group(None, Some(tag));
        }
        match choice {
            Some(Section::Collection(scope)) => self.change_collection(scope),
            Some(Section::Special(group)) if Some(group) != self.org.special => {
                self.open_special(group)
            }
            _ => Ok(()),
        }
    }
}
