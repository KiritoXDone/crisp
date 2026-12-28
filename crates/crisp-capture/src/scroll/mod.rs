mod align;
mod store;

use std::io::{self, Write};

use crate::BgraFrame;
pub use align::{Alignment, AlignmentError, Chrome};
use crisp_core::{PixelFormat, SizeU32};
use memmap2::MmapMut;
use store::Store;

#[derive(Debug, thiserror::Error)]
pub enum StitchError {
    #[error("viewport exceeds 16384 pixels per side or 60 MiB of packed BGRA")]
    ViewportTooLarge,
    #[error("viewport size changed")]
    SizeChanged,
    #[error("stitched height exceeds PNG limits")]
    TooTall,
    #[error("expected a valid row number and exactly width * 4 output bytes")]
    InvalidRow,
    #[error(transparent)]
    Alignment(#[from] AlignmentError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Png(#[from] png::EncodingError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StitchUpdate {
    Duplicate,
    /// Revisiting already covered content moves the viewport but adds no rows.
    Moved {
        alignment: Alignment,
        added_rows: u32,
    },
}

/// Exact, vertical, integer-pixel stitching for stable BGRA screen captures.
///
/// The first nonstationary pair defines the fixed bands. Show some changing
/// content up to the edges of the moving region on this pair. A match needs
/// at least 20% overlap (minimum 16 rows) and detail in three of four bands.
/// Animation, changes of chrome and ambiguous/repetitive matches can fail;
/// retry from the last accepted viewport with a smaller scroll step.
///
/// One page-backed previous viewport, small thumbnails and streaming buffers
/// are resident. Pixels and both strip indexes live in private temporary files.
pub struct ScrollStitcher {
    viewport: SizeU32,
    previous: MmapMut,
    fixed: Option<Chrome>,
    store: Store,
    // Signed viewport displacement relative to the first frame, not output y.
    position: i64,
}

fn copy_frame(frame: BgraFrame<'_>, dest: &mut [u8]) {
    for (y, row) in dest
        .chunks_exact_mut(frame.size().width as usize * 4)
        .enumerate()
    {
        row.copy_from_slice(frame.row(y as u32));
    }
}

impl ScrollStitcher {
    pub fn new(first: BgraFrame<'_>) -> Result<Self, StitchError> {
        let viewport = first.size();
        let len = viewport
            .byte_len(PixelFormat::Bgra8)
            .filter(|&n| n <= 60 * 1024 * 1024 && viewport.width.max(viewport.height) <= 16384)
            .ok_or(StitchError::ViewportTooLarge)?;
        let mut previous = MmapMut::map_anon(len)?;
        copy_frame(first, &mut previous);
        Ok(Self {
            viewport,
            store: Store::new(&previous)?,
            previous,
            fixed: None,
            position: 0,
        })
    }

    pub fn chrome(&self) -> Option<Chrome> {
        self.fixed
    }

    /// Before the first movement this is the uncropped viewport size.
    pub fn size(&self) -> SizeU32 {
        SizeU32 {
            width: self.fixed.unwrap_or_default().width(self.viewport),
            height: self.viewport.height + self.store.above() + self.store.below(),
        }
    }

    /// On error the previous viewport and all committed rows remain readable.
    pub fn push(&mut self, frame: BgraFrame<'_>) -> Result<StitchUpdate, StitchError> {
        if frame.size() != self.viewport {
            return Err(StitchError::SizeChanged);
        }
        let previous = BgraFrame::new(
            self.viewport,
            self.viewport.width as usize * 4,
            &self.previous,
        )
        .expect("packed viewport");
        let Some((crop, alignment)) = align::align(previous, frame, self.fixed)? else {
            return Ok(StitchUpdate::Duplicate);
        };
        let dy = alignment.displacement;
        let position = self.position + i64::from(dy);
        let added_rows = (position - i64::from(self.store.below()))
            .max(-position - i64::from(self.store.above()))
            .max(0) as u32;
        if self.size().height + added_rows > i32::MAX as u32 {
            return Err(StitchError::TooTall);
        }

        // Newly exposed rows can partly revisit the canvas on a direction
        // change. Validate those too before appending anything.
        let bottom = self.viewport.height - crop.bottom;
        let (revisited, novel) = if dy > 0 {
            (
                bottom - dy.unsigned_abs()..bottom - added_rows,
                bottom - added_rows..bottom,
            )
        } else {
            (
                crop.top + added_rows..crop.top + dy.unsigned_abs(),
                crop.top..crop.top + added_rows,
            )
        };
        if !revisited.is_empty() {
            let mut row = vec![0; crop.width(self.viewport) as usize * 4];
            for y in revisited {
                let output_y = (i64::from(self.store.above()) + position + i64::from(y)) as u32;
                self.store.read(self.viewport, crop, output_y, &mut row)?;
                if row != crop.row(frame, y) {
                    return Err(AlignmentError::RevisitMismatch.into());
                }
            }
        }
        if added_rows != 0 {
            self.store.append(frame, crop, novel, dy < 0)?;
        }
        self.position = position;
        self.fixed = Some(crop);
        copy_frame(frame, &mut self.previous);
        Ok(StitchUpdate::Moved {
            alignment,
            added_rows,
        })
    }

    /// Read one packed BGRA row without materializing the image.
    pub fn read_row(&mut self, y: u32, row: &mut [u8]) -> Result<(), StitchError> {
        let size = self.size();
        if row.len() != size.width as usize * 4 || y >= size.height {
            return Err(StitchError::InvalidRow);
        }
        self.store
            .read(self.viewport, self.fixed.unwrap_or_default(), y, row)?;
        Ok(())
    }

    /// Stream straight-alpha RGBA8 to a writer with bounded encoder state.
    pub fn write_png(&mut self, output: impl Write) -> Result<(), StitchError> {
        let size = self.size();
        let mut encoder = png::Encoder::new(output, size.width, size.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fastest);
        let mut writer = encoder.write_header()?;
        let mut stream = writer.stream_writer()?;
        let mut row = vec![0; size.width as usize * 4];
        for y in 0..size.height {
            self.read_row(y, &mut row)?;
            for pixel in row.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            stream.write_all(&row)?;
        }
        stream.finish()?;
        writer.finish()?;
        Ok(())
    }
}
