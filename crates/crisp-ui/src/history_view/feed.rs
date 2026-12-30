//! A day label belongs to its first item. List indices, keyboard selection,
//! numbered copy and the inspector therefore all address the same hit.
use super::*;
use crate::commands::{Chord, Keys, NUMBERED, binding};
use crate::thumbnail::Thumbnails;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub(super) struct Feed {
    pub thumbnails: Thumbnails,
    pub pages: usize,
    top: usize,
    split: bool,
}

impl Feed {
    pub fn reset(&mut self) {
        self.thumbnails.clear();
        self.top = 0;
        self.pages = 0;
    }
}

const DAY: i64 = 86_400_000;

pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

// Read the OS zone's transition table once. There is no local-time API in
// std. Keep UTC for hosts without a readable TZif file, as in the timeline.
#[cfg(unix)]
fn offset(ms: i64) -> Option<i64> {
    static ZONE: std::sync::LazyLock<Option<Vec<u8>>> = std::sync::LazyLock::new(|| {
        use std::io::Read;
        let mut data = Vec::new();
        std::fs::File::open("/etc/localtime")
            .ok()?
            .take(128 << 10)
            .read_to_end(&mut data)
            .ok()?;
        data.starts_with(b"TZif").then_some(data)
    });
    let data = ZONE.as_deref()?;
    let word = |at: usize| Some(i32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?));
    let count = usize::try_from(word(32)?).ok()?;
    let times = data.get(44..44 + count * 4)?.as_chunks::<4>().0;
    let pos = times.partition_point(|b| i64::from(i32::from_be_bytes(*b)) <= ms.div_euclid(1000));
    let kind = if pos == 0 {
        0
    } else {
        usize::from(*data.get(44 + count * 4 + pos - 1)?)
    };
    Some(i64::from(word(44 + count * 5 + kind * 6)?) * 1000)
}

#[cfg(not(unix))]
fn offset(_: i64) -> Option<i64> {
    None
}

fn local(ms: i64) -> i64 {
    ms.saturating_add(offset(ms).unwrap_or(0))
}

fn day(ms: i64, today: i64) -> usize {
    (today - local(ms).div_euclid(DAY)).clamp(0, 2) as usize
}

pub(super) fn relative(ms: i64, current: i64, l: Locale) -> String {
    let minutes = current.saturating_sub(ms) / 60_000;
    let time = local(ms);
    let days = local(current).div_euclid(DAY) - time.div_euclid(DAY);
    let minute = time.rem_euclid(DAY) / 60_000;
    match days {
        ..=0 if minutes < 1 => t(l, "刚刚", "Just now").into(),
        ..=0 if minutes < 60 => format!("{minutes} {}", t(l, "分钟前", "min ago")),
        ..=0 => format!("{} {}", minutes / 60, t(l, "小时前", "h ago")),
        1 => format!(
            "{} {:02}:{:02}{}",
            t(l, "昨天", "Yesterday"),
            minute / 60,
            minute % 60,
            if offset(ms).is_some() { "" } else { " UTC" }
        ),
        _ => format!("{days} {}", t(l, "天前", "days ago")),
    }
}

impl HistoryView {
    pub(super) fn append_hits(&mut self, hits: Vec<HistoryHitDto>) -> io::Result<()> {
        // Preserve the agent's relevance order inside each date bucket and
        // the exact cursor even if a filtered page contributes no items.
        let today = local(now()).div_euclid(DAY);
        let mut groups: [Vec<HistoryHitDto>; 3] = Default::default();
        for hit in hits {
            let matches = match self.collection {
                Collection::All => true,
                Collection::Images => hit.has_image,
                Collection::Text => !hit.has_image,
                Collection::Favorites => self.filter != Filter::Semantic || hit.favorite,
            };
            if matches && (!self.org.queue_open() || self.org.queue.contains(&hit.event_id)) {
                groups[day(hit.timestamp_ms, today)].push(hit);
            }
        }
        let existing = self.hits.len();
        self.feed.pages += 1;
        let mut restored = None;
        for (bucket, items) in groups.into_iter().enumerate() {
            if items.is_empty() {
                continue;
            }
            let at = self
                .hits
                .partition_point(|hit| day(hit.timestamp_ms, today) <= bucket);
            if let Some((id, _)) = self.restore_selection {
                if let Some(offset) = items.iter().position(|hit| hit.event_id == id) {
                    restored = Some(at + offset);
                }
            } else if self.selected < self.hits.len() && existing > 0 && at <= self.selected {
                self.selected += items.len();
            }
            self.hits.splice(at..at, items);
        }
        if let Some((_, depth)) = self.restore_selection
            && restored.is_none()
            && self.cursor.is_some()
            && self.feed.pages <= depth
        {
            // Revisit at most the previously loaded pages plus one for an item
            // displaced across the boundary. No interim row may receive Copy.
            self.selected = self.hits.len();
            return self.load_more();
        }
        if existing == 0 || self.restore_selection.is_some() {
            self.select(restored.unwrap_or(0));
            self.reveal = true;
        }
        Ok(())
    }

