use unifont_bitmap::Unifont;

use crate::{
    Error, Image, WatermarkCorner, WatermarkSpec,
    composite::{MAX_EDGE, draw_rounded, over},
    damage::rect,
    vector::draw_text,
};

/// Rasterize once at the font's native size. Repetitions and large font
/// scales sample the same small mapping, without rotating a full canvas.
fn stamp(text: &str) -> Result<Image, Error> {
    let mut font = Unifont::open();
    let mut width = 0;
    for ch in text.chars() {
        let glyph = font.load_bitmap(ch as u32);
        width += glyph.get_dimensions::<u32>().0;
        if ch.is_control() || width > MAX_EDGE {
            return Err(Error::Geometry);
        }
    }
    let bounds = rect(0, 0, width, 16);
    let mut image = Image::new(bounds, false)?;
    draw_text(&mut image, bounds, text, 16, [255; 4]);
    Ok(image)
}

pub(crate) fn draw(dst: &mut Image, mark: &WatermarkSpec) -> Result<(), Error> {
    let (text, opacity, scale) = match mark {
        WatermarkSpec::Badge {
            text,
            opacity,
            font_scale,
            ..
        }
        | WatermarkSpec::Tiled {
            text,
            opacity,
            font_scale,
            ..
        } => (text, *opacity, *font_scale),
    };
    if !(0.0..=1.0).contains(&opacity) || scale == 0 || scale > MAX_EDGE / 16 {
        return Err(Error::Geometry);
    }
    if opacity == 0.0 || text.is_empty() {
        return Ok(());
    }
    let ink = stamp(text)?;
    let alpha = (opacity * 255.0).round() as u8;
    let size = dst.bounds.size;
    let width = ink.bounds.size.width * scale;
    let height = 16 * scale;
    match *mark {
        WatermarkSpec::Badge { corner, .. } => {
            let inset = 8.min(size.width.min(size.height) / 10);
            let w = (width + 20).min(size.width - 2 * inset);
            let h = (height + 10).min(size.height - 2 * inset);
            let x = match corner {
                WatermarkCorner::TopLeft | WatermarkCorner::BottomLeft => inset,
                _ => size.width - inset - w,
            };
            let y = match corner {
                WatermarkCorner::TopLeft | WatermarkCorner::TopRight => inset,
                _ => size.height - inset - h,
            };
            // Scale down to keep the complete label inside small canvases.
            let factor = (scale as f32)
                .min(w as f32 * 0.9 / ink.bounds.size.width as f32)
                .min(h as f32 * 0.8 / 16.0);
            let area = rect(x as i32, y as i32, w, h);
            draw_rounded(dst, area, h / 3, |x, y| {
                let u =
                    (x as f32 + 0.5 - w as f32 / 2.0) / factor + ink.bounds.size.width as f32 / 2.0;
                let v = (y as f32 + 0.5 - h as f32 / 2.0) / factor + 8.0;
                if (0.0..ink.bounds.size.width as f32).contains(&u)
                    && (0.0..16.0).contains(&v)
                    && ink.row(v as u32)[u as usize][3] != 0
                {
                    [alpha; 4]
                } else {
                    [0, 0, 0, (opacity * 180.0).round() as u8]
                }
            });
        }
        WatermarkSpec::Tiled {
            angle_deg,
            spacing_x,
            spacing_y,
            ..
        } => {
            if !angle_deg.is_finite() {
                return Err(Error::Geometry);
            }
            let step_x = width.checked_add(spacing_x).ok_or(Error::Geometry)?;
            let step_y = height.checked_add(spacing_y).ok_or(Error::Geometry)?;
            let (sin, cos) = angle_deg.to_radians().sin_cos();
            let sample = |u: f32, v: f32| {
                let x = (u + 0.5 * width as f32).rem_euclid(step_x as f32) as u32;
                let y = (v + 0.5 * height as f32).rem_euclid(step_y as f32) as u32;
                x < width && y < height && ink.row(y / scale)[(x / scale) as usize][3] != 0
            };
            for (y, row) in dst.rows_mut(dst.bounds).enumerate() {
                let dy = y as f32 + 0.5 - size.height as f32 / 2.0;
                for (x, pixel) in row.iter_mut().enumerate() {
                    let dx = x as f32 + 0.5 - size.width as f32 / 2.0;
                    let u = dx * cos + dy * sin;
                    let v = dy * cos - dx * sin;
                    if sample(u, v) {
                        over(pixel, [alpha; 4]);
                    } else if sample(u - sin, v - cos) {
                        // A one-pixel keyline keeps the mark legible over light content.
                        over(pixel, [0, 0, 0, alpha / 2]);
                    }
                }
            }
        }
    }
    Ok(())
}
