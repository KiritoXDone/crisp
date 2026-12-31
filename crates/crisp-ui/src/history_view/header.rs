//! Clipboard navigation and input. The header never changes height when
//! inspecting a record and never repeats the sidebar's navigation buttons.
use super::*;

impl HistoryView {
    pub(super) fn toolbar(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        keys: crate::commands::Keys<'_>,
        panel: Option<f32>,
    ) -> io::Result<()> {
        let snippets = self.org.snippets_open();
        let mut query = if snippets {
            self.org.snippet_query.clone()
        } else {
            self.query.clone()
        };
        let bar = ui.title_bar_insets();
        let captions = crate::theme::captions(ui);
        let narrow = ui.window_size().0 < FULL_RAIL_MIN;
        let show_status = self.service != crate::ClipboardService::Unknown
            && (self.service != crate::ClipboardService::Ready || self.paused);
        use crate::theme::workspace::{GAP, MARGIN, TOP};
        let p = crate::palette(ui);
        let leading = captions.left.width();
        let trailing = captions.right.width();
        let left = if leading > 0. {
            12.
        } else {
            (bar.left + 10.).max(14.)
        };
        let toggle_x = if leading > 0. {
            left + leading + 10.
        } else {
            left
        };
        let start = panel.map_or(toggle_x + 28. + 8., |width| MARGIN + width + GAP + 8.);
        let right = bar.right.max(12.);
        let end = ui.window_size().0 - right - if trailing > 0. { trailing + 8. } else { 0. };
        let search = ui
            .row()
            .w_fill()
            .h(TOP + MARGIN)
            .pt(MARGIN)
            .items_center()
            .pl(left)
            .pr(right)
            .drag_window()
            .gap(0)
            .children(|ui| {
                if leading > 0. {
                    captions.left.show(ui, l);
                    ui.row().w(10).children(|_| {});
                }
                let toggle = if self.sidebar_visible {
                    t(l, "收起侧栏", "Collapse sidebar")
                } else {
                    t(l, "展开侧栏", "Expand sidebar")
                };
                let button = cpui::Theme {
                    control_height_sm: 28.,
                    foreground: ui.theme().muted_foreground,
                    ..ui.theme()
                };
                if ui.with_theme(button, |ui| {
                    let icon = if self.sidebar_visible {
                        IconName::Sidebar
                    } else {
                        IconName::SidebarCollapsed
                    };
                    icon_button(ui, icon, toggle, false, false)
                }) {
                    self.toggle_sidebar(ui);
                }
                ui.row()
                    .w((start - toggle_x - 28.).max(0.))
                    .children(|_| {});
                if !narrow && self.org.grouped() {
                    self.active_group(ui, l)?;
                    ui.row().w(8).children(|_| {});
                }
                if !narrow && show_status {
                    ui.text(self.service.label(l, self.paused))
                        .muted()
                        .text_sm()
                        .truncate();
                    ui.row().w(8).children(|_| {});
                }
                let hint = if snippets {
                    t(l, "搜索快捷片段…", "Search snippets…")
                } else {
                    t(
                        l,
                        "搜索剪贴板、OCR 文字或代码…",
                        "Search clipboard, OCR text, or code…",
                    )
                };
                let colors = crate::theme::search_style(ui, p.card_bg);
                let scale = ui.scale_factor();
                let ring = scale.round().max(1.) / scale;
                let filter = if !narrow && self.org.grouped() {
                    125.
                } else {
                    0.
                };
                let status = if !narrow && show_status { 146. } else { 0. };
                let width = (end - start - filter - status).clamp(80., 420.);
                // Keep focus stable when the header changes after selecting a record.
                let search = ui.key("history-query", |ui| {
                    ui.with_theme(colors, |ui| {
                        let (search, field) = ui
                            .row()
                            .w(width)
                            .h(28)
                            .items_center()
                            .gap(6)
                            .px(9)
                            .bg(colors.surface)
                            .rounded(6)
                            .focus_within(|s| s.bg(p.card_bg).ring(ring, colors.accent))
                            .children_with_response(|ui| {
                                let search = ui
                                    .text_input(&mut query)
                                    .w_fill()
                                    .unframed()
                                    .autofocus()
                                    .clearable()
                                    .icon(crate::theme::glyph(IconName::Search))
                                    .placeholder(if snippets {
                                        hint
                                    } else if width < 170. {
                                        t(l, "搜索", "Search")
                                    } else {
                                        t(l, "搜索剪贴板", "Search clipboard")
                                    })
                                    .aria_label(hint)
                                    .response();
                                if self.pending_delete.is_none()
                                    && ui.input().preedit.is_empty()
                                    && keys
                                        .hit("search", ui.shortcut_pressed(Shortcut::command('f')))
                                {
                                    ui.focus(&search);
                                }
                                search
                            });
                        if field.clicked() && !search.focused() {
                            ui.focus(&search);
                        }
                        search
                    })
                });
                ui.spacer();
                captions.right.show(ui, l);
                Ok::<_, io::Error>(search)
            })?;
        if narrow && (show_status || self.org.grouped()) {
            ui.row()
                .w_fill()
                .pl(panel.map_or(MARGIN + ICON_RAIL + 8., |_| start))
                .pr(12)
                .pb(6)
                .gap(10)
                .items_center()
                .children(|ui| -> io::Result<()> {
                    if self.org.grouped() {
                        self.active_group(ui, l)?;
                    }
                    if show_status {
                        ui.text(self.service.label(l, self.paused))
                            .muted()
                            .text_sm()
                            .truncate();
                    }
                    Ok(())
                })?;
        }
        let shortened = query.len() > MAX_QUERY_BYTES;
        while query.len() > MAX_QUERY_BYTES {
            query.pop();
        }
        if narrow
            && ((snippets && query != self.org.snippet_query) || (!snippets && query != self.query))
        {
            self.set_preview_visible(false);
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
        if self.pending_delete.is_some() {
            return Ok(());
        }
        if !ui.input().preedit.is_empty() || snippets || self.navigation_focused {
            return Ok(());
        }
        match keys.command {
            Some("enqueue") if !self.org.queue_open() => {
                if let Some(hit) = self.selected() {
                    self.organize(Request::QueueEnqueue(hit.event_id))?;
                }
            }
            Some("next") => self.organize(Request::QueuePopNext)?,
            Some("clear-queue") => self.organize(Request::QueueClear)?,
            _ => {}
        }
        if let Some(hit) = self.selected() {
            let event_id = hit.event_id;
            match keys.command {
                Some("copy") => self.copy_selected(event_id, false)?,
                Some("root") => self.organize(Request::MoveToFolder {
                    event_id,
                    folder_id: None,
                })?,
                Some("snippet-remove") => self.organize(Request::RemoveSnippet(event_id))?,
                Some("path") if hit.has_image => self.act(Action::CopyPath { event_id })?,
                Some("stage")
                    if hit.has_image || parse_color_swatch(&hit.preview_text).is_none() =>
                {
                    self.open_view = Some((Self::next_id(), crate::shelf::Shelf::add(event_id)));
                }
                _ => {}
            }
        }
        let focused = search.focused();
        for key in &ui.input().keys {
            if keys.command.is_some() || (!focused && !ui.key_pressed(*key)) {
                continue;
            }
            match key {
                Key::Down => self.move_selection(1),
                Key::Up => self.move_selection(-1),
                _ => {}
            }
        }
        let enter = search.submitted() || ui.key_pressed(Key::Enter);
        let shift = ui.input().shift
            || ui
                .input()
                .shortcuts
                .contains(&Shortcut::new(Key::Enter).shift());
        if keys.hit("paste", enter && !shift) {
            self.activate(ui, false, l)?;
        } else if keys.hit("secondary", enter && shift) {
            self.activate(ui, true, l)?;
        } else if let Some(event_id) = self.selected().map(|hit| hit.event_id) {
            if keys.hit("pin", ui.shortcut_pressed(Shortcut::command('p'))) {
                self.act(Action::TogglePin { event_id })?;
            } else if keys.hit("favorite", ui.shortcut_pressed(Shortcut::command('d'))) {
                self.act(Action::ToggleFavorite { event_id })?;
            } else if keys.hit(
                "delete",
                !focused && (ui.key_pressed(Key::Backspace) || ui.key_pressed(Key::Delete)),
            ) {
                self.act(Action::Delete { event_id })?;
            }
        }
        Ok(())
    }
}
