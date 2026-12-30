//! A recording segment owns a ScreenCaptureKit system-output stream. Dropping
//! the segment on pause/cancel detaches its writer before the spool is reused.
use std::{ffi::c_void, fs::File, io, os::fd::AsRawFd, ptr::NonNull};

unsafe extern "C" {
    fn crisp_audio_start(display: u32, fd: i32, first: u64, session: *mut *mut c_void) -> i32;
    fn crisp_audio_stop(session: *mut c_void) -> bool;
    fn crisp_audio_failed(session: *mut c_void) -> bool;
}

pub struct SystemAudioCapture(NonNull<c_void>);

impl SystemAudioCapture {
    /// Write 48 kHz stereo interleaved signed little-endian PCM to an anonymous
    /// spool. The native stream duplicates the descriptor and owns its copy.
    pub fn start(display: u64, output: &File, first_frame: u64) -> io::Result<Self> {
        let display = u32::try_from(display).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut raw = std::ptr::null_mut();
        // SAFETY: The out pointer is exclusively writable for this call, the
        // file is open and no Rust reference is retained after returning.
        match unsafe { crisp_audio_start(display, output.as_raw_fd(), first_frame, &mut raw) } {
            0 => NonNull::new(raw)
                .map(Self)
                .ok_or(io::ErrorKind::InvalidData.into()),
            -1 => Err(io::ErrorKind::PermissionDenied.into()),
            -2 => Err(io::ErrorKind::TimedOut.into()),
            _ => Err(io::Error::other("unable to start system audio capture")),
        }
    }

    pub fn check(&self) -> io::Result<()> {
        // SAFETY: We hold the retained session until finish or Drop.
        if unsafe { crisp_audio_failed(self.0.as_ptr()) } {
            return Err(io::Error::other("system audio capture interrupted"));
        }
        Ok(())
    }

    pub fn finish(self) -> io::Result<()> {
        let session = self.0;
        std::mem::forget(self);
        // SAFETY: Transfer the sole retained session back exactly once. The
        // native stop operation drains all writes before returning.
        if unsafe { crisp_audio_stop(session.as_ptr()) } {
            Ok(())
        } else {
            Err(io::Error::other("system audio capture failed"))
        }
    }
}

impl Drop for SystemAudioCapture {
    fn drop(&mut self) {
        // SAFETY: A session consumed by finish never runs Drop.
        unsafe { crisp_audio_stop(self.0.as_ptr()) };
    }
}

#[test]
fn core_media_packets_keep_stereo_channels_and_resume_time() -> io::Result<()> {
    use std::process::Command;

    let root = tempfile::tempdir()?;
    let fixture = root.path().join("audio_packets");
    let built = Command::new("clang")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-fobjc-arc",
            "-fblocks",
            "-framework",
            "ScreenCaptureKit",
            "-framework",
            "CoreMedia",
            "-framework",
            "Foundation",
            "tests/audio_packets.m",
            "-o",
        ])
        .arg(&fixture)
        .status()?;
    assert!(built.success());
    assert!(Command::new(fixture).status()?.success());
    Ok(())
}
