use super::absolute;
use crisp_ipc::{Message, RecordFormat};
use std::io;

fn format(name: &str) -> io::Result<RecordFormat> {
    Ok(match name {
        "gif" => RecordFormat::Gif,
        "apng" => RecordFormat::Apng,
        "webp" => RecordFormat::Webp,
        "h264" | "mp4" => RecordFormat::Mp4H264,
        "hevc" => RecordFormat::Mp4Hevc,
        _ => return Err(io::Error::other("expected gif, apng, webp, h264 or hevc")),
    })
}

fn trim(args: &[&str]) -> io::Result<(Option<u64>, Option<u64>)> {
    let time = |s: &str| {
        if s == "-" {
            Ok(None)
        } else {
            s.parse().map(Some).map_err(io::Error::other)
        }
    };
    match args {
        [] => Ok((None, None)),
        ["--trim", start, end] => Ok((time(start)?, time(end)?)),
        _ => Err(io::Error::other("expected --trim START_MS END_MS")),
    }
}

pub fn export(args: &[&str]) -> io::Result<Message> {
    let [name, output, delay, rest @ ..] = args else {
        return Err(io::Error::other(crate::USAGE));
    };
    let (files, range) = match rest {
        ["--trim", _, _, files @ ..] => (files, &rest[..3]),
        [files @ .., "--trim", _, _] => (files, &rest[files.len()..]),
        _ => (rest, &[][..]),
    };
    let (trim_start_ms, trim_end_ms) = trim(range)?;
    Ok(Message::ExportMedia {
        format: format(name)?,
        output: absolute(output)?,
        frame_ms: delay.parse().map_err(io::Error::other)?,
        frames: files
            .iter()
            .map(|p| absolute(p))
            .collect::<io::Result<_>>()?,
        trim_start_ms,
        trim_end_ms,
    })
}

pub fn live(args: &[&str]) -> io::Result<Message> {
    let region = |x: &str, y: &str, w: &str, h: &str| -> io::Result<_> {
        Ok(crisp_core::RectI32 {
            origin: crisp_core::PointI32 {
                x: x.parse().map_err(io::Error::other)?,
                y: y.parse().map_err(io::Error::other)?,
            },
            size: crisp_core::SizeU32 {
                width: w.parse().map_err(io::Error::other)?,
                height: h.parse().map_err(io::Error::other)?,
            },
        })
    };
    Ok(match args {
        ["scroll"] | ["scroll", "select"] => Message::CaptureSelectScroll,
        ["record"] | ["record", "select"] => Message::CaptureSelectRecord,
        ["scroll", "start", x, y, w, h] | ["scroll", "start", x, y, w, h, "--auto"] => {
            Message::ScrollCaptureStart {
                region: region(x, y, w, h)?,
                auto_scroll: args.len() == 7,
            }
        }
        ["scroll", "stop"] => Message::ScrollCaptureStop,
        ["scroll", "status"] => Message::ScrollCaptureStatus {
            frames: 0,
            height: 0,
            active: false,
            output_path: None,
        },
        ["record", "start", name, output, fps, x, y, w, h] => Message::RecordStart {
            format: format(name)?,
            output_path: absolute(output)?,
            fps: fps.parse().map_err(io::Error::other)?,
            region: region(x, y, w, h)?,
        },
        ["record", "stop", rest @ ..] => {
            let (trim_start_ms, trim_end_ms) = trim(rest)?;
            Message::RecordStop {
                trim_start_ms,
                trim_end_ms,
            }
        }
        ["record", "status"] => Message::RecordStatus {
            frames: 0,
            duration_ms: 0,
            active: false,
            output_path: None,
        },
        _ => return Err(io::Error::other(crate::USAGE)),
    })
}
