//! Bounded static PNG input for the collage studio and presentation slides.
use crisp_core::{PixelFormat, SizeU32};
use memmap2::MmapMut;
use std::{
    fs::File,
    io::{self, BufReader},
    path::Path,
};

/// Expand backwards so narrow input rows cannot overwrite unread samples.
pub(crate) fn rgba(path: &Path, budget: usize) -> io::Result<(SizeU32, MmapMut)> {
    if !path.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut decoder = png::Decoder::new(BufReader::new(File::open(path)?));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(io::Error::other)?;
    let info = reader.info();
    let size = SizeU32 {
        width: info.width,
        height: info.height,
    };
    let len = size
        .byte_len(PixelFormat::Rgba8)
        .filter(|n| *n <= budget)
        .ok_or_else(|| io::Error::other("PNG exceeds the decoded image budget"))?;
    if info.animation_control.is_some() || reader.output_buffer_size().is_none_or(|n| n > len) {
        return Err(io::Error::other("Choose a static PNG"));
    }
    let mut map = MmapMut::map_anon(len)?;
    let output = reader.next_frame(&mut map).map_err(io::Error::other)?;
    reader.finish().map_err(io::Error::other)?;
    let channels = output.color_type.samples();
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
