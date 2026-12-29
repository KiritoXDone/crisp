//! Bounded static PNG input for thumbnails, collages and presentation slides.
use crisp_core::{PixelFormat, SizeU32};
use memmap2::MmapMut;
use std::{
    fs::File,
    io::{self, BufReader},
    path::Path,
};

pub(crate) fn rgba(path: &Path, budget: usize) -> io::Result<(SizeU32, MmapMut)> {
    if !path.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    decode(File::open(path)?, budget, u32::MAX)
}

pub(crate) fn load_thumbnail(path: &str) -> Option<cpui::Bitmap> {
    // Reject devices, pipes and symlinks before open, then validate the opened file.
    const LIMIT: u64 = 4 << 20;
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let (size, rgba) = decode(file, LIMIT as usize, 1024).ok()?;
    cpui::Bitmap::from_rgba(size.width, size.height, &rgba[..])
}

fn decode(file: File, budget: usize, max_edge: u32) -> io::Result<(SizeU32, MmapMut)> {
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let info = decoder.read_header_info().map_err(io::Error::other)?;
    let size = SizeU32 {
        width: info.width,
        height: info.height,
    };
    if size.width.max(size.height) > max_edge {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let len = size
        .byte_len(PixelFormat::Rgba8)
        .filter(|n| *n <= budget)
        .ok_or_else(|| io::Error::other("PNG exceeds the decoded image budget"))?;
    let mut reader = decoder.read_info().map_err(io::Error::other)?;
    if reader.info().animation_control.is_some()
        || reader.output_buffer_size().is_none_or(|n| n > len)
    {
        return Err(io::Error::other("Choose a static PNG"));
    }
    let mut map = MmapMut::map_anon(len)?;
    let output = reader.next_frame(&mut map).map_err(io::Error::other)?;
    reader.finish().map_err(io::Error::other)?;
    let channels = output.color_type.samples();
    // Expand backwards so narrow input rows cannot overwrite unread samples.
    for index in (0..len / 4).rev() {
        let start = index * channels;
        let [r, g, b, a] = match map[start..start + channels] {
            [v] => [v, v, v, 255],
            [v, a] => [v, v, v, a],
            [r, g, b] => [r, g, b, 255],
            [r, g, b, a] => [r, g, b, a],
            _ => return Err(io::Error::other("Invalid PNG channels")),
        };
        map[index * 4..index * 4 + 4].copy_from_slice(&[r, g, b, a]);
    }
    Ok((size, map))
}
