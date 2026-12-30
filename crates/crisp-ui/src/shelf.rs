//! The agent owns membership. The shelf window owns selection and display order.
use crate::{i18n::t, icon_button, locale, theme};
use cpui::{IconName, Key, Options, Rect, Ui};
use crisp_core::EventId;
use crisp_ipc::{HistoryActionDto as Action, HistoryHitDto, Message};
use crisp_platform::{DisplayInfo, DragOutRequest};

const CARD_WIDTH: f32 = 184.;
const GAP: f32 = 6.;

pub fn display_rect(display: &DisplayInfo) -> Rect {
    let s = display.scale.numerator.get() as f32 / display.scale.denominator.get() as f32;
    let r = display.bounds;
    Rect::new(
        r.origin.x as f32 / s,
        r.origin.y as f32 / s,
        r.size.width as f32 / s,
        r.size.height as f32 / s,
    )
}

#[derive(Default)]
pub struct Shelf {
    items: Vec<HistoryHitDto>,
    selected: Vec<EventId>,
    thumbnails: crate::thumbnail::Thumbnails,
    scroll_x: f32,
    confirming_clear: bool,
    pub notice: String,
}

impl Shelf {
    /// Logical points, including on monitors left of or above the primary.
    pub fn placement(screen: Rect, notch_inset: f32) -> Rect {
        let width = screen.w.min(780.);
        let height = screen.h.min(112.);
        let y = (notch_inset.max(0.) + 6.).min(screen.h - height);
        Rect::new(
            screen.x + (screen.w - width) * 0.5,
            screen.y + y,
            width,
            height,
        )
    }

    pub fn options(screen: Rect, notch_inset: f32) -> Options {
        let r = Self::placement(screen, notch_inset);
        Options::new("Staging shelf")
            .size(r.w, r.h)
            .position(r.x, r.y)
            .nonactivating()
            .always_on_top(true)
            .decorations(false)
            .transparent(true)
            .resizable(false)
    }

    pub fn items(&self) -> &[HistoryHitDto] {
        &self.items
    }
    pub fn set_state(&mut self, mut items: Vec<HistoryHitDto>) {
        self.thumbnails.retain(&items);
        self.selected
            .retain(|id| items.iter().any(|h| h.event_id == *id));
        // Keep reordered cards in place while accepting new metadata. Append
        // newly staged items in the order confirmed by the agent.
        items.sort_by_cached_key(|item| {
            self.items
                .iter()
                .position(|h| h.event_id == item.event_id)
                .unwrap_or(usize::MAX)
        });
        // Never let a pending Clear silently include newly staged items.
        if !items
            .iter()
            .map(|h| h.event_id)
            .eq(self.items.iter().map(|h| h.event_id))
        {
            self.confirming_clear = false;
        }
        self.items = items;
        self.notice.clear();
    }

    pub fn add(id: EventId) -> Message {
        Message::ShelfAdd(id)
    }
    pub fn remove(id: EventId) -> Message {
        Message::ShelfRemove(id)
    }
    pub fn clear() -> Message {
        Message::ShelfClear
    }

    pub fn show(&mut self, ui: &mut Ui<'_>) -> Option<Message> {
        self.with_keys(ui, Default::default())
    }

    fn selection_command(&mut self, command: Option<&str>) -> Option<Message> {
        match command {
            Some(action @ ("prev" | "next" | "move-left" | "move-right")) => {
                let last = self.items.len().checked_sub(1)?;
                let selected = match self.selected.as_slice() {
                    [id] => self.items.iter().position(|h| h.event_id == *id),
                    _ => None,
                };
                let target = match action {
                    "prev" | "move-left" => selected.map_or(last, |i| i.saturating_sub(1)),
                    _ => selected.map_or(0, |i| (i + 1).min(last)),
                };
                if matches!(action, "move-left" | "move-right") {
                    self.items.swap(selected?, target);
                } else {
                    self.selected.clear();
                    self.selected.push(self.items[target].event_id);
                }
            }
            Some("select-all") => {
                self.selected.clear();
                self.selected.extend(
                    self.items
                        .iter()
                        .filter(|h| h.has_image)
                        .map(|h| h.event_id),
                );
            }
            Some("deselect") => self.selected.clear(),
            Some(action) => {
                let &[event_id] = self.selected.as_slice() else {
                    return None;
                };
                return match action {
                    "copy" => Some(Message::HistoryAction(Action::Copy { event_id })),
                    "pin" => Some(Message::HistoryAction(Action::TogglePin { event_id })),
                    "remove" => Some(Self::remove(event_id)),
                    _ => None,
                };
            }
            None => {}
        }
        None
    }

