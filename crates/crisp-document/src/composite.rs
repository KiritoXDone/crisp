//! Shared raster operations for presentation canvases. All positions here
//! are local to an origin-zero destination, even for signed desktop sources.

use crisp_core::{RectI32, SizeU32};

use crate::{BackdropSpec, Error, Image, ShadowSpec, damage::rect};

pub(crate) const MAX_EDGE: u32 = 65_536;
pub(crate) const MAX_PIXELS: u64 = 1 << 28;

type Pixel = [u8; 4];

fn scale(value: u8, alpha: u8) -> u8 {
    ((u32::from(value) * u32::from(alpha) + 127) / 255) as u8
}

fn premultiply([b, g, r, a]: Pixel) -> Pixel {
    [scale(b, a), scale(g, a), scale(r, a), a]
}

pub(crate) fn over(dst: &mut Pixel, src: Pixel) {
    match src[3] {
        0 => (),
        255 => *dst = src,
        a => {
            for i in 0..4 {
                dst[i] = src[i].saturating_add(scale(dst[i], 255 - a));
            }
        }
    }
}

fn mix(a: Pixel, b: Pixel, t: f32) -> Pixel {
    std::array::from_fn(|i| {
        let start = f32::from(a[i]);
        (start + (f32::from(b[i]) - start) * t).round() as u8
    })
}

pub(crate) fn validate_canvas(size: SizeU32) -> Result<(), Error> {
    let SizeU32 { width, height } = size;
    if size.is_empty()
        || width.max(height) > MAX_EDGE
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(Error::Geometry);
    }
    Ok(())
}

pub(crate) fn canvas(size: SizeU32, backdrop: &BackdropSpec) -> Result<Image, Error> {
    validate_canvas(size)?;
    let SizeU32 { width, height } = size;
    let bounds = rect(0, 0, width, height);
    let mut dst = Image::new(bounds, false)?;
    // Sample the endpoints at the first and last pixel centers.
    let w = (width - 1) as f32;
    let h = (height - 1) as f32;
    match backdrop {
        BackdropSpec::Transparent => (), // anonymous mappings start zeroed
        BackdropSpec::Solid(color) => dst.fill(bounds, premultiply(*color)),
        BackdropSpec::LinearGradient { angle_deg, stops } => {
            if !angle_deg.is_finite()
                || stops.is_empty()
                || stops.iter().any(|(t, _)| !(0.0..=1.0).contains(t))
                || stops.windows(2).any(|s| s[0].0 >= s[1].0)
            {
                return Err(Error::Geometry);
            }
            let (dy, dx) = angle_deg.to_radians().sin_cos();
            let span = w * dx.abs() + h * dy.abs();
            let start = (w * dx).min(0.0) + (h * dy).min(0.0);
            for (y, row) in dst.rows_mut(bounds).enumerate() {
                for (x, pixel) in row.iter_mut().enumerate() {
                    let t = if span > 0.0 {
                        (x as f32 * dx + y as f32 * dy - start) / span
                    } else {
                        0.5
                    };
                    let i = stops.partition_point(|&(pos, _)| pos < t);
                    *pixel = if i == 0 {
                        premultiply(stops[0].1)
                    } else if i == stops.len() {
                        premultiply(stops[i - 1].1)
                    } else {
                        let (a, left) = stops[i - 1];
                        let (b, right) = stops[i];
                        mix(premultiply(left), premultiply(right), (t - a) / (b - a))
                    };
                }
            }
        }
        BackdropSpec::RadialMesh {
            center: (cx, cy),
            inner,
            outer,
            accent,
        } => {
            if !(0.0..=1.0).contains(cx) || !(0.0..=1.0).contains(cy) {
                return Err(Error::Geometry);
            }
            let inner = premultiply(*inner);
            let outer = premultiply(*outer);
            let accent = accent.map(premultiply);
            let falloff = |x: f32, y: f32| (x * x + y * y).sqrt().min(1.0);
            for (y, row) in dst.rows_mut(bounds).enumerate() {
                let v = y as f32 / h.max(1.0);
                for (x, pixel) in row.iter_mut().enumerate() {
                    let u = x as f32 / w.max(1.0);
                    let t = falloff(u - cx, v - cy);
                    *pixel = mix(inner, outer, t);
                    if let Some(color) = accent {
                        let strength = 1.0 - falloff(u + cx - 1.0, v + cy - 1.0);
                        *pixel = mix(*pixel, color, strength * t);
                    }
                }
            }
        }
    }
    Ok(dst)
}

