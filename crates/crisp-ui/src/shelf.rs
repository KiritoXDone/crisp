//! The agent owns membership. Only a ShelfState reply changes the staged list.
use cpui::{Key, Options, Rect, Ui};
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
        let height = screen.h.min(116.);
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
        ui.column().fill().gap(4).p(6).children(|ui| {
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                ui.text(format_args!("Shelf · {}", self.items.len()))
                    .font_semibold();
                ui.text(&self.notice).w_fill().text_sm().truncate();
                if ui
                    .button("Collage")
                    .small()
                    .disabled(!self.items.iter().any(|h| h.has_image))
                    .clicked()
                {
                    message = Some(Message::CollageOpen(
                        self.items
                            .iter()
                            .filter(|h| h.has_image)
                            .map(|h| h.event_id)
                            .collect(),
                    ));
                }
                if ui
                    .button("Clear")
                    .small()
                    .disabled(self.items.is_empty())
                    .clicked()
                {
                    message = Some(Self::clear());
                }
                if ui.button("×").small().clicked() || ui.key_pressed(Key::Escape) {
                    ui.close_window();
                }
            });
            if self.items.is_empty() {
                ui.text("Use Stage in clipboard history to add an item.")
                    .muted();
            }
            ui.scroll().fill().both_axes().children(|ui| {
                ui.row().gap(8).children(|ui| {
                    for item in &self.items {
                        let event_id = item.event_id;
                        ui.column()
                            .w(225)
                            .bg_muted()
                            .rounded_md()
                            .gap(3)
                            .p(3)
                            .children(|ui| {
                                let title: String = item
                                    .preview_text
                                    .lines()
                                    .next()
                                    .unwrap_or("Image")
                                    .chars()
                                    .take(24)
                                    .collect();
                                let source = ui
                                    .button(title)
                                    .w_fill()
                                    .small()
                                    .tooltip("Drag the available preview out")
                                    .response();
                                if let Some(path) = item.thumbnail_path.as_ref() {
                                    if let Err(e) = crate::drag::file(ui, &source, || {
                                        Ok(DragOutRequest {
                                            file_path: path.into(),
                                            mime_type: "image/png".into(),
                                        })
                                    }) {
                                        self.notice = e.to_string();
                                    }
                                } else if !item.preview_text.is_empty() {
                                    ui.drag_out(&source, || {
                                        cpui::DragOut::text(&item.preview_text)
                                    });
                                }
                                ui.row().gap(3).children(|ui| {
                                    if ui.button("Copy").small().clicked() {
                                        message = Some(Message::HistoryAction(Action::Paste {
                                            event_id,
                                            plain_text: false,
                                        }));
                                    }
                                    if ui
                                        .button(if item.pinned { "Unpin" } else { "Pin" })
                                        .small()
                                        .clicked()
                                    {
                                        message = Some(Message::HistoryAction(Action::TogglePin {
                                            event_id,
                                        }));
                                    }
                                    if ui.button("Remove").small().clicked() {
                                        message = Some(Self::remove(event_id));
                                    }
                                });
                            });
                    }
                });
            });
        });
        message
    }
}