    pub(crate) fn with_keys(
        &mut self,
        ui: &mut Ui<'_>,
        keys: crate::commands::Keys<'_>,
    ) -> Option<Message> {
        if ui.input().pressed && !ui.input().cancel {
            ui.focus_window();
        }
        if self.confirming_clear {
            return ui.key("confirm-clear", |ui| self.confirm_clear(ui));
        }
        let mut message = self.selection_command(keys.command);
        let single = match self.selected.as_slice() {
            [id] => self.items.iter().find(|h| h.event_id == *id),
            _ => None,
        };
        let text_selected = single.is_some_and(|h| !h.has_image);
        let reveal = single
            .filter(|_| {
                matches!(
                    keys.command,
                    Some("prev" | "next" | "move-left" | "move-right")
                )
            })
            .map(|h| h.event_id);
        let mut close = false;
        let mut moved = None;
        let l = locale(ui);
        let (w, h) = ui.window_size();
        ui.column().fill().p(5).children(|ui| {
            theme::capsule_surface(ui, crate::palette(ui), |ui| {
                ui.column()
                    .w((w - 20.).max(1.))
                    .h((h - 20.).max(1.))
                    .gap(4)
                    .children(|ui| {
                        ui.row().w_fill().items_center().gap(6).children(|ui| {
                            ui.icon(IconName::Layers).size(16);
                            ui.text(format_args!(
                                "{} · {}",
                                t(l, "暂存架", "Shelf"),
                                self.items.len()
                            ))
                            .font_semibold();
                            ui.text(&self.notice).w_fill().text_sm().truncate();
                            let count = if self.selected.is_empty() {
                                self.items.iter().filter(|h| h.has_image).count()
                            } else if text_selected {
                                0
                            } else {
                                self.selected.len()
                            };
                            let label = t(l, "拼图", "Collage");
                            if ui
                                .button(count)
                                .icon(IconName::SplitView)
                                .small()
                                .primary()
                                .tooltip(label)
                                .aria_label(label)
                                .disabled(count == 0)
                                .clicked()
                                || (keys.on("collage") && count > 0)
                            {
                                message = Some(Message::CollageOpen(
                                    self.items
                                        .iter()
                                        .filter(|h| {
                                            h.has_image
                                                && (self.selected.is_empty()
                                                    || self.selected.contains(&h.event_id))
                                        })
                                        .map(|h| h.event_id)
                                        .collect(),
                                ));
                            }
                            if icon_button(
                                ui,
                                IconName::Trash,
                                t(l, "清空", "Clear"),
                                false,
                                self.items.is_empty(),
                            ) || (keys.on("clear") && !self.items.is_empty())
                            {
                                self.confirming_clear = true;
                                ui.request_repaint();
                            }
                            if icon_button(ui, IconName::Close, t(l, "关闭", "Close"), false, false)
                                || ui.key_pressed(Key::Escape)
                                || keys.on("close")
                            {
                                close = true;
                            }
                        });
                        if self.items.is_empty() {
                            ui.text(t(
                                l,
                                "在剪贴板历史中点击暂存即可添加项目",
                                "Use Stage in clipboard history to add an item.",
                            ))
                            .muted();
                        }
                        let (_, scroll) =
                            ui.scroll().fill().both_axes().children_with_response(|ui| {
                                let mut theme = ui.theme();
                                theme.control_height_sm = 22.;
                                ui.with_theme(theme, |ui| {
                                    ui.row().gap(GAP).children(|ui| {
                                        for (i, item) in self.items.iter().enumerate() {
                                            // Include one neighboring card while scrolling. Do not decode
                                            // an entire shelf just to display the first few cards.
                                            let stride = CARD_WIDTH + GAP;
                                            let x = i as f32 * stride - self.scroll_x;
                                            if reveal != Some(item.event_id)
                                                && (x < -2. * stride || x > w + stride)
                                            {
                                                ui.column().w(CARD_WIDTH).h(52).children(|_| {});
                                                continue;
                                            }
                                            ui.key(item.event_id.0, |ui| {
                                                let (action, area) = card(
                                                    ui,
                                                    item,
                                                    i,
                                                    &mut self.selected,
                                                    &mut self.thumbnails,
                                                    &mut self.notice,
                                                );
                                                if reveal == Some(item.event_id) {
                                                    ui.scroll_into_view(&area);
                                                }
                                                if let Some(id) =
                                                    ui.drop_target::<EventId>(&area).drop()
                                                {
                                                    moved = Some((id, i));
                                                }
                                                if action.is_some() {
                                                    message = action;
                                                }
                                            });
                                        }
                                    })
                                });
                            });
                        let x = ui.scroll_offset_x(&scroll);
                        if x != self.scroll_x {
                            self.scroll_x = x;
                            ui.request_repaint();
                        }
                    });
            });
        });
        // A mouse-selected image starts a fresh collage selection after keyboard
        // navigation to a text card.
        if text_selected && self.selected.len() > 1 {
            self.selected.remove(0);
        }
        if let Some((id, to)) = moved
            && let Some(from) = self.items.iter().position(|h| h.event_id == id)
            && from != to
        {
            let item = self.items.remove(from);
            self.items.insert(to, item);
            ui.request_repaint();
        }
        if close {
            self.thumbnails.clear();
            ui.close_window();
        }
        message
    }

