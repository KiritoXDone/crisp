//! Winc's workspace sits on a frame-colored sheet. Settings is a separate,
//! edge-to-edge layout. Neither adds a second row of window controls.
use cpui::Ui;

pub(crate) const MARGIN: f32 = 6.;
pub(crate) const GAP: f32 = 6.;
pub(crate) const TOP: f32 = 40.;
const RADIUS: f32 = 10.;

fn corners(outer: [f32; 4], left: bool, right: bool) -> [f32; 4] {
    let mut result = [RADIUS; 4];
    for (index, near) in [left, right, right, left].into_iter().enumerate() {
        let radius = outer[index];
        if near && radius > MARGIN {
            // Keep an inset arc concentric, with the same minimum as Winc
            // for a restored Windows 11 window (8 pt outside, 4 pt inside).
            result[index] = (radius - MARGIN).max(radius * 0.5);
        }
    }
    result
}

/// Paint the workspace under a single, uninterrupted drag target. A collapsed
/// sidebar's remaining icon strip lives in the main card, as does its search.
pub(crate) fn show<R>(
    ui: &mut Ui<'_>,
    sidebar: Option<f32>,
    contents: impl FnOnce(&mut Ui<'_>) -> R,
) -> R {
    let p = crate::palette(ui);
    let outer = ui.window_corner_radii();
    ui.stack().fill().bg(p.frame_bg).children(|ui| {
        ui.row().absolute().inset(MARGIN).gap(GAP).children(|ui| {
            if let Some(width) = sidebar {
                let [tl, tr, br, bl] = corners(outer, true, false);
                ui.column()
                    .w(width)
                    .h_fill()
                    .bg(p.card_bg)
                    .rounded_tl(tl)
                    .rounded_tr(tr)
                    .rounded_br(br)
                    .rounded_bl(bl)
                    .children(|_| {});
            }
            let [tl, tr, br, bl] = corners(outer, sidebar.is_none(), true);
            ui.column()
                .fill()
                .bg(p.card_bg)
                .rounded_tl(tl)
                .rounded_tr(tr)
                .rounded_br(br)
                .rounded_bl(bl)
                .children(|_| {});
        });
        ui.column().fill().gap(0).pb(MARGIN).children(contents)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_corners_next_to_an_outer_arc_change() {
        assert_eq!(corners([0.; 4], true, true), [10.; 4]);
        assert_eq!(corners([8.; 4], true, true), [4.; 4]);
        let outer = [22., 24., 8., 6.];
        assert_eq!(corners(outer, true, false), [16., 10., 10., 10.]);
        assert_eq!(corners(outer, false, true), [10., 18., 4., 10.]);
    }
}
