//! Optical sizing for native widget slots and custom frames.
use cpui::{Color, Frame, ICON_GRID, IconName, IconSource, Rect};

// Winc v0.4.0, winc-app/src/icons.rs (grid, fit) and icons/{settings,search}.rs.
// 24 grid units enclose about 18 units of ink. Keep placement independent
// of the text size and leave both the layout slot and the hit region intact.
pub(crate) fn glyph(name: IconName) -> IconSource {
    let extent = match name {
        IconName::Keyboard => 15.,
        IconName::Sidebar | IconName::SidebarCollapsed => 14.5,
        IconName::Contrast => 12.,
        IconName::Info => 11.,
        IconName::Search => 11.5 * 18. / 15.5,
        _ => 13.,
    };
    let search = name == IconName::Search;
    IconSource::Stroked {
        name,
        side: extent * (ICON_GRID / 18.),
        width: if search { 1.5 } else { 1.25 },
        offset: if search { (-0.5, -0.5) } else { (0., 0.) },
    }
}

/// Draw in the square starting at `rect` with side `rect.w`, like
/// [`cpui::Painter::icon`]. Width is in logical pixels (2 for a 24 px icon).
/// The caller's frame clip, including any custom damage, remains in force.
pub fn draw_icon(
    frame: &mut Frame<'_>,
    icon: IconName,
    rect: Rect,
    color: Color,
    stroke_width: f32,
) {
    if !(rect.w > 0. && rect.w.is_finite() && stroke_width > 0. && stroke_width.is_finite()) {
        return;
    }
    let scale = frame.scale();
    // Skip placement and mask lookup when another toolbar item changed.
    // Allow for CPUI's pixel snapping, placement adjustment and round caps.
    let pad = 2. / scale + stroke_width * 0.5;
    if !frame.damaged(Rect::new(rect.x, rect.y, rect.w, rect.w).inset(-pad, -pad)) {
        return;
    }
    let snap = |v: f32| (v * scale).round() / scale;
    let bounds = Rect::new(snap(rect.x), snap(rect.y), rect.w, rect.w);
    let icon = cpui::IconShapes::of(icon, bounds, scale, stroke_width);
    frame.stroke(icon.as_slice(), icon.width(), color, frame.bounds());
}
