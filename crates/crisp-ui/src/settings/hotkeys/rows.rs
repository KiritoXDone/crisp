//! Port of Winc v0.4.0 (4b1a55ec), winc-layout/src/settings/keys.rs
//! and winc-app/src/view/settings/keys.rs. CPUI owns clipping, focus and
//! accessibility. Parts are real buttons and win the hit over the row.
//! Copyright 2026 Chenyme and DEEIX AI, GPL-3.0-or-later.
use super::*;
use cpui::{Font, Motion, Response};

const KEYS_ROW: f32 = 34.;
const KEYS_EDIT_H: f32 = 108.;
const KEYS_FIELD_W: f32 = 160.;
const KEYS_FIELD_H: f32 = 26.;
const CHIP_H: f32 = 20.;

fn measure(ui: &Ui<'_>, size: f32, text: &str) -> f32 {
    ui.font_system().measure(Font::ui(size), text)
}

pub(super) fn draw(
    ui: &mut Ui<'_>,
    l: Locale,
    row: &Row,
    index: usize,
    edit: Option<&KeyEdit>,
    rows: &[Row],
) -> (Option<Part>, Response, bool) {
    let p = crate::palette(ui);
    let t = ui.animate_with(
        "key-row",
        f32::from(edit.is_some()),
        Motion::new(0.16).cubic_bezier(1. / 3., 1., 2. / 3., 1.),
    );
    let h = KEYS_ROW + (KEYS_EDIT_H - KEYS_ROW) * t;
    let width = ui.window_size().0 - super::super::NAV_WIDTH - 40. - 2. * INSET;
    // Winc transitions height and edit-body opacity, never the row hover.
    let theme = cpui::Theme {
        motion: 0.,
        ..ui.theme()
    };
    let (part, response) = ui.with_theme(theme, |ui| {
        ui.column()
            .h(h)
            .w_fill()
            .gap(0)
            .rounded(6)
            .overflow_hidden()
            .when(edit.is_some(), |r| r.bg(p.selected_inactive))
            .when(edit.is_none(), |r| r.hover(|style| style.bg(p.hover)))
            .children_with_hover(|ui, hot| {
                if index > 0 && edit.is_none() {
                    ui.row()
                        .absolute()
                        .top(0)
                        .inset_x(INSET)
                        .h(1)
                        .bg(p.hairline)
                        .children(|_| {});
                }
                let mut part = ui
                    .row()
                    .w_fill()
                    .h(KEYS_ROW)
                    .px(INSET)
                    .items_center()
                    .gap(0)
                    .children(|ui| draw_name_and_keys(ui, l, row, width, hot, edit.is_some()));
                if let Some(edit) = edit {
                    ui.column()
                        .w_fill()
                        .h(KEYS_EDIT_H - KEYS_ROW)
                        .px(INSET)
                        .gap(0)
                        .opacity(t)
                        .children(|ui| {
                            part = draw_edit_controls(ui, l, edit, rows, width);
                        });
                }
                part
            })
    });
    let click =
        part.or_else(|| (response.clicked() && edit.is_none()).then_some(Part::Edit(row.target)));
    (click, response, t >= 1.)
}

