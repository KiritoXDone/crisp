use crisp_core::RectI32;

use crate::{
    Error, Image, Quality,
    damage::{expanded, rect},
    render::Renderer,
};

/// Align blocks to the crop, never the requested tile. Average the entire
/// source block even when only a sliver is visible in this render.
pub(crate) fn mosaic(
    renderer: &Renderer<'_>,
    dst: &mut Image,
    area: RectI32,
    block_size: u16,
) -> Result<(), Error> {
    let crop = renderer.doc.crop();
    let block = u32::from(block_size);
    let x = area.origin.x.abs_diff(crop.origin.x);
    let y = area.origin.y.abs_diff(crop.origin.y);
    let left = x / block * block;
    let top = y / block * block;
    let right = (x + area.size.width)
        .next_multiple_of(block)
        .min(crop.size.width);
    let bottom = (y + area.size.height)
        .next_multiple_of(block)
        .min(crop.size.height);
    let bounds = rect(
        crop.origin.x + left as i32,
        crop.origin.y + top as i32,
        right - left,
        bottom - top,
    );
    let mut input = renderer.sample(bounds, false)?;
    let step = if renderer.quality == Quality::Preview {
        3
    } else {
        1
    };
    for dy in (0..bounds.size.height).step_by(block as usize) {
        for dx in (0..bounds.size.width).step_by(block as usize) {
            let cell = rect(
                bounds.origin.x + dx as i32,
                bounds.origin.y + dy as i32,
                block.min(bounds.size.width - dx),
                block.min(bounds.size.height - dy),
            );
            let mut sum = [0u32; 4];
            let mut count = 0;
            for row in input.rows_mut(cell).step_by(step) {
                for p in row.iter().step_by(step) {
                    for c in 0..4 {
                        sum[c] += u32::from(p[c]);
                    }
                    count += 1;
                }
            }
            dst.fill(
                cell.intersection(area).unwrap(),
                sum.map(|s| (s / count) as u8),
            );
        }
    }
    Ok(())
}

/// Three separable box passes approximate a Gaussian. Each pass consumes
/// another radius of context on every edge, including the tile corners.
pub(crate) fn blur(
    renderer: &Renderer<'_>,
    dst: &mut Image,
    area: RectI32,
    radius: u8,
) -> Result<(), Error> {
    let passes = if renderer.quality == Quality::Full {
        3
    } else {
        1
    };
    let bounds = expanded(area, passes * u32::from(radius), renderer.doc.crop()).unwrap();
    let mut input = renderer.sample(bounds, false)?;
    let mut scratch = Image::new(bounds, false)?;
    let width = bounds.size.width as usize;
    let height = bounds.size.height as usize;
    let a = input.data.as_chunks_mut().0;
    let b = scratch.data.as_chunks_mut().0;
    for _ in 0..passes {
        box_transpose(a, b, width, height, radius as usize);
        box_transpose(b, a, height, width, radius as usize);
    }
    for (out, src) in dst.rows_mut(area).zip(input.rows_mut(area)) {
        out.copy_from_slice(src);
    }
    Ok(())
}

/// Sliding sum with replicated edges, transposed for contiguous reads on
/// the next axis. At most 129 samples contribute, so four 16-bit sums
/// can share one word without carry or borrow between adjacent channels.
fn box_transpose(input: &[[u8; 4]], output: &mut [[u8; 4]], w: usize, h: usize, radius: usize) {
    let count = (2 * radius + 1) as u32;
    let lanes = |[b, g, r, a]: [u8; 4]| u64::from_le_bytes([b, 0, g, 0, r, 0, a, 0]);
    let average = |s: u64| (((s as u32 & 0xffff) + count / 2) / count) as u8;
    for (y, row) in input.chunks_exact(w).enumerate() {
        let mut sum = lanes(row[0]) * (radius + 1) as u64;
        for x in 1..=radius {
            sum += lanes(row[x.min(w - 1)]);
        }
        for x in 0..w {
            output[x * h + y] = [
                average(sum),
                average(sum >> 16),
                average(sum >> 32),
                average(sum >> 48),
            ];
            sum -= lanes(row[x.saturating_sub(radius)]);
            sum += lanes(row[(x + radius + 1).min(w - 1)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sliding_sums_match_clamped_reference_even_with_oversized_kernel() {
        for w in [1, 3, 11, 129] {
            for r in [1, 3, 8, 64] {
                let ramp: Vec<_> = (0..w * 5)
                    .map(|i| [(i * 13) as u8, (i * 7) as u8, i as u8, 255])
                    .collect();
                let mut out = vec![[0; 4]; ramp.len()];
                box_transpose(&ramp, &mut out, w, 5, r);
                for y in 0..5 {
                    for x in 0..w {
                        for c in 0..4 {
                            let sum: usize = (0..=2 * r)
                                .map(|i| {
                                    ramp[y * w + (x + i).saturating_sub(r).min(w - 1)][c] as usize
                                })
                                .sum();
                            assert_eq!(out[x * 5 + y][c] as usize, (sum + r) / (2 * r + 1));
                        }
                    }
                }
            }
        }
    }
}
