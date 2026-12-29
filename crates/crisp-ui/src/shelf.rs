//! The agent owns membership. Only a ShelfState reply changes the staged list.
use crate::{i18n::t, icon_button, locale, theme};
use cpui::{IconName, Key, Options, Rect, Ui};
use crisp_core::EventId;
use crisp_ipc::{HistoryActionDto as Action, HistoryHitDto, Message};
use crisp_platform::{DisplayInfo, DragOutRequest};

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
    pub notice: String,
}

impl Shelf {
    /// Logical points, including on monitors left of or above the primary.
    pub fn placement(screen: Rect, notch_inset: f32) -> Rect {
        let width = screen.w.min(780.);
        let height = screen.h.min(94.);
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
    pub fn set_state(&mut self, items: Vec<HistoryHitDto>) {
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
        let mut message = None;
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
                            ui.badge(format_args!(
                                "{} · {}",
                                t(l, "暂存架", "Shelf"),
                                self.items.len()
                            ))
                            .icon(IconName::Layers)
                            .primary();
                            ui.text(&self.notice).w_fill().text_sm().truncate();
                            if icon_button(
                                ui,
                                IconName::SplitView,
                                t(l, "拼图", "Collage"),
                                false,
                                !self.items.iter().any(|h| h.has_image),
                            ) {
                                message = Some(Message::CollageOpen(
                                    self.items
                                        .iter()
                                        .filter(|h| h.has_image)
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
                            ) {
                                message = Some(Self::clear());
                            }
                            if icon_button(ui, IconName::Close, t(l, "关闭", "Close"), false, false)
                                || ui.key_pressed(Key::Escape)
                            {
                                ui.close_window();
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
                        ui.scroll().fill().both_axes().children(|ui| {
                            ui.row().gap(6).children(|ui| {
                                for item in &self.items {
                                    let event_id = item.event_id;
                                    ui.key(event_id.0, |ui| {
                                        ui.row()
                                            .w(236)
                                            .items_center()
                                            .p(5)
                                            .gap(2)
                                            .bg_muted()
                                            .bordered()
                                            .rounded(theme::CAPSULE_RADIUS)
                                            .children(|ui| {
                                                let title = item
                                                    .preview_text
                                                    .lines()
                                                    .next()
                                                    .unwrap_or(t(l, "图像", "Image"))
                                                    .chars()
                                                    .take(18)
                                                    .collect::<String>();
                                                let source = ui
                                                    .button(title)
                                                    .w_fill()
                                                    .small()
                                                    .ghost()
                                                    .tooltip(t(
                                                        l,
                                                        "拖出预览",
                                                        "Drag the available preview out",
                                                    ))
                                                    .response();
                                                if let Some(path) = &item.thumbnail_path {
                                                    if let Err(e) =
                                                        crate::drag::file(ui, &source, || {
                                                            Ok(DragOutRequest {
                                                                file_path: path.into(),
                                                                mime_type: "image/png".into(),
                                                            })
                                                        })
                                                    {
                                                        self.notice = e.to_string();
                                                    }
                                                } else if !item.preview_text.is_empty() {
                                                    ui.drag_out(&source, || {
                                                        cpui::DragOut::text(&item.preview_text)
                                                    });
                                                }
                                                if icon_button(
                                                    ui,
                                                    IconName::Copy,
                                                    t(l, "复制", "Copy"),
                                                    false,
                                                    false,
                                                ) {
                                                    message = Some(Message::HistoryAction(
                                                        Action::Paste {
                                                            event_id,
                                                            plain_text: false,
                                                        },
                                                    ));
                                                }
                                                let pin = if item.pinned {
                                                    t(l, "取消置顶", "Unpin")
                                                } else {
                                                    t(l, "置顶", "Pin")
                                                };
                                                if icon_button(
                                                    ui,
                                                    IconName::Pin,
                                                    pin,
                                                    item.pinned,
                                                    false,
                                                ) {
                                                    message = Some(Message::HistoryAction(
                                                        Action::TogglePin { event_id },
                                                    ));
                                                }
                                                if icon_button(
                                                    ui,
                                                    IconName::Close,
                                                    t(l, "移除", "Remove"),
                                                    false,
                                                    false,
                                                ) {
                                                    message = Some(Self::remove(event_id));
                                                }
                                            });
                                    });
                                }
                            });
                        });
                    });
            });
        });
        message
    }
}
