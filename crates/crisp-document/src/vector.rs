use crisp_core::{PointI32, RectI32};
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, PathBuilder, PixmapMut, Rect, Stroke, Transform,
};
use unifont_bitmap::Unifont;

use crate::{
    Annotation, Error, Image, Primitive, Quality, TILE_SIZE, damage::rect, tiles::tile_bounds,
};

pub(crate) fn paint(
    dst: &mut Image,
    node: &Annotation,
    quality: Quality,
    crop: RectI32,
) -> Result<(), Error> {
    let bounds = node.bounds;
    if let Primitive::Text { text, font_size } = &node.primitive {
        draw_text(dst, bounds, text, u32::from(*font_size), node.style.color);
        return Ok(());
    }

    // tiny-skia blends premultiplied channels independently. Swap paint R/B
    // to draw directly on the BGRA mapping without a frame-sized conversion.
    let [b, g, r, mut a] = node.style.color;
    if matches!(node.primitive, Primitive::Highlighter(_)) {
        a = a.min(96);
    }
    let mut paint = Paint {
        anti_alias: quality == Quality::Full,
        ..Paint::default()
    };
    paint.set_color_rgba8(b, g, r, a);
    let width = f32::from(node.style.stroke_width);
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    let x = (i64::from(bounds.origin.x) - i64::from(crop.origin.x)) as f32;
    let y = (i64::from(bounds.origin.y) - i64::from(crop.origin.y)) as f32;
    let w = bounds.size.width as f32;
    let h = bounds.size.height as f32;
    let project = |p: PointI32| {
        let base = node.original;
        let u = (p.x.abs_diff(base.origin.x) as f32 + 0.5) / base.size.width as f32;
        let v = (p.y.abs_diff(base.origin.y) as f32 + 0.5) / base.size.height as f32;
        (x + w * u, y + h * v)
    };
    let mut path = PathBuilder::new();
    let mut filled = false;
    match &node.primitive {
        Primitive::Rect | Primitive::Ellipse | Primitive::NumberedStep(_) => {
            filled = width >= w.min(h) || matches!(node.primitive, Primitive::NumberedStep(_));
            let inset = if filled { 0.0 } else { width / 2.0 };
            let frame = Rect::from_xywh(x + inset, y + inset, w - 2.0 * inset, h - 2.0 * inset)
                .ok_or(Error::Geometry)?;
            if node.primitive == Primitive::Rect {
                path.push_rect(frame)
            } else {
                path.push_oval(frame)
            }
        }
        Primitive::Line { from, to }
        | Primitive::Arrow { from, to }
        | Primitive::CurvedArrow { from, to, .. } => {
            let (sx, sy) = project(*from);
            let (tx, ty) = project(*to);
            path.move_to(sx, sy);
            let (cx, cy) = if let Primitive::CurvedArrow { control, .. } = node.primitive {
                let (cx, cy) = project(control);
                path.quad_to(cx, cy, tx, ty);
                (cx, cy)
            } else {
                path.line_to(tx, ty);
                (sx, sy)
            };
            if !matches!(node.primitive, Primitive::Line { .. }) {
                let angle = (ty - cy).atan2(tx - cx);
                let length = (width * 4.0).min((tx - sx).hypot(ty - sy));
                for side in [-0.5, 0.5] {
                    path.move_to(tx, ty);
                    path.line_to(
                        tx - length * (angle + side).cos(),
                        ty - length * (angle + side).sin(),
                    );
                }
            }
        }
        Primitive::FreehandPen(samples) | Primitive::Highlighter(samples) => {
            let (sx, sy) = project(samples[0].position);
            if samples.len() == 1 {
                path.push_circle(sx, sy, width / 2.0);
                filled = true;
            } else {
                path.move_to(sx, sy);
                for sample in &samples[1..] {
                    let (px, py) = project(sample.position);
                    path.line_to(px, py);
                }
            }
        }
        _ => unreachable!("non-vector layer"),
    }
    let path = path.finish().ok_or(Error::Geometry)?;
    let area = node.coverage(dst.bounds).ok_or(Error::Geometry)?;
    rasterize(dst, crop, area, |mut surface, transform| {
        if filled {
            surface.fill_path(&path, &paint, FillRule::Winding, transform, None);
        } else {
            surface.stroke_path(&path, &paint, &stroke, transform, None);
        }
    })?;
    if let Primitive::NumberedStep(n) = node.primitive {
        let digits = n.to_string();
        let height = (bounds.size.height * 2 / 3)
            .min((bounds.size.width / digits.len() as u32).saturating_mul(3) / 2)
            .clamp(1, u32::from(u16::MAX));
        let width = (height / 2 * digits.len() as u32).min(bounds.size.width);
        let left = bounds.origin.x + ((bounds.size.width - width) / 2) as i32;
        let top = bounds.origin.y + ((bounds.size.height - height) / 2) as i32;
        let ink = if u16::from(r) + u16::from(g) + u16::from(b) >= 384 {
            [0, 0, 0, 255]
        } else {
            [255; 4]
        };
        draw_text(dst, rect(left, top, width, height), &digits, height, ink);
    }
    Ok(())
}

