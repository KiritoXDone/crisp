//! One frame sequence or live recording per worker. The same LZ4 spool
//! supports time-domain trim before any quantization or encoding.
use crate::image::Image;
use crisp_ipc::{Frame, Message, RecordFormat as Format};
use crisp_media::{self as media, FrameSpool, HardwareVideoEncoder as Codec, TrimRange};
use std::{io, path::Path};

pub fn run(options: &[&str]) -> io::Result<()> {
    if !options.is_empty() {
        let message = crate::cli::media::export(options)?;
        Frame {
            request_id: 1,
            session_id: crisp_core::SessionId(0),
            message: message.clone(),
        }
        .write(io::sink())?;
        return sequence(&message);
    }
    super::live::run()
}

pub fn sequence(request: &Message) -> io::Result<()> {
    let (output, delay, paths, format, start, end) = match request {
        Message::ExportApng {
            output,
            frame_ms,
            frames,
        } => (output, *frame_ms, frames, Format::Apng, None, None),
        Message::ExportMedia {
            output,
            frame_ms,
            frames,
            format,
            trim_start_ms,
            trim_end_ms,
        } => (
            output,
            *frame_ms,
            frames,
            *format,
            *trim_start_ms,
            *trim_end_ms,
        ),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let mut spool = None;
    for (index, path) in paths.iter().enumerate() {
        let image = Image::open(Path::new(path))?;
        if spool.is_none() {
            spool = Some(
                FrameSpool::new(image.size.width, image.size.height).map_err(io::Error::other)?,
            );
        }
        let frames = spool.as_mut().unwrap();
        if image.size != frames.size() {
            return Err(io::Error::other("inconsistent frame dimensions"));
        }
        frames
            .push(
                u64::from(delay) * index as u64,
                &image.pixels,
                image.size.width * 4,
            )
            .map_err(io::Error::other)?;
    }
    let mut spool = spool.ok_or(io::ErrorKind::InvalidInput)?;
    spool
        .set_end_ms(u64::from(delay) * spool.frame_count())
        .map_err(io::Error::other)?;
    save(&mut spool, None, output, format, start, end)
}

fn codec(format: Format) -> Option<Codec> {
    match format {
        Format::Mp4H264 => Some(Codec::H264),
        Format::Mp4Hevc => Some(Codec::Hevc),
        _ => None,
    }
}

pub(crate) fn mp4_available(format: Format, size: crisp_core::SizeU32) -> bool {
    #[cfg(all(target_os = "linux", feature = "linux-ffmpeg"))]
    if format == Format::Mp4H264 {
        return media::linux_mp4_available(size);
    }
    codec(format)
        .is_some_and(|codec| codec.availability(size) == crisp_core::Availability::Available)
}

pub fn save(
    spool: &mut FrameSpool,
    audio: Option<&mut media::AudioSpool>,
    output: &str,
    format: Format,
    start: Option<u64>,
    end: Option<u64>,
) -> io::Result<()> {
    if audio.is_some() && !format.is_mp4() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let range = TrimRange {
        start_ms: start.unwrap_or(0),
        end_ms: end.unwrap_or_else(|| spool.duration_ms()),
    };
    let mut clip = spool.trim(range).map_err(io::Error::other)?;
    let opts = Default::default();
    let output = std::path::absolute(output)?;
    let parent = output.parent().ok_or(io::ErrorKind::InvalidInput)?;
    #[cfg(all(target_os = "linux", feature = "linux-ffmpeg"))]
    if format == Format::Mp4H264 {
        return media::export_linux_mp4(&mut clip, &output, opts, audio).map_err(io::Error::other);
    }
    if let Some(codec) = codec(format) {
        if codec.availability(clip.size()) != crisp_core::Availability::Available {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let stage = tempfile::tempdir_in(parent)?;
        let path = stage.path().join("clip.mp4");
        media::export_mp4_with_audio(&mut clip, &path, codec, opts, audio)
            .map_err(io::Error::other)?;
        return std::fs::hard_link(path, output);
    }
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    match format {
        Format::Apng => media::export_apng(&mut clip, &mut tmp, opts),
        Format::Gif => media::export_gif(&mut clip, &mut tmp, opts),
        Format::Webp => media::export_webp(&mut clip, &mut tmp, opts),
        _ => unreachable!(),
    }
    .map_err(io::Error::other)?;
    tmp.persist_noclobber(output).map_err(|e| e.error)?;
    Ok(())
}

pub fn export_preview(
    spool: &mut FrameSpool,
    audio: Option<&mut media::AudioSpool>,
    default: &str,
    original: Format,
    request: &crisp_ipc::RecordPreviewExportDto,
) -> io::Result<(u32, u64, String)> {
    use crisp_ipc::CaptureCommitAction as Action;
    let range = TrimRange {
        start_ms: request.trim_start_ms,
        end_ms: request.trim_end_ms,
    };
    if range.start_ms >= range.end_ms || range.end_ms > spool.duration_ms() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let clip = spool.trim(range).map_err(|_| io::ErrorKind::InvalidInput)?;
    let count = clip.frame_count() as u32;
    let duration = clip.duration_ms();
    let target = match &request.action {
        Action::SavePng(path) => path.as_ref(),
        Action::CopyPath | Action::Pin => None,
        _ => return Err(io::ErrorKind::Unsupported.into()),
    };
    let path = match request.output_path.as_ref().or(target) {
        Some(path) => path.clone(),
        None if request.format == original => default.to_owned(),
        None => Path::new(default)
            .with_extension(crate::record_extension(request.format))
            .to_string_lossy()
            .into_owned(),
    };
    save(
        spool,
        audio,
        &path,
        request.format,
        Some(range.start_ms),
        Some(range.end_ms),
    )?;
    Ok((count, duration, path))
}
