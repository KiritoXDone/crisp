//! A single disk-spooled animation export. No encoder lives in the agent.
use crate::image::Image;
use crisp_media::FrameSpool;
use std::{io, path::Path};

pub fn run(options: &[&str]) -> io::Result<()> {
    use crisp_ipc::{ErrorCode, Frame, Message};
    if !options.is_empty() {
        let ["apng", output, delay, frames @ ..] = options else {
            return Err(io::Error::other(
                "expected apng OUTPUT FRAME_MS INPUT.png ...",
            ));
        };
        return export(output, delay.parse().map_err(io::Error::other)?, frames);
    }
    let Some((mut channel, session, _)) = super::negotiate()? else {
        return Ok(());
    };
    let request = Frame::read(&mut channel)?;
    if request.session_id != session {
        return Err(io::ErrorKind::InvalidData.into());
    }
    match &request.message {
        Message::Shutdown | Message::MemoryPressure => Ok(()),
        Message::ExportApng {
            frame_ms,
            output,
            frames,
        } if request.request_id != 0 => {
            let paths: Vec<_> = frames.iter().map(String::as_str).collect();
            let reply = match export(output, *frame_ms, &paths) {
                Ok(()) => Message::Pong,
                Err(e) => {
                    eprintln!("APNG export failed: {e}");
                    Message::Error(ErrorCode::CaptureFailed)
                }
            };
            request.reply(reply).write(&mut channel)
        }
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn export(output: &str, delay: u16, paths: &[&str]) -> io::Result<()> {
    if paths.is_empty() || delay == 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let ms = u64::from(delay);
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
            .push(ms * index as u64, &image.pixels, image.size.width * 4)
            .map_err(io::Error::other)?;
    }
    let mut spool = spool.unwrap();
    spool
        .set_end_ms(ms * spool.frame_count())
        .map_err(io::Error::other)?;
    let output = std::path::absolute(output)?;
    let mut file =
        tempfile::NamedTempFile::new_in(output.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    crisp_media::export_apng(
        &mut spool.timeline().map_err(io::Error::other)?,
        &mut file,
        Default::default(),
    )
    .map_err(io::Error::other)?;
    file.persist_noclobber(output).map_err(|e| e.error)?;
    Ok(())
}