// Use a one-pixel coverage ramp across the circular boundary. Integer
// distances from both edges keep opposite corners exactly symmetric.
struct RoundedMask {
    width: i64,
    height: i64,
    radius: i64,
}

impl RoundedMask {
    fn new(size: SizeU32, radius: u32, spread: i32) -> Self {
        let spread = i64::from(spread);
        let radius = radius.min(size.width.min(size.height) / 2);
        Self {
            width: i64::from(size.width) + 2 * spread,
            height: i64::from(size.height) + 2 * spread,
            radius: (i64::from(radius) + spread).max(0),
        }
    }

    fn alpha(&self, x: i64, y: i64) -> u8 {
        let dx = self.radius - x.min(self.width - 1 - x);
        let dy = self.radius - y.min(self.height - 1 - y);
        if dx <= 0 || dy <= 0 {
            return 255;
        }
        let x = dx as f32 - 0.5;
        let y = dy as f32 - 0.5;
        let coverage = self.radius as f32 + 0.5 - (x * x + y * y).sqrt();
        (coverage * 255.0).round() as u8
    }
}

pub(crate) fn draw_rounded(
    dst: &mut Image,
    frame: RectI32,
    radius: u32,
    mut sample: impl FnMut(u32, u32) -> Pixel,
) {
    let mask = RoundedMask::new(frame.size, radius, 0);
    for (y, row) in dst.rows_mut(frame).enumerate() {
        for (x, pixel) in row.iter_mut().enumerate() {
            let mut src = sample(x as u32, y as u32);
            let coverage = mask.alpha(x as i64, y as i64);
            if coverage != 255 {
                src = src.map(|c| scale(c, coverage));
            }
            over(pixel, src);
        }
    }
}

/// Slide a horizontal box over the procedural alpha mask and add/subtract
/// that row in the vertical window. Only a single scanline of sums is live.
/// The halo also samples off-canvas mask pixels, with zero outside the mask.
pub(crate) fn draw_shadow(
    dst: &mut Image,
    frame: RectI32,
    radius: u32,
    shadow: ShadowSpec,
) -> Result<(), Error> {
    if shadow.blur_radius > 1024 {
        return Err(Error::Geometry);
    }
    let mask = RoundedMask::new(frame.size, radius, shadow.spread);
    let r = i64::from(shadow.blur_radius);
    let left = i64::from(frame.origin.x) + i64::from(shadow.offset_x) - i64::from(shadow.spread);
    let top = i64::from(frame.origin.y) + i64::from(shadow.offset_y) - i64::from(shadow.spread);
    let x0 = (left - r).max(0);
    let y0 = (top - r).max(0);
    let x1 = (left + mask.width + r).min(i64::from(dst.bounds.size.width));
    let y1 = (top + mask.height + r).min(i64::from(dst.bounds.size.height));
    if mask.width <= 0 || mask.height <= 0 || x1 <= x0 || y1 <= y0 || shadow.color[3] == 0 {
        return Ok(());
    }
    let area = rect(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32);
    // 2049^2 * 255 fits u32. The scanline is bounded to 256 KiB.
    let mut columns = vec![0u32; area.size.width as usize];
    let accumulate = |columns: &mut [u32], y: i64, add: bool| {
        if !(0..mask.height).contains(&y) {
            return;
        }
        let sample = |x| {
            if (0..mask.width).contains(&x) {
                u32::from(mask.alpha(x, y))
            } else {
                0
            }
        };
        let start = x0 - left;
        let mut sum: u32 = (start - r..=start + r).map(sample).sum();
        for (i, value) in columns.iter_mut().enumerate() {
            if add {
                *value += sum;
            } else {
                *value -= sum;
            }
            let x = start + i as i64;
            sum -= sample(x - r);
            sum += sample(x + r + 1);
        }
    };
    for y in y0 - top - r..y0 - top + r {
        accumulate(&mut columns, y, true);
    }
    let count = (2 * shadow.blur_radius + 1).pow(2);
    let [b, g, red, alpha] = shadow.color;
    for (i, row) in dst.rows_mut(area).enumerate() {
        let y = y0 - top + i as i64;
        accumulate(&mut columns, y + r, true);
        for (dst, &sum) in row.iter_mut().zip(&columns) {
            let coverage = ((sum + count / 2) / count) as u8;
            over(dst, premultiply([b, g, red, scale(alpha, coverage)]));
        }
        accumulate(&mut columns, y - r, false);
    }
    Ok(())
}
