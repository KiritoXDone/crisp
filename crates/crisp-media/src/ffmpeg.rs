//! Optional Linux software encoder. Never search PATH, open media URLs,
//! pass user paths to FFmpeg or initialize it in the resident process.
#![forbid(unsafe_code)]
mod matroska;

use crate::{AudioSpool, Error, ExportOptions, FrameSpool, Result, Timeline, TrimRange};
use crisp_core::SizeU32;
use std::{
    fs::File,
    io::{BufWriter, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    process::{Command, Stdio},
    sync::OnceLock,
};

const FFMPEG: &str = "/usr/bin/ffmpeg";

fn trusted() -> bool {
    ["/", "/usr", "/usr/bin", FFMPEG].iter().all(|&component| {
        std::fs::symlink_metadata(component).is_ok_and(|meta| {
            meta.uid() == 0
                && meta.mode() & 0o022 == 0
                && if component == FFMPEG {
                    meta.is_file() && meta.mode() & 0o001 != 0
                } else {
                    meta.is_dir()
                }
        })
    })
}

// Exercise the full encode + mux path once per mode, using only generated
// pixels and silence. Listing codecs alone misses unusable encoders.
fn probe(audio: bool, timing: Timing) -> Result<()> {
    let mut frames = FrameSpool::new(16, 16)?;
    frames.push(0, &[255; 16 * 16 * 4], 64)?;
    frames.set_end_ms(50)?;
    let mut clip = frames.trim(TrimRange {
        start_ms: 0,
        end_ms: 50,
    })?;
    let mut pcm = audio.then(AudioSpool::new).transpose()?;
    if let Some(track) = &pcm {
        track.file().set_len(AudioSpool::byte_offset(50)?)?;
    }
    encode(
        &mut clip,
        &crate::spool::scratch_file()?,
        ExportOptions::default(),
        pcm.as_mut(),
        timing,
    )
}

#[derive(Clone, Copy)]
enum Timing {
    FpsMode,
    Vsync,
}

// Probe only generated media. Never retry a user's export with different
// options, and keep the audio and video-only capability checks independent.
fn timing(audio: bool) -> Option<Timing> {
    static VIDEO: OnceLock<Option<Timing>> = OnceLock::new();
    static WITH_AUDIO: OnceLock<Option<Timing>> = OnceLock::new();
    if !trusted() {
        return None;
    }
    let mode = if audio { &WITH_AUDIO } else { &VIDEO };
    *mode.get_or_init(|| {
        [Timing::FpsMode, Timing::Vsync]
            .into_iter()
            .find(|&candidate| probe(audio, candidate).is_ok())
    })
}

pub(crate) fn audio_supported() -> bool {
    timing(true).is_some()
}

fn valid_size(size: SizeU32) -> bool {
    !size.is_empty()
        && size.width.is_multiple_of(2)
        && size.height.is_multiple_of(2)
        && size.width <= 16_384
        && size.height <= 16_384
        && size.width * size.height <= 8192 * 8192
}

/// External H.264 software encoder only. The hardware encoder probe remains
/// unavailable on Linux even when FFmpeg can encode this size.
pub fn linux_mp4_available(size: SizeU32) -> bool {
    valid_size(size) && timing(false).is_some()
}

/// Publish only a successful MP4, without replacing any existing destination.
pub fn export_linux_mp4(
    clip: &mut Timeline<'_>,
    path: &Path,
    options: ExportOptions<'_>,
    audio: Option<&mut AudioSpool>,
) -> Result<()> {
    let mode = valid_size(clip.size())
        .then(|| timing(audio.is_some()))
        .flatten()
        .ok_or_else(|| Error::Video("system FFmpeg encoder unavailable".into()))?;
    let destination = std::path::absolute(path)?;
    let dir = destination.parent().ok_or(Error::Geometry)?;
    let file = tempfile::NamedTempFile::new_in(dir)?;
    encode(clip, file.as_file(), options, audio, mode)?;
    file.persist_noclobber(destination)
        .map_err(|err| err.error)?;
    Ok(())
}

fn encode(
    clip: &mut Timeline<'_>,
    output: &File,
    options: ExportOptions<'_>,
    mut audio: Option<&mut AudioSpool>,
    timing: Timing,
) -> Result<()> {
    let mut command = Command::new(FFMPEG);
    command.env_clear().current_dir("/").args([
        "-nostdin",
        "-v",
        "error",
        "-xerror",
        "-abort_on",
        "empty_output_stream",
        "-protocol_whitelist",
        "pipe",
        "-f",
        "matroska",
        "-i",
        "pipe:0",
        "-map",
        "0:v:0",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-preset",
        "veryfast",
        "-tune",
        "zerolatency",
        "-threads:v",
        "2",
        "-enc_time_base:v",
        "1:1000",
        "-video_track_timescale",
        "1000",
    ]);
    match timing {
        Timing::FpsMode => command.args(["-fps_mode", "vfr"]),
        // FFmpeg 4.4 uses the nominal rate for the final MP4 packet. Match
        // the last retained delay, keeping the real millisecond PTS for VFR.
        Timing::Vsync => command
            .args(["-vsync", "vfr", "-r:v"])
            .arg(format!("1000/{}", clip.last_frame_duration_ms()?)),
    };
    if audio.is_some() {
        command.args(["-map", "0:a:0", "-c:a", "aac", "-b:a", "160k"]);
    }
    // A regular (seekable) private file is required for exact MP4 track
    // durations and AAC priming metadata. Never let -y see a user path.
    let mut child = command
        .args([
            "-protocol_whitelist",
            "file",
            "-f",
            "mp4",
            "-y",
            "/proc/self/fd/1",
        ])
        .stdin(Stdio::piped())
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()?;
    let send = (|| -> Result<()> {
        let mut pipe = BufWriter::new(child.stdin.take().expect("piped FFmpeg stdin"));
        let size = clip.size();
        matroska::start(&mut pipe, size, clip.duration_ms(), audio.is_some())?;
        clip.for_each(|mut frame| {
            options.render(&mut frame, size)?;
            matroska::frame(&mut pipe, &frame, audio.as_deref_mut())
        })?;
        pipe.flush()?;
        Ok(())
    })();
    if send.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    send?;
    if !status.success() || output.metadata()?.len() == 0 {
        return Err(Error::Video(format!("system FFmpeg exited with {status}")));
    }
    Ok(())
}
