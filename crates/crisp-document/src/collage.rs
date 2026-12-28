//! Layout and render already flattened images in local physical pixels.
//! Feed [`crate::SecureExport::image`] here for documents with redactions.

use std::io::{self, Write};

use crisp_core::{RectI32, SizeU32};

use crate::{
    BackdropSpec, Error, Image, ShadowSpec,
    composite::{MAX_EDGE, MAX_PIXELS, canvas, draw_rounded, draw_shadow},
    damage::rect,
};

/// Cross-axis alignment. Start means top in a row and left in a column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    Start,
    #[default]
    Center,
    End,
}

impl Align {
    fn offset(self, extra: u32) -> u32 {
        match self {
            Self::Start => 0,
            Self::Center => extra / 2,
            Self::End => extra,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollageLayout {
    HorizontalStrip {
        align: Align,
    },
    VerticalStrip {
        align: Align,
    },
    /// Row-major, centered without cropping. Each column/row takes its own
    /// maximum extent, or the global maximum for uniform cells.
    Grid {
        columns: u32,
        uniform_cell: bool,
    },
    /// Keep the first image at native size and fit the stack to its right
    /// within half its width. A lone hero occupies the whole content area.
    BentoHeroLeft,
}

impl Default for CollageLayout {
    fn default() -> Self {
        Self::HorizontalStrip {
            align: Align::Center,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CollageOptions {
    pub layout: CollageLayout,
    pub gap: u32,
    pub padding: u32,
    pub corner_radius: u32,
    pub backdrop: BackdropSpec,
    pub shadow: Option<ShadowSpec>,
    /// Optional longest edge in 1..=65,536. Shrinks the entire layout,
    /// including gaps, padding and effects. Never enlarges the sources.
    pub max_dimension: Option<u32>,
}

/// Compose directly into the final mapping, with all shadows behind all
/// images. Reject overflows, canvases over 65,536 per edge or 2^28 pixels,
/// and dimension limits that would eliminate an image entirely.
pub fn compose_collage(images: &[&Image], options: &CollageOptions) -> Result<Image, Error> {
    if images.is_empty()
        || options
            .max_dimension
            .is_some_and(|m| m == 0 || m > MAX_EDGE)
    {
        return Err(Error::Geometry);
    }
    let mut sizes: Vec<_> = images.iter().map(|img| img.bounds.size).collect();
    let (mut size, mut frames) = match options.layout {
        CollageLayout::HorizontalStrip { align } => {
            grid(&sizes, sizes.len(), false, align, options.gap)?
        }
        CollageLayout::VerticalStrip { align } => grid(&sizes, 1, false, align, options.gap)?,
        CollageLayout::Grid {
            columns,
            uniform_cell,
        } => grid(
            &sizes,
            columns as usize,
            uniform_cell,
            Align::Center,
            options.gap,
        )?,
        CollageLayout::BentoHeroLeft => bento(&mut sizes, options.gap)?,
    };
    let padding = options.padding;
    size.width = extent(u64::from(size.width) + 2 * u64::from(padding))?;
    size.height = extent(u64::from(size.height) + 2 * u64::from(padding))?;
    for frame in &mut frames {
        frame.origin.x += padding as i32;
        frame.origin.y += padding as i32;
    }

    let mut radius = options.corner_radius;
    let mut shadow = options.shadow;
    let longest = size.width.max(size.height);
    if let Some(limit) = options.max_dimension.filter(|&m| m < longest) {
        let scale = |v| scaled(v, limit, longest);
        let width = scale(size.width).max(1);
        let height = scale(size.height).max(1);
        // Round shared boundaries once so neighboring cells remain disjoint.
        for frame in &mut frames {
            let end = frame.end().ok_or(Error::Geometry)?;
            let x = scaled(frame.origin.x as u32, width, size.width);
            let y = scaled(frame.origin.y as u32, height, size.height);
            let w = scaled(end.x as u32, width, size.width) - x;
            let h = scaled(end.y as u32, height, size.height) - y;
            if w == 0 || h == 0 {
                return Err(Error::Geometry);
            }
            *frame = rect(x as i32, y as i32, w, h);
        }
        size = SizeU32 { width, height };
        radius = scale(radius);
        if let Some(s) = &mut shadow {
            let signed = |v: i32| scale(v.unsigned_abs()) as i32 * v.signum();
            s.offset_x = signed(s.offset_x);
            s.offset_y = signed(s.offset_y);
            s.spread = signed(s.spread);
            s.blur_radius = scale(s.blur_radius);
        }
    }
    let mut out = canvas(size, &options.backdrop)?;
    if let Some(shadow) = shadow {
        for &frame in &frames {
            draw_shadow(&mut out, frame, radius, shadow)?;
        }
    }
    for (src, frame) in images.iter().zip(frames) {
        if frame.size == src.bounds.size {
            if radius == 0 && shadow.is_none() && options.backdrop == BackdropSpec::Transparent {
                for (y, row) in out.rows_mut(frame).enumerate() {
                    row.copy_from_slice(src.row(y as u32));
                }
            } else {
                draw_rounded(&mut out, frame, radius, |x, y| src.row(y)[x as usize]);
            }
        } else {
            draw_rounded(&mut out, frame, radius, |x, y| {
                area_sample(src, frame.size, x, y)
            });
        }
    }
    Ok(out)
}

// All intermediate frame coordinates must be representable in RectI32
// even if max_dimension will later reduce the composited result.
fn extent(n: u64) -> Result<u32, Error> {
    if n > i32::MAX as u64 {
        return Err(Error::Geometry);
    }
    Ok(n as u32)
}

pub(crate) fn scaled(value: u32, numerator: u32, denominator: u32) -> u32 {
    ((u64::from(value) * u64::from(numerator) + u64::from(denominator / 2))
        / u64::from(denominator)) as u32
}

#[derive(Clone, Copy, Default)]
struct Track {
    start: u32,
    length: u32,
}

fn position(tracks: &mut [Track], gap: u32, uniform: bool) -> Result<u32, Error> {
    let max = tracks
        .iter()
        .map(|t| t.length)
        .max()
        .ok_or(Error::Geometry)?;
    let mut end = 0;
    for track in tracks {
        if uniform {
            track.length = max;
        }
        track.start = if end == 0 {
            0
        } else {
            extent(u64::from(end) + u64::from(gap))?
        };
        end = extent(u64::from(track.start) + u64::from(track.length))?;
    }
    Ok(end)
}

fn grid(
    sizes: &[SizeU32],
    columns: usize,
    uniform: bool,
    align: Align,
    gap: u32,
) -> Result<(SizeU32, Vec<RectI32>), Error> {
    let columns = columns.min(sizes.len());
    if columns == 0 {
        return Err(Error::Geometry);
    }
    let mut horizontal = vec![Track::default(); columns];
    let mut vertical = vec![Track::default(); sizes.len().div_ceil(columns)];
    for (i, size) in sizes.iter().enumerate() {
        let col = &mut horizontal[i % columns];
        let row = &mut vertical[i / columns];
        col.length = col.length.max(size.width);
        row.length = row.length.max(size.height);
    }
    let width = position(&mut horizontal, gap, uniform)?;
    let height = position(&mut vertical, gap, uniform)?;
    let frames = sizes
        .iter()
        .enumerate()
        .map(|(i, size)| {
            let col = horizontal[i % columns];
            let row = vertical[i / columns];
            let x = col.start + align.offset(col.length - size.width);
            let y = row.start + align.offset(row.length - size.height);
            rect(x as i32, y as i32, size.width, size.height)
        })
        .collect();
    Ok((SizeU32 { width, height }, frames))
}

fn bento(sizes: &mut [SizeU32], gap: u32) -> Result<(SizeU32, Vec<RectI32>), Error> {
    let (hero, rest) = sizes.split_first_mut().ok_or(Error::Geometry)?;
    if rest.is_empty() {
        return Ok((*hero, vec![rect(0, 0, hero.width, hero.height)]));
    }
    let count = u32::try_from(rest.len()).map_err(|_| Error::Geometry)?;
    let gaps = (count - 1).checked_mul(gap).ok_or(Error::Geometry)?;
    let max_width = hero.width.div_ceil(2);
    let max_height = (hero.height.saturating_sub(gaps) / count).max(1);
    for size in rest.iter_mut() {
        let (w, h) = (size.width, size.height);
        if w > max_width || h > max_height {
            if u64::from(w) * u64::from(max_height) > u64::from(h) * u64::from(max_width) {
                size.width = max_width;
                size.height = scaled(h, max_width, w).max(1);
            } else {
                size.width = scaled(w, max_height, h).max(1);
                size.height = max_height;
            }
        }
    }
    let (stack, mut frames) = grid(rest, 1, false, Align::Center, gap)?;
    let width = extent(u64::from(hero.width) + u64::from(gap) + u64::from(stack.width))?;
    let height = hero.height.max(stack.height);
    for frame in &mut frames {
        frame.origin.x += (hero.width + gap) as i32;
        frame.origin.y += ((height - stack.height) / 2) as i32;
    }
    frames.insert(
        0,
        rect(
            0,
            ((height - hero.height) / 2) as i32,
            hero.width,
            hero.height,
        ),
    );
    Ok((SizeU32 { width, height }, frames))
}

/// Integrate the exact source footprint of each output pixel. In units of
/// 1/destination_extent, all overlap lengths are integral, even for odd
/// ratios. Weight premultiplied channels together to avoid color fringes.
pub(crate) fn area_sample(src: &Image, size: SizeU32, x: u32, y: u32) -> [u8; 4] {
    let w = u64::from(src.bounds.size.width);
    let h = u64::from(src.bounds.size.height);
    let dx = u64::from(size.width);
    let dy = u64::from(size.height);
    let left = u64::from(x) * w;
    let top = u64::from(y) * h;
    let mut sum = [0.0; 4];
    for sy in top / dy..(top + h).div_ceil(dy) {
        let row = src.row(sy as u32);
        let wy = (top + h).min((sy + 1) * dy) - top.max(sy * dy);
        for sx in left / dx..(left + w).div_ceil(dx) {
            let wx = (left + w).min((sx + 1) * dx) - left.max(sx * dx);
            let weight = (wx * wy) as f64;
            let sample = row[sx as usize];
            for c in 0..4 {
                sum[c] += weight * f64::from(sample[c]);
            }
        }
    }
    sum.map(|v| (v / (w * h) as f64).round() as u8)
}

/// Horizontal cuts produce full-width bands from top to bottom. Vertical
/// cuts produce full-height bands from left to right. For equal splits, the
/// first bands receive one extra pixel each when division is uneven.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitMode {
    EqualHorizontal(u32),
    EqualVertical(u32),
    FixedTileHeight { height: u32, overlap: u32 },
    FixedTileWidth { width: u32, overlap: u32 },
}

impl SplitMode {
    pub(crate) fn regions(
        self,
        size: SizeU32,
    ) -> Result<impl ExactSizeIterator<Item = RectI32> + Clone, Error> {
        let horizontal = matches!(
            self,
            Self::EqualHorizontal(_) | Self::FixedTileHeight { .. }
        );
        let length = if horizontal { size.height } else { size.width };
        let (count, step, remainder, overlap) = match self {
            Self::EqualHorizontal(count) | Self::EqualVertical(count) => {
                if count == 0 || count > length {
                    return Err(Error::Geometry);
                }
                (count, length / count, length % count, 0)
            }
            Self::FixedTileHeight {
                height: tile,
                overlap,
            }
            | Self::FixedTileWidth {
                width: tile,
                overlap,
            } => {
                if overlap >= tile {
                    return Err(Error::Geometry);
                }
                let step = tile - overlap;
                // Stop as soon as a tile reaches the edge. A trailing tile
                // containing only the previous overlap would be redundant.
                let count = 1 + length.saturating_sub(tile).div_ceil(step);
                (count, step, 0, overlap)
            }
        };
        Ok((0..count).map(move |i| {
            // By construction every start is below length (at most i32::MAX).
            let start = i * step + i.min(remainder);
            let len = (step + overlap + u32::from(i < remainder)).min(length - start);
            if horizontal {
                rect(0, start as i32, size.width, len)
            } else {
                rect(start as i32, 0, len, size.height)
            }
        }))
    }
}

/// Return independent, tightly packed page-backed slices. To bound memory
/// amplification with large overlaps, at most 65,536 mappings and 2^28 total
/// pixels can be materialized. Use [`write_split_pngs`] for larger batches.
pub fn split_image(image: &Image, mode: SplitMode) -> Result<Vec<Image>, Error> {
    let areas = mode.regions(image.bounds.size)?;
    if areas.len() > MAX_EDGE as usize {
        return Err(Error::Geometry);
    }
    areas.clone().try_fold(MAX_PIXELS, |remaining, area| {
        remaining
            .checked_sub(u64::from(area.size.width) * u64::from(area.size.height))
            .ok_or(Error::Geometry)
    })?;
    areas
        .map(|area| {
            let bounds = rect(0, 0, area.size.width, area.size.height);
            let mut out = Image::new(bounds, false)?;
            for (dst, src) in out.rows_mut(bounds).zip(image.local_rows(area)) {
                dst.copy_from_slice(src);
            }
            Ok(out)
        })
        .collect()
}

/// Stream one clean PNG per slice directly from the source rows. The writer
/// factory receives a zero-based index and is called only after the preceding
/// PNG has finished. Returns the number written, stopping at the first error.
///
/// ```no_run
/// # use crisp_document::{Error, Image, SplitMode, write_split_pngs};
/// # fn save(image: &Image) -> Result<(), Error> {
/// write_split_pngs(image, SplitMode::EqualHorizontal(3), |i| {
///     std::fs::File::create(format!("slice-{i}.png"))
/// })?;
/// # Ok(())
/// # }
/// ```
pub fn write_split_pngs<W: Write>(
    image: &Image,
    mode: SplitMode,
    mut open: impl FnMut(usize) -> io::Result<W>,
) -> Result<usize, Error> {
    let areas = mode.regions(image.bounds.size)?;
    let count = areas.len();
    for (index, area) in areas.enumerate() {
        image.write_png_region(area, open(index)?)?;
    }
    Ok(count)
}
