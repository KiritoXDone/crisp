#![forbid(unsafe_code)]

use crate::Availability;
use serde::{Deserialize, Serialize};
use std::io;

/// Borrowed BGRA8 rows, including any padding at the end of each row.
/// Serde carries only the layout. Reattach the mapped pixels and validate
/// after deserialization. Pixel buffers must never enter control messages.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct BgraImageRef<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    #[serde(skip)]
    pub pixels: &'a [u8],
}

impl<'a> BgraImageRef<'a> {
    pub fn new(width: u32, height: u32, stride: u32, pixels: &'a [u8]) -> io::Result<Self> {
        let image = Self {
            width,
            height,
            stride,
            pixels,
        };
        image.validate()?;
        Ok(image)
    }

    /// Visible rows of a validated image, excluding padding and trailing data.
    pub(crate) fn rows(self) -> impl Iterator<Item = &'a [u8]> {
        self.pixels
            .chunks_exact(self.stride as usize)
            .take(self.height as usize)
            .map(move |row| &row[..(self.width * 4) as usize])
    }

    pub fn validate(&self) -> io::Result<()> {
        if self.width == 0
            || self.height == 0
            || self
                .width
                .checked_mul(4)
                .is_none_or(|row| row > self.stride)
            || (self.height as usize)
                .checked_mul(self.stride as usize)
                .is_none_or(|len| len > self.pixels.len())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid BGRA dimensions, stride or mapping length",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OcrSpan {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub confidence: f32,
}

impl OcrSpan {
    pub(crate) fn is_usable(&self) -> bool {
        self.x >= 0.0
            && self.y >= 0.0
            && self.w > 0.0
            && self.h > 0.0
            && self.x + self.w <= 1.0
            && self.y + self.h <= 1.0
            && !self.text.trim().is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisionCapabilities {
    pub ocr: Availability,
    pub barcode: Availability,
    pub pii_redaction: Availability,
    pub table_extract: Availability,
}

pub fn capabilities() -> VisionCapabilities {
    use Availability::Available;
    #[cfg(not(target_os = "macos"))]
    use Availability::Unsupported;
    #[cfg(target_os = "macos")]
    let (ocr, barcode) = (Available, Available);
    #[cfg(not(target_os = "macos"))]
    let (ocr, barcode) = {
        let pack = crate::OcrPackProvider::discover()
            .and_then(|p| p.manifest())
            .ok();
        let ocr = if crate::windows_ocr_availability() == Available
            || pack.as_ref().is_some_and(|p| !p.languages.is_empty())
        {
            Available
        } else {
            Unsupported
        };
        let barcode = if pack.is_some_and(|p| p.barcodes) {
            Available
        } else {
            Unsupported
        };
        (ocr, barcode)
    };
    VisionCapabilities {
        ocr,
        barcode,
        pii_redaction: Available,
        table_extract: Available,
    }
}