fn draw_name_and_keys(
    ui: &mut Ui<'_>,
    l: Locale,
    row: &Row,
    width: f32,
    hovered: bool,
    editing: bool,
) -> Option<Part> {
    let p = crate::palette(ui);
    let edit = t(l, "编辑", "Edit");
    let reset = t(l, "恢复默认", "Reset");
    let links = hovered && !editing;
    let link_w = if links {
        measure(ui, 12., edit) + 12.
    } else {
        0.
    };
    let reset_w = if links && row.custom {
        measure(ui, 12., reset) + 12.
    } else {
        0.
    };
    let label_room = width - link_w - reset_w - if reset_w > 0. { 4. } else { 0. };
    let mut caps: Vec<_> = if editing {
        Vec::new()
    } else {
        row.keys
            .iter()
            .map(|key| {
                let text = key.to_string();
                let w = measure(ui, 12., &text) + 14.;
                (text, w)
            })
            .collect()
    };
    fit_chips(&mut caps, (label_room - 66.).max(56.));
    let room = if editing {
        width
    } else {
        label_room - caps.iter().map(|(_, w)| w + 6.).sum::<f32>() - if links { 14. } else { 10. }
    }
    .max(0.);
    let title = measure(ui, 13., row.label).ceil().min(room);
    ui.text(row.label).w(title).truncate();
    let note_room = room - title - 8.;
    if note_room > 24. && (!row.note.is_empty() || row.custom) {
        let suffix = if row.custom {
            t(l, "已修改", "Modified")
        } else {
            ""
        };
        let join = if !row.note.is_empty() && row.custom {
            " · "
        } else {
            ""
        };
        ui.row().w_fill().pl(8).items_center().children(|ui| {
            ui.text(format!("{}{join}{suffix}", row.note))
                .w_fill()
                .truncate()
                .text_size(12)
                .text_color(p.dim);
        });
    } else {
        ui.spacer();
    }
    if editing {
        return None;
    }
    let mut part = None;
    let mut colors = ui.theme();
    colors.spacing = 0.;
    colors.control_height_sm = CHIP_H;
    colors.foreground = p.accent;
    colors.secondary_foreground = colors.muted_foreground;
    colors.secondary = if hovered {
        p.hover_on(p.selected_inactive)
    } else {
        p.selected_inactive
    };
    if let Some(actions) = &mut colors.actions {
        actions.secondary_hover = colors.secondary;
    }
    let label = format!("{} {}", t(l, "录制", "Record shortcut for"), row.label);
    ui.with_theme(colors, |ui| {
        if links {
            ui.key("links", |ui| {
                if row.custom {
                    if ui.button(reset).small().ghost().w(reset_w).clicked() {
                        part = Some(Part::Reset(row.target));
                    }
                    ui.row().w(4).children(|_| {});
                }
                if ui.button(edit).small().ghost().w(link_w).clicked() {
                    part = Some(Part::Edit(row.target));
                }
            });
        }
        if caps.is_empty() {
            // Keep the same accessible target when links appear between
            // pointer-down and pointer-up. The rest of the row also edits.
            let clicked = ui.key("unbound", |ui| {
                ui.row()
                    .absolute()
                    .left(INSET)
                    .top(7)
                    .w(title)
                    .h(CHIP_H)
                    .children(|ui| {
                        let mut clear = ui.theme();
                        if let Some(a) = &mut clear.actions {
                            a.ghost_hover = a.ghost_hover.alpha(0.);
                        }
                        ui.with_theme(clear, |ui| {
                            ui.button("")
                                .small()
                                .ghost()
                                .w_fill()
                                .aria_label(&label)
                                .clicked()
                        })
                    })
            });
            if clicked {
                part = Some(Part::Edit(row.target));
            }
        }
        for (i, (text, w)) in caps.iter().enumerate() {
            if i > 0 || links {
                ui.row().w(6).children(|_| {});
            }
            let clicked = ui.key(("chip", i), |ui| {
                let chip = compact(ui, text, *w - 13.);
                ui.button(chip).small().w(*w).aria_label(&label).clicked()
            });
            if clicked {
                part = Some(Part::Edit(row.target));
            }
        }
    });
    part
}

// Preserve the distinguishing end of the chord when several alternatives
// would otherwise be reduced to identical modifier keys or ellipses.
fn compact<'a>(ui: &mut Ui<'_>, text: &'a str, room: f32) -> std::borrow::Cow<'a, str> {
    if measure(ui, 12., text) <= room {
        return text.into();
    }
    let dots = measure(ui, 12., "…");
    let mut suffix = &text[text.len()..];
    for (i, _) in text.char_indices().rev() {
        if measure(ui, 12., &text[i..]) + dots > room {
            break;
        }
        suffix = &text[i..];
    }
    format!("…{suffix}").into()
}

// Preserve natural widths normally. A narrow window or a long chord must
// never push Save, Cancel or a removal target past the edge of the row.
fn fit_chips(chips: &mut [(String, f32)], room: f32) {
    let budget = (room - chips.len().saturating_sub(1) as f32 * 6.).max(0.);
    let mut free = budget;
    let mut order = [0.; MAX_SHORTCUT_ALIASES];
    let widths = &mut order[..chips.len()];
    for (slot, (_, w)) in widths.iter_mut().zip(chips.iter()) {
        *slot = *w;
    }
    widths.sort_unstable_by(f32::total_cmp);
    for (i, &w) in widths.iter().enumerate() {
        let share = free / (widths.len() - i) as f32;
        if w > share {
            for (_, w) in chips {
                *w = w.min(share);
            }
            return;
        }
        free -= w;
    }
}

