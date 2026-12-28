//! Synchronous frame acquisition. Callers own the stream's storage and timing.
use super::*;

/// A stateless frame source. Reuse a page-backed destination (or a bounded
/// ring of them) across calls. No capture handles or pixels survive a call.
#[derive(Debug, Clone, Copy, Default)]
pub struct RegionFrameCapturer;

impl RegionFrameCapturer {
    pub const fn new() -> Self {
        Self
    }

    /// Capture a nonempty rectangle in physical **desktop** pixels, with the
    /// display's SDR encoding. Supply at least height * stride bytes, including
    /// four-byte-aligned row padding. Padding and trailing bytes are untouched.
    pub fn capture_region(
        &self,
        display: &DisplayInfo,
        region: RectI32,
        dest: &mut [u8],
        dest_stride: u32,
    ) -> Result<(), CaptureError> {
        let bpp = PixelFormat::Bgra8.bytes_per_pixel();
        if display.bounds.intersection(region) != Some(region)
            || !dest_stride.is_multiple_of(bpp)
            || region
                .size
                .width
                .checked_mul(bpp)
                .is_none_or(|row| row > dest_stride)
            || u64::from(dest_stride) * u64::from(region.size.height) > dest.len() as u64
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid BGRA capture region or destination",
            )
            .into());
        }
        let source = backend::source(display)?;
        source.read(region, dest, dest_stride)
    }
}

#[cfg(target_os = "linux")]
use crate::linux as backend;
#[cfg(target_os = "macos")]
use crate::macos as backend;
#[cfg(windows)]
use crate::windows as backend;

/// Acquire directly into the IPC mapping. A failed read drops the mapping
/// before any descriptor or handle can be shared.
pub(super) fn snapshot(
    display: &DisplayInfo,
    generation: Generation,
) -> Result<Snapshot, CaptureError> {
    let source = backend::source(display)?;
    let desc = display.descriptor(generation)?;
    let mut result = Ok(());
    let snapshot = Snapshot::create(desc, |pixels| {
        result = source.read(display.bounds, pixels, desc.stride);
    })?;
    result?;
    Ok(snapshot)
}