    pub(super) fn collections(
        l: Locale,
    ) -> [(Collection, &'static str, IconName, &'static str); 4] {
        [
            (Collection::All, t(l, "全部", "All"), IconName::List, "all"),
            (
                Collection::Images,
                t(l, "图片", "Images"),
                IconName::Image,
                "images",
            ),
            (
                Collection::Text,
                t(l, "文本", "Text"),
                IconName::Type,
                "text",
            ),
            (
                Collection::Favorites,
                t(l, "收藏", "Favorites"),
                IconName::Star,
                "favorites",
            ),
        ]
    }

    pub(super) fn change_collection(&mut self, scope: Collection) -> io::Result<()> {
        if self.collection != scope || self.org.grouped() {
            self.collection = scope;
            self.set_group(None, None)?;
        }
        Ok(())
    }

    pub(super) fn scopes(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
        let count = if self.org.snippets_open() {
            self.org.snippets.len().to_string()
        } else if self.collection == Collection::All && self.query.is_empty() && !self.org.grouped()
        {
            self.total.map_or_else(|| "…".into(), |n| n.to_string())
        } else {
            format!(
                "{}{}",
                self.hits.len(),
                if self.cursor.is_some() { "+" } else { "" }
            )
        };
        let theme = ui.theme();
        let p = crate::palette(ui);
        let mut next = None;
        ui.row()
            .w_fill()
            .h(40)
            .px(7)
            .items_center()
            .gap(1)
            .children(|ui| {
                for (scope, label, icon, _) in Self::collections(l) {
                    let on = self.collection == scope;
                    let (button, area) = ui
                        .row()
                        .items_center()
                        .gap(0)
                        .rounded(6)
                        .when(on, |s| s.bg(p.selected_inactive).px(5).gap(2))
                        .children_with_response(|ui| {
                            let button = ui
                                .button(label)
                                .icon(icon)
                                .icon_only()
                                .tooltip(label)
                                .small()
                                .ghost()
                                .when(on, |b| b.link())
                                .clicked();
                            if on {
                                ui.text(&count)
                                    .text_size(10)
                                    .mono()
                                    .text_color(theme.accent);
                            }
                            button
                        });
                    if (button || area.clicked()) && (!on || self.org.grouped()) {
                        next = Some(scope);
                    }
                }
                ui.column().w_fill().children(|_| {});
                self.groups(ui, l)
            })?;
        if let Some(scope) = next {
            self.change_collection(scope)?;
        }
        Ok(())
    }