    // A full-height alert dialog would clip its buttons in this 112 pt panel.
    fn confirm_clear(&mut self, ui: &mut Ui<'_>) -> Option<Message> {
        let l = locale(ui);
        let (w, h) = ui.window_size();
        let mut clear = false;
        let mut cancel = ui.key_pressed(Key::Escape);
        ui.column().fill().p(5).children(|ui| {
            theme::capsule_surface(ui, crate::palette(ui), |ui| {
                ui.row()
                    .w((w - 20.).max(1.))
                    .h((h - 20.).max(1.))
                    .px(12)
                    .gap(8)
                    .items_center()
                    .children(|ui| {
                        let danger = ui.theme().danger;
                        ui.icon(IconName::Trash).size(18).text_color(danger);
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.text(t(l, "清空暂存架？", "Clear the shelf?"))
                                .font_semibold();
                            ui.text(t(l, "历史记录会保留。", "Clipboard history will be kept."))
                                .muted()
                                .text_sm();
                        });
                        let back = ui.button(t(l, "取消", "Cancel")).outline().response();
                        if back.rect().w == 0. {
                            ui.focus(&back);
                        }
                        cancel |= back.clicked();
                        clear = ui
                            .button(t(l, "确认清空", "Confirm clear"))
                            .danger()
                            .clicked();
                    });
            });
        });
        if cancel || clear {
            self.confirming_clear = false;
            ui.request_repaint();
        }
        (clear && !cancel).then(Self::clear)
    }
}

