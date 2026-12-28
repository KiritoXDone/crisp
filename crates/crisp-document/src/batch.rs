//! Scale already flattened images, one mapping at a time.

use std::io::{self, Write};

use crisp_core::SizeU32;

use crate::{
    Error, Image,
    collage::{area_sample, scaled},
    damage::rect,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BatchScale {
    #[default]
    Original,
    /// Positive limit on the longest edge. Smaller images are never enlarged.
    MaxDimension(u32),
    /// Percentage of each original dimension, from 1 through 100.
    Percent(u8),
}

impl BatchScale {
    fn size(self, src: SizeU32) -> Result<SizeU32, Error> {
        let longest = src.width.max(src.height);
        let (num, den) = match self {
            Self::Original => return Ok(src),
            Self::MaxDimension(limit) if limit > 0 => (limit.min(longest), longest),
            Self::Percent(p @ 1..=100) => (u32::from(p), 100),
            _ => return Err(Error::Geometry),
        };
        let edge = |n| scaled(n, num, den).max(1);
        Ok(SizeU32 {
            width: edge(src.width),
            height: edge(src.height),
        })
    }
}

/// Return an independent, tightly packed, origin-zero image. Each edge rounds
/// to the nearest pixel (at least one). Area sampling preserves premultiplied
/// alpha, including at fractional source boundaries.
pub fn scale_image(image: &Image, scale: BatchScale) -> Result<Image, Error> {
    resize(image, scale.size(image.bounds.size)?)
}

fn resize(image: &Image, size: SizeU32) -> Result<Image, Error> {
    let bounds = rect(0, 0, size.width, size.height);
    let mut out = Image::new(bounds, false)?;
    for (y, row) in out.rows_mut(bounds).enumerate() {
        if size == image.bounds.size {
            row.copy_from_slice(image.row(y as u32));
        } else {
            for (x, pixel) in row.iter_mut().enumerate() {
                *pixel = area_sample(image, size, x as u32, y as u32);
            }
        }
    }
    Ok(out)
}

/// Write a metadata-free PNG for each flattened image, in order. Pass
/// [`crate::SecureExport::image`] for annotated sources. The zero-based writer
/// factory runs only after the previous PNG finishes. Stop on the first error.
pub fn export_batch_pngs<W: Write>(
    images: &[&Image],
    scale: BatchScale,
    mut open: impl FnMut(usize) -> io::Result<W>,
) -> Result<usize, Error> {
    if images.is_empty() {
        return Err(Error::Geometry);
    }
    for (index, &image) in images.iter().enumerate() {
        let size = scale.size(image.bounds.size)?;
        if size == image.bounds.size {
            image.write_png(open(index)?)?;
        } else {
            resize(image, size)?.write_png(open(index)?)?;
        }
    }
    Ok(images.len())
}