fn draw_edit_controls(
    ui: &mut Ui<'_>,
    l: Locale,
    edit: &KeyEdit,
    rows: &[Row],
    width: f32,
) -> Option<Part> {
    let p = crate::palette(ui);
    let save = t(l, "保存", "Save");
    let cancel = t(l, "取消", "Cancel");
    let narrow = width < 440. && edit.keys.len() >= 3;
    let padding = if narrow { 14. } else { 24. };
    let save_w = (measure(ui, 13., save) + padding).round();
    let cancel_w = (measure(ui, 13., cancel) + padding).round();
    let text = edit
        .recorded
        .map(|key| key.to_string())
        .unwrap_or_else(|| t(l, "按下快捷键", "Press keys").to_owned());
    let mut chips: Vec<_> = edit
        .keys
        .iter()
        .map(|key| {
            let text = key.to_string();
            let w = measure(ui, 12., &text) + 32.;
            (text, w)
        })
        .collect();
    let left = width - save_w - cancel_w - 16.;
    let natural = (measure(ui, 12., &text) + 20.).max(KEYS_FIELD_W);
    let space = left - (chips.len() as f32 * 6.);
    let field = natural.min((space - chips.len() as f32 * 52.).max(48.));
    let gap = if chips.is_empty() { 0. } else { 6. };
    fit_chips(&mut chips, left - field - gap);
    let mut action = None;
    ui.row()
        .w_fill()
        .h(38)
        .items_center()
        .gap(0)
        .children(|ui| {
            for (i, (text, w)) in chips.iter().enumerate() {
                ui.row()
                    .h(KEYS_FIELD_H)
                    .w(*w)
                    .rounded(6)
                    .bg(p.card_bg)
                    .pl(if narrow { 3 } else { 7 })
                    .pr(2)
                    .gap(0)
                    .items_center()
                    .children(|ui| {
                        let short = compact(ui, text, *w - if narrow { 24. } else { 27. });
                        ui.text(short).w_fill().text_size(12).muted().truncate();
                        let mut close = ui.theme();
                        close.foreground = p.dim;
                        close.spacing = 0.;
                        close.control_height_sm = 20.;
                        close.font_size_sm = 8.;
                        if ui.with_theme(close, |ui| {
                            ui.button("")
                                .ghost()
                                .icon(IconName::Close)
                                .small()
                                .w(18)
                                .aria_label(format!("{} {text}", t(l, "移除", "Remove")))
                                .clicked()
                        }) {
                            action = Some(Part::Remove(i));
                        }
                    });
                ui.row().w(6).children(|_| {});
            }
            let ink = if edit.recorded.is_some() {
                ui.theme().foreground
            } else {
                p.dim
            };
            ui.row()
                .w(field)
                .h(KEYS_FIELD_H)
                .rounded(6)
                .bg(p.card_bg)
                .ring(1.5, p.accent)
                .px(if field < 80. { 4 } else { 10 })
                .items_center()
                .children(|ui| {
                    let display = if edit.recorded.is_some() {
                        compact(ui, &text, field - if field < 80. { 8. } else { 20. })
                    } else if field < 80. {
                        t(l, "按键", "Keys").into()
                    } else {
                        text.as_str().into()
                    };
                    ui.text(display)
                        .w_fill()
                        .truncate()
                        .text_size(12)
                        .text_color(ink);
                });
            ui.spacer();
            let mut colors = ui.theme();
            colors.control_height_sm = KEYS_FIELD_H;
            colors.font_size_sm = 13.;
            colors.spacing = 0.;
            ui.with_theme(colors, |ui| {
                if ui.button(cancel).small().w(cancel_w).clicked() {
                    action = Some(Part::Cancel);
                }
                ui.row().w(8).children(|_| {});
                if ui.button(save).small().primary().w(save_w).clicked() {
                    action = Some(Part::Save);
                }
            });
        });
    let (hint, warn) = edit.hint(rows, l);
    let ink = if warn {
        ui.theme().warning
    } else {
        ui.theme().muted_foreground
    };
    ui.row().w_fill().h(32).items_center().children(|ui| {
        ui.text(hint)
            .w_fill()
            .text_size(12)
            .text_color(ink)
            .truncate();
    });
    action
}