    pub(super) fn results(
        &mut self,
        ui: &mut Ui<'_>,
        l: Locale,
        keys: Keys<'_>,
        controls: &crisp_ipc::UiControlsDto,
    ) -> io::Result<()> {
        if self.hits.is_empty() {
            if self.cursor.is_some() {
                return self.load_more();
            }
            if self.search.is_none() {
                let mut fallback = None;
                ui.column()
                    .fill()
                    .items_center()
                    .justify_center()
                    .gap(6)
                    .children(|ui| {
                        ui.text(t(l, "没有匹配项", "No matches")).muted().text_sm();
                        if self.filter == Filter::All && !self.query.trim().is_empty() {
                            ui.row().gap(6).children(|ui| {
                                if ui
                                    .button(t(l, "尝试子串搜索", "Try substring"))
                                    .small()
                                    .ghost()
                                    .clicked()
                                    || keys.on("substring")
                                {
                                    fallback = Some(Filter::Substring);
                                }
                                if !self.org.grouped()
                                    && (ui
                                        .button(t(l, "尝试语义搜索", "Try semantic"))
                                        .small()
                                        .ghost()
                                        .clicked()
                                        || keys.on("semantic"))
                                {
                                    fallback = Some(Filter::Semantic);
                                }
                            });
                        }
                    });
                if let Some(mode) = fallback {
                    self.start_search(self.query.clone(), mode)?;
                }
            }
            return Ok(());
        }
        let mut select = None;
        let current = now();
        let today = local(current).div_euclid(DAY);
        let days = [
            t(l, "今天", "Today"),
            t(l, "昨天", "Yesterday"),
            t(l, "更早", "Earlier"),
        ];
        ui.request_repaint_after(Duration::from_secs(60));
        let top = self.feed.top;
        let split = self.preview_visible;
        let row_height = match (split, self.compact) {
            (false, false) => 46,
            (false, true) => 40,
            (true, false) => 54,
            (true, true) => 46,
        };
        let list = ui.column().fill().gap(0).children(|ui| {
            ui.list(self.hits.len())
                .fill()
                .estimated_row_height(row_height)
                .row_key(|i| self.hits[i].event_id.0)
                .show(|ui, i| {
                    let hit = &self.hits[i];
                    let bucket = day(hit.timestamp_ms, today);
                    let header = i == 0 || day(self.hits[i - 1].timestamp_ms, today) != bucket;
                    let last = self
                        .hits
                        .get(i + 1)
                        .is_none_or(|next| day(next.timestamp_ms, today) != bucket);
                    ui.column().w_fill().gap(0).children(|ui| {
                        if !split && header {
                            ui.row()
                                .w_fill()
                                .h(if i == 0 { 40 } else { 48 })
                                .pt(if i == 0 { 0 } else { 8 })
                                .px(14)
                                .items_center()
                                .children(|ui| {
                                    let dim = crate::palette(ui).dim;
                                    ui.text(days[bucket]).text_size(12).text_color(dim);
                                });
                        }
                        let hint = i.checked_sub(top).and_then(|offset| {
                            let slot = NUMBERED.get(offset)?;
                            binding(controls, "history", slot.id[0], Some(slot.key(false)))
                        });
                        if self.entry(ui, i, current, l, (header, last, hint), row_height) {
                            select = Some(i);
                        }
                    });
                })
        });
        if self.feed.split != split {
            // Re-anchor by record. A pixel offset refers to different rows once
            // date headings disappear and the available height changes.
            self.feed.split = split;
            ui.set_top_row(&list, top.min(self.selected), 0);
            self.reveal = true;
            ui.request_repaint();
        } else if std::mem::take(&mut self.reveal) {
            ui.scroll_to_row(&list, self.selected);
        }
        if let Some(i) = select {
            ui.clear_focus();
            self.select(i);
            if !self.preview_visible {
                self.set_preview_visible(true);
                ui.request_repaint();
            }
        }
        let first = ui.top_row(&list).0;
        if first != top {
            self.feed.top = first;
            ui.request_repaint();
        }
        if self.pending_delete.is_none()
            && !self.navigation_focused
            && ui.input().preedit.is_empty()
            && ui.window_focused()
        {
            for (offset, slot) in NUMBERED.iter().enumerate() {
                let plain_text = keys.hit(slot.id[1], ui.shortcut_pressed(slot.key(true)));
                if (plain_text || keys.hit(slot.id[0], ui.shortcut_pressed(slot.key(false))))
                    && let Some(hit) = self.hits.get(top + offset)
                {
                    self.act(Action::Paste {
                        event_id: hit.event_id,
                        plain_text,
                    })?;
                    break;
                }
            }
        }
        if ui
            .scroll_metrics(&list)
            .is_some_and(|m| m.max_offset() - m.offset <= 108.)
        {
            self.load_more()?;
        }
        Ok(())
    }

