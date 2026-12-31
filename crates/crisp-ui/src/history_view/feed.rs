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
    top_offset: f32,
    bottom: usize,
    split: bool,
    pub(super) restore_top: bool,
    // CPUI counts nearby presses. History can reorder under a stationary pointer.
    pub(super) first_click: Option<(EventId, usize)>,
}

#[derive(Clone, Copy)]
struct Row {
    event: EventId,
    occurrence: usize,
}

impl Row {
    fn at(hits: &[HistoryHitDto], index: usize, queue: bool) -> Option<Self> {
        let event = hits.get(index)?.event_id;
        // Only the bounded FIFO can contain the same event more than once.
        let occurrence = if queue {
            hits[..index]
                .iter()
                .filter(|hit| hit.event_id == event)
                .count()
        } else {
            0
        };
        Some(Self { event, occurrence })
    }

    fn find(self, hits: &[HistoryHitDto]) -> Option<usize> {
        hits.iter()
            .enumerate()
            .filter(|(_, hit)| hit.event_id == self.event)
            .nth(self.occurrence)
            .map(|(i, _)| i)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Selection {
    selected: Row,
    anchor: Option<(Row, f32)>,
    through: usize,
    pages: usize,
}

impl Feed {
    pub fn reset(&mut self) {
        self.thumbnails.clear();
        self.top = 0;
        self.top_offset = 0.;
        self.bottom = 0;
        self.restore_top = false;
        self.first_click = None;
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

fn metadata(hit: &HistoryHitDto, current: i64, l: Locale) -> String {
    let when = relative(hit.timestamp_ms, current, l);
    match hit.source_app.as_deref().filter(|s| !s.is_empty()) {
        Some(app) => format!("{} · {when}", app.chars().take(24).collect::<String>()),
        None => when,
    }
}

impl HistoryView {
    pub(super) fn append_hits(&mut self, hits: Vec<HistoryHitDto>) -> io::Result<()> {
        if std::mem::take(&mut self.replacing) {
            // The user may have moved to another row while the refresh was in
            // flight. Sample the live selection immediately before swapping pages.
            let queue = self.org.queue_open();
            if let Some(selected) = Row::at(&self.hits, self.selected, queue) {
                // A reader can scroll far past the keyboard selection. Remember
                // both positions, but follow new arrivals at the very top.
                let anchor = if self.feed.top == 0 && self.feed.top_offset == 0. {
                    None
                } else {
                    Row::at(&self.hits, self.feed.top, queue).map(|row| (row, self.feed.top_offset))
                };
                self.restore_selection = Some(Selection {
                    selected,
                    anchor,
                    through: (self.selected + 1).max(self.feed.bottom),
                    pages: self.feed.pages,
                });
            }
            self.feed.thumbnails.retain(&hits);
            self.feed.pages = 0;
            self.feed.first_click = None;
            self.hits.clear();
        }
        // Preserve the agent's relevance order inside each date bucket and
        // the exact cursor even if a filtered page contributes no items.
        let today = local(now()).div_euclid(DAY);
        // The queue is already in FIFO order. Keep repeated entries and
        // never regroup them by the original copy date.
        let queue = self.org.queue_open();
        let bucket_for = |hit: &HistoryHitDto| {
            if queue {
                0
            } else {
                day(hit.timestamp_ms, today)
            }
        };
        let mut groups: [Vec<HistoryHitDto>; 3] = Default::default();
        for hit in hits {
            let matches = match self.collection {
                Collection::All => true,
                Collection::Images => hit.has_image,
                Collection::Text => !hit.has_image,
                Collection::Favorites => self.filter != Filter::Semantic || hit.favorite,
            };
            if matches {
                groups[bucket_for(&hit)].push(hit);
            }
        }
        let existing = self.hits.len();
        self.feed.pages += 1;
        for (bucket, items) in groups.into_iter().enumerate() {
            if items.is_empty() {
                continue;
            }
            let at = self.hits.partition_point(|hit| bucket_for(hit) <= bucket);
            if self.restore_selection.is_none() && existing > 0 && at <= self.selected {
                self.selected += items.len();
            }
            self.hits.splice(at..at, items);
        }
        if let Some(target) = self.restore_selection {
            // Rebuild the visible range before looking up identities. Read
            // at most one extra page for a row displaced across a boundary.
            let more = self.cursor.is_some() && self.feed.pages <= target.pages;
            let mut restored = if more && self.hits.len() < target.through {
                None
            } else {
                target.selected.find(&self.hits)
            };
            if more && restored.is_none() {
                // No interim row may receive Copy while locating the selection.
                self.selected = self.hits.len();
                self.org.clear_details();
                self.preview.reset();
                return self.load_more();
            }
            if queue && restored.is_none() {
                // Earlier occurrences may have been consumed by another client.
                restored = self
                    .hits
                    .iter()
                    .rposition(|hit| hit.event_id == target.selected.event);
            }
            self.select(restored.unwrap_or(0));
            if let Some((anchor, offset)) = target.anchor
                && let Some(index) = anchor.find(&self.hits)
            {
                self.feed.top = index;
                self.feed.top_offset = offset;
                self.feed.restore_top = true;
            }
        } else if existing == 0 {
            self.select(0);
            self.reveal = true;
        }
        Ok(())
    }

    pub(super) fn change_collection(&mut self, scope: Collection) -> io::Result<()> {
        if self.collection != scope || self.org.grouped() {
            self.collection = scope;
            self.set_group(None, None)?;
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
        let mut active_row = None;
        let current = now();
        let dated = self.sidebar_visible && !self.preview_visible && !self.org.queue_open();
        let today = dated.then(|| local(current).div_euclid(DAY));
        let days = [
            t(l, "今天", "Today"),
            t(l, "昨天", "Yesterday"),
            t(l, "更早", "Earlier"),
        ];
        if dated || self.preview_visible {
            ui.request_repaint_after(Duration::from_secs(60));
        }
        let top = self.feed.top;
        let split = self.preview_visible;
        let queue = self.org.queue_open();
        let row_height = match (split, self.compact) {
            (false, false) => 34,
            (false, true) => 28,
            (true, false) => 54,
            (true, true) => 46,
        };
        let mut bottom = 0;
        let list = ui.column().fill().gap(0).children(|ui| {
            ui.list(self.hits.len())
                .fill()
                .estimated_row_height(row_height)
                .row_key(|i| {
                    if queue {
                        i as u64
                    } else {
                        self.hits[i].event_id.0
                    }
                })
                .show(|ui, i| {
                    bottom = i + 1;
                    ui.column().w_fill().gap(0).children(|ui| {
                        if let Some(bucket) = today.and_then(|today| {
                            let bucket = day(self.hits[i].timestamp_ms, today);
                            (i == 0 || day(self.hits[i - 1].timestamp_ms, today) != bucket)
                                .then_some(bucket)
                        }) {
                            ui.row()
                                .w_fill()
                                .h(if i == 0 { 28 } else { 32 })
                                .pt(if i == 0 { 2 } else { 4 })
                                .px(10)
                                .items_center()
                                .children(|ui| {
                                    let dim = crate::palette(ui).dim;
                                    ui.text(days[bucket])
                                        .text_size(11.5)
                                        .font_medium()
                                        .text_color(dim);
                                });
                        }
                        let hint = i.checked_sub(top).and_then(|offset| {
                            let slot = NUMBERED.get(offset)?;
                            binding(controls, "history", slot.id[0], Some(slot.key(false)))
                        });
                        let row = self.entry(ui, i, current, l, hint, row_height);
                        if !split && row.hovered() {
                            let mut tip = metadata(&self.hits[i], current, l);
                            if !self.hide_hints {
                                tip.push_str(t(l, "  ·  双击复制", "  ·  Double-click to copy"));
                                if let Some(key) = keys.hint("preview", Shortcut::new(Key::Space)) {
                                    tip.push_str(&format!(
                                        "  ·  {key} {}",
                                        t(l, "预览", "Preview")
                                    ));
                                }
                            }
                            ui.tooltip(&row, tip);
                        }
                        if row.clicked()
                            || row.secondary_clicked()
                            || (i == self.selected && active_row.is_none())
                        {
                            active_row = Some((i, row));
                        }
                    });
                })
        });
        self.feed.bottom = bottom;
        if std::mem::take(&mut self.feed.restore_top) || self.feed.split != split {
            // Re-anchor by record. A pixel offset refers to different rows once
            // date headings disappear and the available height changes.
            self.reveal |= self.feed.split != split;
            self.feed.split = split;
            let anchor = if self.reveal {
                top.min(self.selected)
            } else {
                top
            };
            ui.set_top_row(&list, anchor, self.feed.top_offset);
            ui.request_repaint();
        } else if std::mem::take(&mut self.reveal) {
            ui.scroll_to_row(&list, self.selected);
        }
        if let Some((i, row)) = active_row {
            let event_id = self.hits[i].event_id;
            if row.clicked() || row.secondary_clicked() {
                ui.clear_focus();
                self.select(i);
                let identity = (event_id, i);
                if row.double_clicked() && self.feed.first_click == Some(identity) {
                    // The row always represents the original, even if a transform
                    // is visible on the right. The agent owns its full contents.
                    self.act(Action::Copy { event_id })?;
                }
                self.feed.first_click = (row.clicks() == 1).then_some(identity);
                ui.request_repaint();
            }
            // Bind the menu to this occurrence. A reply that reorders the list
            // must never redirect an open menu to the replacement row.
            ui.key(("history-actions", event_id.0, i), |ui| {
                ui.context_menu(&row)
                    .children(|ui| self.item_actions(ui, l, keys, true))
            })
            .transpose()?;
        }
        let (first, offset) = ui.top_row(&list);
        self.feed.top_offset = offset;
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
        hint: Option<Chord>,
        row_height: u32,
    ) -> cpui::Response {
        let hit = &self.hits[i];
        let selected = i == self.selected;
        let p = crate::palette(ui);
        let theme = ui.theme();
        let split = self.preview_visible;
        let title: String = entry_title(hit, l).chars().take(120).collect();
        let marks = |ui: &mut Ui<'_>| {
            if hit.favorite {
                ui.icon(IconName::Star).size(12).text_color(theme.warning);
            }
            if hit.pinned {
                ui.icon(IconName::Pin).size(12).text_color(p.accent);
            }
        };
        let (_, area) = ui
            .row()
            .w_fill()
            .h(row_height - 2)
            .pl(if split { 9 } else { 11 })
            .pr(18)
            .gap(9)
            .rounded(if split { 8 } else { 6 })
            .items_center()
            .when(selected, |s| s.bg(p.selected))
            .when(!selected, |s| s.hover(|s| s.bg(p.hover)))
            .children_with_response(|ui| {
                let (w, h) = if split {
                    (24, 22)
                } else if self.compact {
                    (18, 18)
                } else {
                    (20, 20)
                };
                if hit.has_image || parse_color_swatch(&hit.preview_text).is_some() {
                    self.feed.thumbnails.visual(
                        ui,
                        hit,
                        self.preview.image.as_ref().filter(|_| selected),
                        w,
                        h,
                    );
                }
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.text(&title)
                        .w_fill()
                        .truncate()
                        .text_size(13.)
                        .when(selected, |label| label.font_medium());
                    if split {
                        ui.row().w_fill().gap(5).items_center().children(|ui| {
                            ui.text(metadata(hit, current, l))
                                .truncate()
                                .text_size(11.5)
                                .text_color(if selected {
                                    theme.muted_foreground
                                } else {
                                    p.dim
                                });
                            marks(ui);
                        });
                    }
                });
                if !split {
                    marks(ui);
                }
                if !self.hide_hints
                    && let Some(key) = hint
                {
                    let hint = key.to_string();
                    ui.row()
                        .max_w(if split { 52 } else { 118 })
                        .justify_end()
                        .children(|ui| {
                            ui.text(&hint)
                                .text_size(11.5)
                                .text_color(if selected { p.accent } else { p.dim })
                                .truncate()
                                .tooltip(&hint);
                        });
                }
            });
        ui.row().h(2).children(|_| {});
        area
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
    assert!(!app.0.sidebar_visible);
    ctx.input.push_shortcut(Shortcut::command('1'));
    ctx.frame(&mut target, &mut app);
    assert!(app.0.sidebar_visible);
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
