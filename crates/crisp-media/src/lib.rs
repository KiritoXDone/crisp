//! Recording primitives for the disposable media worker. Pixels are straight-alpha
//! BGRA8 in physical coordinates. Timestamps are milliseconds on one recording clock.
#![forbid(unsafe_code)]

mod ink;
mod spool;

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
