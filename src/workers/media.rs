//! A single disk-spooled animation export. No encoder lives in the agent.
use crate::image::Image;
use crisp_media::FrameSpool;
use std::{io, path::Path};

pub fn run(options: &[&str]) -> io::Result<()> {
    if options.is_empty() {
        return Ok(());
    }
    let ["apng", output, delay, first, rest @ ..] = options else {
        return Err(io::Error::other(
            "expected apng OUTPUT FRAME_MS INPUT.png ...",
        ));
    };
    let ms = delay.parse::<u64>().map_err(io::Error::other)?;
    if ms == 0 || ms > u16::MAX.into() {
        return Err(io::Error::other("invalid frame duration"));
    }
    let mut spool = None;
    for (index, path) in std::iter::once(first).chain(rest).enumerate() {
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