// Antialiasing depends on the rasterizer's clip edges. Use identical transforms
// and clips on every path. Full-frame and arbitrary region draws need only one
// reusable scratch tile. The normal visible-tile path draws in place.
fn rasterize(
    dst: &mut Image,
    crop: RectI32,
    area: RectI32,
    draw: impl Fn(PixmapMut<'_>, Transform),
) -> Result<(), Error> {
    let first = area.origin;
    let end = area.end().unwrap();
    let mut scratch = None;
    for y in first.y.abs_diff(crop.origin.y) / TILE_SIZE
        ..end.y.abs_diff(crop.origin.y).div_ceil(TILE_SIZE)
    {
        for x in first.x.abs_diff(crop.origin.x) / TILE_SIZE
            ..end.x.abs_diff(crop.origin.x).div_ceil(TILE_SIZE)
        {
            let cell = tile_bounds(crop, x, y).unwrap();
            let transform =
                Transform::from_translate(-((x * TILE_SIZE) as f32), -((y * TILE_SIZE) as f32));
            let render = |image: &mut Image| {
                let surface =
                    PixmapMut::from_bytes(&mut image.data, TILE_SIZE, cell.size.height).unwrap();
                draw(surface, transform);
            };
            if dst.bounds == cell && dst.stride == TILE_SIZE as usize * 4 {
                render(dst);
                return Ok(());
            }
            if scratch.is_none() {
                scratch = Some(Image::new(cell, true)?);
            }
            let tile = scratch.as_mut().unwrap();
            tile.bounds = cell;
            let visible = cell.intersection(dst.bounds).unwrap();
            for (out, src) in tile.rows_mut(visible).zip(dst.rows_mut(visible)) {
                out.copy_from_slice(src);
            }
            render(tile);
            for (out, src) in dst.rows_mut(visible).zip(tile.rows_mut(visible)) {
                out.copy_from_slice(src);
            }
        }
    }
    Ok(())
}

// A deterministic bitmap fallback, including full-width CJK, without a
// platform font service. Layout and clipping are relative to the text box.
pub(crate) fn draw_text(dst: &mut Image, bounds: RectI32, text: &str, height: u32, ink: [u8; 4]) {
    let Some(clip) = bounds.intersection(dst.bounds) else {
        return;
    };
    let mut font = Unifont::open();
    let (mut x, mut y) = (0u32, 0u32);
    for ch in text.chars() {
        if y >= bounds.size.height {
            break;
        }
        if ch == '\n' {
            x = 0;
            y += height;
            continue;
        }
        let glyph = font.load_bitmap(ch as u32);
        let columns = if glyph.is_wide() { 2 } else { 1 };
        let width = if glyph.is_wide() {
            height
        } else {
            (height / 2).max(1)
        };
        if x > 0 && x + width > bounds.size.width {
            x = 0;
            y += height;
        }
        if y >= bounds.size.height {
            break;
        }
        let cell = rect(
            bounds.origin.x + x as i32,
            bounds.origin.y + y as i32,
            width.min(bounds.size.width - x),
            height.min(bounds.size.height - y),
        );
        x += width;
        let Some(area) = cell.intersection(clip) else {
            continue;
        };
        let dx = cell.origin.x.abs_diff(area.origin.x) as usize;
        let dy = cell.origin.y.abs_diff(area.origin.y) as usize;
        for (j, row) in dst.rows_mut(area).enumerate() {
            let sy = (j + dy) * 16 / height as usize;
            for (i, pixel) in row.iter_mut().enumerate() {
                let sx = (i + dx) * columns * 8 / width as usize;
                if glyph.get_bytes()[sy * columns + sx / 8] & (0x80 >> (sx % 8)) != 0 {
                    let alpha = u32::from(ink[3]);
                    for c in 0..4 {
                        let src = if c == 3 { 255 } else { u32::from(ink[c]) };
                        pixel[c] =
                            ((src * alpha + u32::from(pixel[c]) * (255 - alpha) + 127) / 255) as u8;
                    }
                }
            }
        }
    }
}
