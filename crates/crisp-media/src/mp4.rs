#![forbid(unsafe_code)]
use std::path::Path;

use crisp_core::{Availability, SizeU32};

use crate::{Error, ExportOptions, Result, Timeline};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardwareVideoEncoder {
    H264,
    Hevc,
}

impl HardwareVideoEncoder {
    /// Query hardware support for this codec and size without starting a writer.
    pub fn availability(self, size: SizeU32) -> Availability {
        if size.is_empty() || !size.width.is_multiple_of(2) || !size.height.is_multiple_of(2) {
            return Availability::Unsupported;
        }
        #[cfg(all(target_os = "macos", feature = "hardware-mp4"))]
        if crate::macos::supported(self, size) {
            return Availability::Available;
        }
        Availability::Unsupported
    }
}

/// Write a video-only MP4 to a new file with the macOS `hardware-mp4` feature. Hardware acceleration is required.
/// Use even-sized opaque frames. Calls block until the file is finalized.
pub fn export_mp4(
    clip: &mut Timeline<'_>,
    path: &Path,
    codec: HardwareVideoEncoder,
    options: ExportOptions<'_>,
) -> Result<()> {
    if codec.availability(clip.size()) != Availability::Available {
        return Err(Error::Unsupported);
    }
    #[cfg(all(target_os = "macos", feature = "hardware-mp4"))]
    return crate::macos::encode(clip, path, codec, options);
    #[cfg(not(all(target_os = "macos", feature = "hardware-mp4")))]
    {
        let _ = (path, options);
        Err(Error::Unsupported)
    }
}
