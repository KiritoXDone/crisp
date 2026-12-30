#![forbid(unsafe_code)]
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use crisp_core::{Availability, SizeU32};

#[cfg(all(target_os = "macos", feature = "hardware-mp4"))]
use crate::macos as backend;
#[cfg(all(target_os = "windows", feature = "hardware-mp4"))]
use crate::windows as backend;
use crate::{Error, ExportOptions, Result, Timeline, validate_frame};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HardwareVideoEncoder {
    H264,
    Hevc,
}

/// Check the AAC encoder without opening a system-output device.
pub fn system_audio_encoding_available() -> bool {
    #[cfg(all(any(target_os = "macos", windows), feature = "hardware-mp4"))]
    return backend::audio_supported();
    #[cfg(all(target_os = "linux", feature = "linux-ffmpeg"))]
    return crate::ffmpeg::audio_supported();
    #[cfg(not(any(
        all(any(target_os = "macos", windows), feature = "hardware-mp4"),
        all(target_os = "linux", feature = "linux-ffmpeg")
    )))]
    return false;
}

impl HardwareVideoEncoder {
    /// Query hardware support for this codec and size without starting a writer.
    pub fn availability(self, size: SizeU32) -> Availability {
        if size.is_empty()
            || !size.width.is_multiple_of(2)
            || !size.height.is_multiple_of(2)
            || size.width.checked_mul(4).is_none()
            || !backend::supported(self, size)
        {
            return Availability::Unsupported;
        }
        Availability::Available
    }
}

/// Signed 16-bit interleaved PCM. The macOS writer encodes mono or stereo as AAC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

/// Audio uses an exact sample clock relative to video time zero. A stereo
/// frame contains two interleaved values but advances the clock by one.
#[derive(Clone, Copy, Debug)]
pub struct AudioSamples<'a> {
    pub start_frame: u64,
    pub interleaved: &'a [i16],
}

/// A single-producer MP4 recording. Submit video and optional audio in
/// playback order, interleaving tracks to avoid backpressure. Dropping the
/// session cancels it. Only a successful finish publishes the destination.
pub struct HardwareMp4Stream {
    // Drop the native writer before removing the staging directory.
    writer: backend::Stream,
    stage: tempfile::TempDir,
    destination: PathBuf,
    size: SizeU32,
    audio: Option<AudioFormat>,
    last_video_ms: Option<i64>,
    audio_end: u64,
}

impl HardwareMp4Stream {
    /// Start a live recording to a new file. The audio track must be declared
    /// before the first frame. Disabled or unsupported backends return
    /// [`Error::Unsupported`] without creating any file.
    pub fn new(
        path: &Path,
        size: SizeU32,
        codec: HardwareVideoEncoder,
        audio: Option<AudioFormat>,
    ) -> Result<Self> {
        Self::open(path, size, codec, audio, true)
    }

    fn open(
        path: &Path,
        size: SizeU32,
        codec: HardwareVideoEncoder,
        audio: Option<AudioFormat>,
        live: bool,
    ) -> Result<Self> {
        if codec.availability(size) != Availability::Available
            || audio.is_some_and(|f| {
                !matches!(f.channels, 1 | 2)
                    || !matches!(
                        f.sample_rate,
                        8000 | 11025 | 12000 | 16000 | 22050 | 24000 | 32000 | 44100 | 48000
                    )
            })
        {
            return Err(Error::Unsupported);
        }
        let destination = std::path::absolute(path)?;
        if destination.try_exists()? {
            return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists).into());
        }
        let parent = destination.parent().ok_or(Error::Unsupported)?;
        let mut staging = tempfile::Builder::new();
        staging.prefix(".crisp-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            staging.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let stage = staging.tempdir_in(parent)?;
        let writer =
            backend::Stream::new(&stage.path().join("movie.mp4"), size, codec, audio, live)?;
        Ok(Self {
            writer,
            stage,
            destination,
            size,
            audio,
            last_video_ms: None,
            audio_end: 0,
        })
    }

    /// Copy one top-down BGRA8 frame. Timestamps must increase strictly.
    pub fn push_video(&mut self, timestamp_ms: u64, bgra: &[u8], stride: u32) -> Result<()> {
        validate_frame(self.size.width, self.size.height, stride, bgra.len())?;
        let time = i64::try_from(timestamp_ms).map_err(|_| Error::FormatLimit)?;
        if self.last_video_ms.is_some_and(|last| time <= last) {
            return Err(Error::Timeline);
        }
        self.writer.push_video(time, bgra, stride)?;
        self.last_video_ms = Some(time);
        Ok(())
    }

    /// Copy a non-empty batch of complete, non-overlapping PCM sample frames.
    pub fn push_audio(&mut self, samples: AudioSamples<'_>) -> Result<()> {
        let channels = usize::from(self.audio.ok_or(Error::Unsupported)?.channels);
        let count = samples.interleaved.len();
        if count == 0 || !count.is_multiple_of(channels) || samples.start_frame < self.audio_end {
            return Err(Error::Timeline);
        }
        let end = samples
            .start_frame
            .checked_add((count / channels) as u64)
            .filter(|&n| n <= i64::MAX as u64)
            .ok_or(Error::FormatLimit)?;
        self.writer.push_audio(samples)?;
        self.audio_end = end;
        Ok(())
    }

    /// End the movie at this exclusive video timestamp and wait for finalization.
    pub fn finish(self, end_ms: u64) -> Result<()> {
        let end = i64::try_from(end_ms).map_err(|_| Error::FormatLimit)?;
        if self.last_video_ms.is_none_or(|last| last >= end) {
            return Err(Error::Timeline);
        }
        self.writer.finish(end)?;
        tempfile::TempPath::try_from_path(self.stage.path().join("movie.mp4"))?
            .persist_noclobber(self.destination)
            .map_err(|err| err.error)?;
        Ok(())
    }

    /// Stop immediately and discard any partially encoded data.
    pub fn cancel(self) {
        drop(self);
    }
}

