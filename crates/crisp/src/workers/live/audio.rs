//! Each active interval owns its own system-output stream. Drop it on pause
//! and restart on the same clock at resume so paused samples cannot leak.
use crisp_media::AudioSpool;
use std::{io, time::Duration};

pub(super) struct Recording {
    #[cfg(any(
        all(any(target_os = "macos", windows), feature = "hardware-mp4"),
        all(target_os = "linux", feature = "linux-ffmpeg")
    ))]
    segment: Option<crisp_platform::SystemAudioCapture>,
    #[cfg(test)]
    synthetic: Option<u64>,
    track: AudioSpool,
}

fn frames(time: Duration) -> io::Result<u64> {
    u64::try_from(time.as_nanos() * 48_000 / 1_000_000_000)
        .ok()
        .filter(|&v| v <= i64::MAX as u64 / 4)
        .ok_or(io::ErrorKind::InvalidInput.into())
}

impl Recording {
    pub fn start(display: u64) -> io::Result<Self> {
        let mut recording = Self {
            #[cfg(any(
                all(any(target_os = "macos", windows), feature = "hardware-mp4"),
                all(target_os = "linux", feature = "linux-ffmpeg")
            ))]
            segment: None,
            #[cfg(test)]
            synthetic: None,
            track: AudioSpool::new().map_err(io::Error::other)?,
        };
        recording.resume(display, Duration::ZERO)?;
        Ok(recording)
    }

    pub fn resume(&mut self, display: u64, time: Duration) -> io::Result<()> {
        let start = frames(time)?;
        #[cfg(test)]
        if display == 0 {
            self.synthetic = Some(start);
            return Ok(());
        }
        #[cfg(any(
            all(any(target_os = "macos", windows), feature = "hardware-mp4"),
            all(target_os = "linux", feature = "linux-ffmpeg")
        ))]
        {
            self.segment = Some(crisp_platform::SystemAudioCapture::start(
                display,
                self.track.file(),
                start,
            )?);
            Ok(())
        }
        #[cfg(not(any(
            all(any(target_os = "macos", windows), feature = "hardware-mp4"),
            all(target_os = "linux", feature = "linux-ffmpeg")
        )))]
        {
            let _ = (display, start);
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    pub fn check(&self) -> io::Result<()> {
        #[cfg(any(
            all(any(target_os = "macos", windows), feature = "hardware-mp4"),
            all(target_os = "linux", feature = "linux-ffmpeg")
        ))]
        if let Some(segment) = &self.segment {
            segment.check()?;
        }
        Ok(())
    }

    pub fn pause(&mut self, time: Duration) -> io::Result<()> {
        let end = frames(time)?;
        #[cfg(any(
            all(any(target_os = "macos", windows), feature = "hardware-mp4"),
            all(target_os = "linux", feature = "linux-ffmpeg")
        ))]
        if let Some(segment) = self.segment.take() {
            segment.finish()?;
        }
        #[cfg(test)]
        if let Some(start) = self.synthetic.take() {
            // Two channel markers let the decoder test distinguish the
            // intervals on either side of a pause without opening a device.
            use std::io::{Seek, SeekFrom, Write};
            let mut sink = self.track.file();
            sink.seek(SeekFrom::Start(start * 4))?;
            let mut sink = io::BufWriter::new(sink);
            for n in start..end {
                let sample: i16 = if n % 96 < 48 { 10_000 } else { -10_000 };
                let pair = if start == 0 { [sample, 0] } else { [0, sample] };
                for ch in pair {
                    sink.write_all(&ch.to_le_bytes())?;
                }
            }
            sink.flush()?;
        }
        let file = self.track.file();
        if file.metadata()?.len() > end * 4 {
            file.set_len(end * 4)?;
        }
        Ok(())
    }

    pub fn finish(mut self, duration_ms: u64) -> io::Result<AudioSpool> {
        self.pause(Duration::from_millis(duration_ms))?;
        self.track.finish(duration_ms).map_err(io::Error::other)?;
        Ok(self.track)
    }
}