    fn entry(
        &mut self,
        ui: &mut Ui<'_>,
        i: usize,
        current: i64,
        l: Locale,
        (first, last, hint): (bool, bool, Option<Chord>),
        row_height: u32,
    ) -> bool {
        let hit = &self.hits[i];
        let selected = i == self.selected;
        let p = crate::palette(ui);
        let theme = ui.theme();
        let split = self.preview_visible;
        let app = source(hit, l);
        let title = entry_title(hit, l);
        let meta = format!(
            "{} · {}",
            app.chars().take(18).collect::<String>(),
            relative(hit.timestamp_ms, current, l)
        );
        let marks = |ui: &mut Ui<'_>| {
            if hit.favorite {
                ui.icon(IconName::Star)
                    .size(11)
                    .text_color(cpui::Color::hex(0xb37b18));
            }
            if hit.pinned {
                ui.icon(IconName::Pin).size(11).text_color(p.accent);
            }
        };
        let title = title.chars().take(120).collect::<String>();
        let base = if split { p.card_bg } else { p.rail_bg };
        let (_, area) = ui
            .column()
            .w_fill()
            .gap(0)
            .when(!split && first, |s| s.rounded_t(10))
            .when(!split && last, |s| s.rounded_b(10))
            .when(split, |s| s.rounded(6))
            .bg(if selected { p.selected_inactive } else { base })
            .when(!selected, |r| r.hover(|s| s.bg(p.hover_on(base))))
            .children_with_response(|ui| {
                ui.row()
                    .w_fill()
                    .h(row_height - u32::from(!split && !last))
                    .px(if split { 12 } else { 14 })
                    .gap(if split { 6 } else { 10 })
                    .items_center()
                    .children(|ui| {
                        if !split {
                            if hit.has_image || parse_color_swatch(&hit.preview_text).is_some() {
                                self.feed.thumbnails.visual(
                                    ui,
                                    hit,
                                    self.preview.image.as_ref().filter(|_| selected),
                                    32,
                                    26,
                                );
                            } else {
                                ui.row()
                                    .w(32)
                                    .items_center()
                                    .justify_center()
                                    .children(|ui| {
                                        if title.trim_start().starts_with(['{', '[']) {
                                            ui.text("{ }").mono().text_size(11).muted();
                                        } else {
                                            ui.icon(IconName::Type)
                                                .size(15)
                                                .text_color(theme.muted_foreground);
                                        }
                                    });
                            }
                            ui.text(&title).w_fill().truncate().text_size(13);
                            ui.text(&meta).truncate().text_size(11.5).text_color(p.dim);
                            marks(ui);
                        } else {
                            ui.column().w_fill().gap(4).children(|ui| {
                                ui.text(&title).w_fill().truncate().text_size(13);
                                ui.row().w_fill().gap(4).items_center().children(|ui| {
                                    ui.text(&meta).truncate().text_size(12).muted();
                                    marks(ui);
                                });
                            });
                        }
                        if !self.hide_hints
                            && let Some(key) = hint
                        {
                            ui.row()
                                .rounded(6)
                                .px(7)
                                .py(2)
                                .bg(if selected { p.card_bg } else { theme.muted })
                                .children(|ui| {
                                    ui.text(key.to_string())
                                        .text_size(11.5)
                                        .text_color(theme.muted_foreground);
                                });
                        }
                    });
                if !split && !last {
                    ui.row().w_fill().px(14).children(hairline);
                }
            });
        area.clicked()
    }
}

#[cfg(all(test, unix))]
#[test]
fn legacy_digit_override_executes_only_the_custom_command() -> io::Result<()> {
    use cpui::{App, Context, Offscreen, Theme};
    use crisp_ipc::{HistoryOriginDto, UiControlsDto};
    struct TestWindow(HistoryView, UiControlsDto);
    impl App for TestWindow {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            self.0.workbench(ui, 0, &self.1).unwrap();
        }
    }
    let (agent, client) = Channel::pair()?;
    agent.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut view = HistoryView::new(&client, SessionId(1))?;
    assert_eq!(
        Frame::read(&agent)?.message,
        Message::ClipboardStatusRequest
    );
    let search = Frame::read(&agent)?;
    view.handle(search.reply(Message::HistorySearchResults(
        crisp_ipc::HistorySearchResultsDto {
            hits: vec![HistoryHitDto {
                event_id: EventId(7),
                origin: HistoryOriginDto::Clipboard,
                timestamp_ms: 0,
                preview_text: "one".into(),
                format_names: vec![],
                favorite: false,
                pinned: false,
                use_count: 0,
                has_image: false,
                thumbnail_path: None,
                source_app: None,
                ocr_highlights: vec![],
            }],
            next_cursor: None,
            paused: false,
            total_events: 1,
        },
    )))?;
    let mut app = TestWindow(
        view,
        UiControlsDto {
            shortcuts: vec![("history.sidebar".into(), Some("mod-1".into()))],
            ..Default::default()
        },
    );
    let mut ctx = Context::new(Theme::light());
    let mut target = Offscreen::new(920., 600., 1.).unwrap();
    ctx.frame(&mut target, &mut app);
    ctx.input.push_shortcut(Shortcut::command('1'));
    ctx.frame(&mut target, &mut app);
    assert!(!app.0.sidebar_visible);
    assert!(app.0.action.is_none());
    // Unbind the original slot and remap its plain-text partner to a function key.
    app.1.shortcuts = vec![
        ("history.copy-1".into(), None),
        ("history.plain-1".into(), Some("f8".into())),
    ];
    for key in [Shortcut::command('1'), Shortcut::command('1').shift()] {
        ctx.input.push_shortcut(key);
        ctx.frame(&mut target, &mut app);
        assert!(app.0.action.is_none());
    }
    ctx.input.push_shortcut(Shortcut::new(Key::F8));
    ctx.frame(&mut target, &mut app);
    assert_eq!(
        Frame::read(&agent)?.message,
        Message::HistoryAction(Action::Paste {
            event_id: EventId(7),
            plain_text: true,
        })
    );
    Ok(())
}