/// Export an even-sized, opaque timeline as a video-only, hardware-encoded MP4.
pub fn export_mp4(
    clip: &mut Timeline<'_>,
    path: &Path,
    codec: HardwareVideoEncoder,
    options: ExportOptions<'_>,
) -> Result<()> {
    export_mp4_with_audio(clip, path, codec, options, None)
}

/// Private, seekable 48 kHz stereo s16le spool on the unpaused video clock.
/// Native capture streams use positioned writes. Missing intervals read as
/// silence, while a recording without any audio packets must fail.
pub struct AudioSpool(File);

impl AudioSpool {
    pub fn new() -> Result<Self> {
        Ok(Self(crate::spool::scratch_file()?))
    }

    pub fn file(&self) -> &File {
        &self.0
    }

    pub fn finish(&self, end_ms: u64) -> Result<()> {
        let bytes = self.0.metadata()?.len();
        if bytes == 0 || !bytes.is_multiple_of(4) || end_ms == 0 {
            return Err(Error::Video("no complete system audio samples".into()));
        }
        self.0.set_len(Self::byte_offset(end_ms)?)?;
        Ok(())
    }

    pub(super) fn byte_offset(t_ms: u64) -> Result<u64> {
        t_ms.checked_mul(48 * 4).ok_or(Error::FormatLimit)
    }

    fn push_chunk(&mut self, stream: &mut HardwareMp4Stream, end: u64) -> Result<()> {
        let start_frame = stream.audio_end;
        let len = (end - start_frame).min(1024) as usize * 4;
        let mut pcm = [0i16; 2 * 1024];
        let mut bytes = [0u8; 4 * 1024];
        self.0.read_exact(&mut bytes[..len])?;
        for (v, pair) in pcm.iter_mut().zip(bytes[..len].as_chunks::<2>().0) {
            *v = i16::from_le_bytes(*pair);
        }
        stream.push_audio(AudioSamples {
            start_frame,
            interleaved: &pcm[..len / 2],
        })
    }
}

/// Export a clipped video and its matching optional system audio. PCM is
/// streamed in small chunks between video frames to avoid writer backpressure.
pub fn export_mp4_with_audio(
    clip: &mut Timeline<'_>,
    path: &Path,
    codec: HardwareVideoEncoder,
    options: ExportOptions<'_>,
    mut audio: Option<&mut AudioSpool>,
) -> Result<()> {
    let size = clip.size();
    let format = audio.as_ref().map(|_| AudioFormat {
        sample_rate: 48_000,
        channels: 2,
    });
    let mut stream = HardwareMp4Stream::open(path, size, codec, format, false)?;
    #[cfg(all(target_os = "macos", feature = "hardware-mp4"))]
    let audio_end = AudioSpool::byte_offset(clip.duration_ms())? / 4;
    clip.for_each(|mut frame| {
        if let Some(track) = audio.as_mut() {
            // A trim snaps forward to the first retained frame. Rewind to its
            // original timestamp on every export, including after a failure.
            if frame.timestamp_ms == 0 {
                track.0.seek(SeekFrom::Start(AudioSpool::byte_offset(
                    frame.source_timestamp_ms,
                )?))?;
            }
            #[cfg(all(target_os = "macos", feature = "hardware-mp4"))]
            while stream.audio_end < audio_end
                && stream
                    .writer
                    .audio_first(stream.audio_end < frame.timestamp_ms * 48)?
            {
                track.push_chunk(&mut stream, audio_end)?;
                if stream.audio_end == audio_end {
                    stream.writer.finish_input(true);
                }
            }
        }
        options.render(&mut frame, size)?;
        stream.push_video(frame.timestamp_ms, frame.bgra, size.width * 4)?;
        #[cfg(not(all(target_os = "macos", feature = "hardware-mp4")))]
        if let Some(track) = audio.as_mut() {
            let end = AudioSpool::byte_offset(frame.timestamp_ms + frame.duration_ms)? / 4;
            while stream.audio_end < end {
                track.push_chunk(&mut stream, end)?;
            }
        }
        Ok(())
    })?;
    #[cfg(all(target_os = "macos", feature = "hardware-mp4"))]
    if let Some(track) = audio.as_mut()
        && stream.audio_end < audio_end
    {
        stream.writer.finish_input(false);
        while stream.audio_end < audio_end {
            track.push_chunk(&mut stream, audio_end)?;
        }
    }
    stream.finish(clip.duration_ms())
}

#[cfg(not(all(
    any(target_os = "macos", target_os = "windows"),
    feature = "hardware-mp4"
)))]
mod backend {
    use super::*;

    pub(super) fn supported(_: HardwareVideoEncoder, _: SizeU32) -> bool {
        false
    }

    pub(super) enum Stream {}

    impl Stream {
        pub(super) fn new(
            _: &Path,
            _: SizeU32,
            _: HardwareVideoEncoder,
            _: Option<AudioFormat>,
            _: bool,
        ) -> Result<Self> {
            Err(Error::Unsupported)
        }

        pub(super) fn push_video(&mut self, _: i64, _: &[u8], _: u32) -> Result<()> {
            match *self {}
        }

        pub(super) fn push_audio(&mut self, _: AudioSamples<'_>) -> Result<()> {
            match *self {}
        }

        pub(super) fn finish(self, _: i64) -> Result<()> {
            match self {}
        }
    }
}
