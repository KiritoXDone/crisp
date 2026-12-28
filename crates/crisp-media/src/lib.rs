//! Recording primitives for the disposable media worker. Pixels are straight-alpha
//! BGRA8 in physical coordinates. Timestamps are milliseconds on one recording clock.
//!
//! ```
//! use crisp_media::{FrameSpool, TrimRange, export_apng};
//! # fn main() -> Result<(), crisp_media::Error> {
//! let mut spool = FrameSpool::new(2, 1)?;
//! spool.push(0, &[0, 0, 255, 255, 0, 255, 0, 255], 8)?;
//! spool.push(40, &[255; 8], 8)?;
//! let mut clip = spool.trim(TrimRange { start_ms: 0, end_ms: 60 })?;
//! export_apng(&mut clip, std::io::sink(), Default::default())?;
//! # Ok(()) }
//! ```
#![forbid(unsafe_code)]

mod export;
mod ink;
mod spool;

pub use export::*;
pub use ink::*;
pub use spool::*;

pub const NAME: &str = "media";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid BGRA8 dimensions, stride or buffer length")]
    Geometry,
    #[error("invalid frame timestamp, index or empty time range")]
    Timeline,
    #[error("invalid frame index or compressed data")]
    Corrupt,
    #[error("animation exceeds the format's size or timing limits")]
    FormatLimit,
    #[error("invalid live ink geometry")]
    Ink,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Png(#[from] png::EncodingError),
    #[error(transparent)]
    Gif(#[from] gif::EncodingError),
    #[error(transparent)]
    WebP(#[from] image_webp::EncodingError),
}

type Result<T> = std::result::Result<T, Error>;

fn validate_frame(width: u32, height: u32, stride: u32, len: usize) -> Result<()> {
    let row = width.checked_mul(4).ok_or(Error::Geometry)?;
    if row == 0
        || height == 0
        || stride < row
        || u64::from(height - 1) * u64::from(stride) + u64::from(row) > len as u64
    {
        return Err(Error::Geometry);
    }
    Ok(())
}
