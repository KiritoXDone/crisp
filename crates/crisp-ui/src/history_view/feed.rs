//! A day label belongs to its first item. List indices, keyboard selection,
//! numbered paste and the inspector therefore all address the same hit.
use super::*;
use crate::thumbnail::Thumbnails;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub(super) struct Feed {
    pub thumbnails: Thumbnails,
    top: usize,
}

impl Feed {
    pub fn reset(&mut self) {
        self.thumbnails.clear();
        self.top = 0;
    }
}

const DAY: i64 = 86_400_000;

fn now() -> i64 {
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

fn relative(ms: i64, current: i64, l: Locale) -> String {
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
    pub(super) fn append_hits(&mut self, hits: Vec<HistoryHitDto>) {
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
        for (bucket, items) in groups.into_iter().enumerate() {
            if items.is_empty() {
                continue;
            }
            let at = self
                .hits
                .partition_point(|hit| day(hit.timestamp_ms, today) <= bucket);
            if self.selected < self.hits.len() && existing > 0 && at <= self.selected {
                self.selected += items.len();
            }
            self.hits.splice(at..at, items);
        }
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
        let mut next = None;
        ui.row()
            .w_fill()
            .h(40)
            .px(7)
            .items_center()
            .gap(1)
            .children(|ui| {
                for (scope, label) in [
                    (Collection::All, t(l, "全部", "All")),
                    (Collection::Images, t(l, "图片", "Images")),
                    (Collection::Text, t(l, "文本", "Text")),
                    (Collection::Favorites, t(l, "收藏", "Favorites")),
                ] {
                    let on = self.collection == scope;
                    let (button, area) = ui
                        .row()
                        .items_center()
                        .gap(0)
                        .rounded(6)
                        .when(on, |s| s.bg(theme.selection).px(5).gap(2))
                        .hover(|s| s.bg(theme.selection))
                        .children_with_response(|ui| {
                            let button = ui
                                .button(label)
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
                    if (button || area.clicked()) && (!on || self.org.snippets_open()) {
                        next = Some(scope);
                    }
                }
                ui.column().w_fill().children(|_| {});
                self.groups(ui, l)
            })?;
        if let Some(scope) = next {
            self.collection = scope;
            if self.org.snippets_open() {
                self.org.special = None;
            }
            self.selected = 0;
            self.refresh()?;
        }
        Ok(())
    }

    pub(super) fn results(&mut self, ui: &mut Ui<'_>, l: Locale) -> io::Result<()> {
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
                                {
                                    fallback = Some(Filter::Substring);
                                }
                                if !self.org.grouped()
                                    && ui
                                        .button(t(l, "尝试语义搜索", "Try semantic"))
                                        .small()
                                        .ghost()
                                        .clicked()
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
        let list = ui.column().fill().p(6).children(|ui| {
            ui.list(self.hits.len())
                .fill()
                .estimated_row_height(54)
                .scrollbar_gutter()
                .row_key(|i| self.hits[i].event_id.0)
                .show(|ui, i| {
                    let hit = &self.hits[i];
                    let bucket = day(hit.timestamp_ms, today);
                    let header = i == 0 || day(self.hits[i - 1].timestamp_ms, today) != bucket;
                    ui.column().w_fill().pb(3).gap(0).children(|ui| {
                        if header {
                            ui.row().w_fill().h(22).px(6).items_center().children(|ui| {
                                ui.text(days[bucket]).text_size(11).muted().font_medium();
                            });
                        }
                        if self.entry(ui, i, current, l) {
                            select = Some(i);
                        }
                    });
                })
        });
        if std::mem::take(&mut self.reveal) {
            ui.scroll_to_row(&list, self.selected);
        }
        if let Some(i) = select {
            self.select(i);
        }
        let first = ui.top_row(&list).0;
        if first != top {
            self.feed.top = first;
            ui.request_repaint();
        }
        if ui.input().preedit.is_empty() {
            for (offset, digit) in ('1'..='9').enumerate() {
                let key = Shortcut::command(digit);
                let plain_text = ui.shortcut_pressed(key.shift());
                if (plain_text || ui.shortcut_pressed(key))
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

    fn entry(&mut self, ui: &mut Ui<'_>, i: usize, current: i64, l: Locale) -> bool {
        let hit = &self.hits[i];
        let selected = i == self.selected;
        let p = crate::palette(ui);
        let theme = ui.theme();
        let app = source(hit, l);
        let fallback = if hit.has_image {
            t(l, "图像", "Image")
        } else {
            t(l, "剪贴板项目", "Clipboard item")
        };
        let title = hit
            .preview_text
            .lines()
            .find(|v| !v.trim().is_empty())
            .unwrap_or(fallback);
        let (_, area) = ui
            .row()
            .w_fill()
            .h(51)
            .px(8)
            .gap(9)
            .items_center()
            .rounded(8)
            .when(selected, |s| {
                s.bg(p.elev_bg).border(1, p.accent.alpha(0.42))
            })
            .hover(|s| s.bg(if selected { p.elev_bg } else { theme.muted }))
            .children_with_response(|ui| {
                self.feed.thumbnails.visual(
                    ui,
                    hit,
                    self.preview.image.as_ref().filter(|_| selected),
                    46,
                    34,
                );
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.text(title.chars().take(120).collect::<String>())
                        .w_fill()
                        .truncate()
                        .text_size(12)
                        .font_medium();
                    ui.row().w_fill().gap(5).items_center().children(|ui| {
                        source_dot(ui, app);
                        ui.text(format_args!(
                            "{} · {}",
                            app,
                            relative(hit.timestamp_ms, current, l)
                        ))
                        .text_size(10.5)
                        .muted()
                        .truncate();
                        if hit.favorite {
                            ui.icon(IconName::Star).size(11).text_color(p.accent);
                        }
                        if hit.pinned {
                            ui.icon(IconName::Pin).size(11).text_color(p.accent);
                        }
                    });
                });
                if let Some(n) = i.checked_sub(self.feed.top).filter(|&n| n < 9) {
                    let prefix = if cfg!(target_os = "macos") {
                        "⌘"
                    } else {
                        "^"
                    };
                    ui.row()
                        .rounded(4)
                        .px(5)
                        .py(2)
                        .bg(theme.muted)
                        .bordered()
                        .when(selected, |s| {
                            s.bg(theme.selection).border(1, p.accent.alpha(0.4))
                        })
                        .children(|ui| {
                            ui.text(format_args!("{prefix}{}", n + 1))
                                .mono()
                                .text_size(10)
                                .text_color(if selected {
                                    p.accent
                                } else {
                                    theme.muted_foreground
                                });
                        });
                }
            });
        area.clicked()
    }
}
