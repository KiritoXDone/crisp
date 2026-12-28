//! Synthetic source shared by the Phase 0 handoff probe and its verifier.
//! Only a single scanline lives outside the page-backed capture.
use crate::{SnapshotDesc, invalid};
use crisp_core::{ColorSpaceRef, Generation, PixelFormat, PointI32, Rational, SnapshotId};
use std::io;

const WIDTH: u32 = 5120;
const HEIGHT: u32 = 2880;
const STRIDE: usize = WIDTH as usize * 4;

pub fn descriptor(generation: Generation) -> SnapshotDesc {
    SnapshotDesc {
        id: SnapshotId(generation.0),
        generation,
        width: WIDTH,
        height: HEIGHT,
        stride: STRIDE as u32,
        byte_len: STRIDE as u64 * HEIGHT as u64,
        format: PixelFormat::Bgra8,
        color_space: ColorSpaceRef::Srgb,
        physical_origin: PointI32::default(),
        scale: Rational::ONE,
        handle_slot: 0,
    }
}

fn scanline(generation: Generation) -> [u8; STRIDE] {
    let mut row = [0; STRIDE];
    for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        pixel.copy_from_slice(&[x as u8, (x >> 8) as u8, generation.0 as u8, 255]);
    }
    row[..8].copy_from_slice(&generation.0.to_le_bytes());
    row
}

fn mark(row: &mut [u8], y: usize) {
    row[STRIDE - 4..].copy_from_slice(&(y as u32).to_le_bytes());
}

pub fn paint(generation: Generation, pixels: &mut [u8]) {
    let mut row = scanline(generation);
    for (y, dest) in pixels.as_chunks_mut::<STRIDE>().0.iter_mut().enumerate() {
        mark(&mut row, y);
        dest.copy_from_slice(&row);
    }
}

/// Check the generation and last scanline before acknowledging the mapping.
pub fn check_bounds(desc: &SnapshotDesc, pixels: &[u8]) -> io::Result<()> {
    if *desc != descriptor(desc.generation)
        || pixels.len() != desc.validate()?
        || pixels[..8] != desc.generation.0.to_le_bytes()
        || pixels[pixels.len() - 4..] != (HEIGHT - 1).to_le_bytes()
    {
        return Err(invalid("wrong 5K probe backing or generation"));
    }
    Ok(())
}

/// Simulate consuming the image after mapping. Release only after comparing
/// every byte, so the client can distinguish mapping from a successful probe.
pub fn verify(desc: &SnapshotDesc, pixels: &[u8]) -> io::Result<()> {
    check_bounds(desc, pixels)?;
    let mut row = scanline(desc.generation);
    for (y, actual) in pixels.as_chunks::<STRIDE>().0.iter().enumerate() {
        mark(&mut row, y);
        if actual != &row {
            return Err(invalid("5K probe pixel mismatch"));
        }
    }
    Ok(())
}