fn card(
    ui: &mut Ui<'_>,
    item: &HistoryHitDto,
    index: usize,
    selected: &mut Vec<EventId>,
    thumbnails: &mut crate::thumbnail::Thumbnails,
    notice: &mut String,
) -> (Option<Message>, cpui::Response) {
    let l = locale(ui);
    let event_id = item.event_id;
    let colors = ui.theme();
    let accent = colors.accent;
    let p = crate::palette(ui);
    let included = selected.contains(&event_id);
    let pin = if item.pinned {
        t(l, "取消置顶", "Unpin")
    } else {
        t(l, "置顶", "Pin")
    };
    ui.row()
        .w(CARD_WIDTH)
        .h(52)
        .items_center()
        .p(4)
        .gap(2)
        .bg(p.rail_bg)
        .when(included, |s| s.bg(p.selected).border(1, accent))
        .rounded(theme::CAPSULE_RADIUS)
        .hover(|s| s.border(1, accent))
        .children_with_response(|ui| {
            let reorder = t(l, "拖动排序", "Reorder");
            let grip = ui
                .button(reorder)
                .icon(IconName::GripVertical)
                .small()
                .ghost()
                .icon_only()
                .tooltip(reorder)
                .aria_label(format!("{reorder} {}", index + 1))
                .response();
            if ui.drag_source(&grip, || event_id) {
                ui.drag_preview(|ui| {
                    ui.icon(IconName::Layers).size(16);
                });
            }
            let (loaded, source) = ui
                .row()
                .w_fill()
                .items_center()
                .gap(3)
                .children_with_response(|ui| {
                    if item.has_image {
                        let loaded = thumbnails.visual(ui, item, None, 56, 42);
                        if included {
                            ui.icon(IconName::Check).size(14).text_color(accent);
                        }
                        return loaded;
                    }
                    thumbnails.visual(ui, item, None, 30, 34);
                    let title = item
                        .preview_text
                        .lines()
                        .next()
                        .unwrap_or(t(l, "图像", "Image"));
                    ui.text(title.chars().take(48).collect::<String>())
                        .text_size(12)
                        .truncate()
                        .w_fill();
                    false
                });
            if item.has_image {
                ui.tooltip(
                    &source,
                    if loaded {
                        t(
                            l,
                            "点击选择拼图，拖出 PNG",
                            "Click to select for collage or drag out PNG",
                        )
                    } else {
                        t(l, "点击选择拼图", "Click to select for collage")
                    },
                );
                if source.clicked() {
                    if included {
                        selected.retain(|&id| id != event_id);
                    } else {
                        selected.push(event_id);
                    }
                    ui.request_repaint();
                }
            }
            if let Some(path) = item.thumbnail_path.as_ref().filter(|_| loaded) {
                if let Err(e) = crate::drag::file(ui, &source, || {
                    Ok(DragOutRequest {
                        file_path: path.into(),
                        mime_type: "image/png".into(),
                    })
                }) {
                    *notice = e.to_string();
                }
            } else if !item.has_image && !item.preview_text.is_empty() {
                ui.drag_out(&source, || cpui::DragOut::text(&item.preview_text));
            }
            let copy = icon_button(ui, IconName::Copy, t(l, "复制", "Copy"), false, false);
            let toggle = icon_button(ui, IconName::Pin, pin, item.pinned, false);
            if icon_button(ui, IconName::Close, t(l, "移除", "Remove"), false, false) {
                Some(Shelf::remove(event_id))
            } else if toggle {
                Some(Message::HistoryAction(Action::TogglePin { event_id }))
            } else if copy || (source.clicked() && !item.has_image) {
                Some(Message::HistoryAction(Action::Copy { event_id }))
            } else {
                None
            }
        })
}

#[test]
fn shelf_shortcuts_only_modify_an_unambiguous_selection() {
    let mut shelf = Shelf::default();
    shelf.set_state(
        (1..=3)
            .map(|id| HistoryHitDto {
                event_id: EventId(id),
                origin: crisp_ipc::HistoryOriginDto::Clipboard,
                timestamp_ms: 0,
                source_app: None,
                preview_text: String::new(),
                format_names: vec![],
                favorite: false,
                pinned: false,
                use_count: 0,
                has_image: id != 2,
                thumbnail_path: None,
                ocr_highlights: vec![],
            })
            .collect(),
    );
    let event_id = EventId(3);
    shelf.selection_command(Some("select-all"));
    assert_eq!(shelf.selected, [EventId(1), event_id]);
    assert_eq!(shelf.selection_command(Some("remove")), None);
    shelf.selection_command(Some("deselect"));
    assert_eq!(shelf.selection_command(Some("pin")), None);
    shelf.selected.push(event_id);
    for (command, expected) in [
        ("copy", Message::HistoryAction(Action::Copy { event_id })),
        (
            "pin",
            Message::HistoryAction(Action::TogglePin { event_id }),
        ),
        ("remove", Message::ShelfRemove(event_id)),
    ] {
        assert_eq!(shelf.selection_command(Some(command)), Some(expected));
    }
    assert_eq!(shelf.items.len(), 3);
}
