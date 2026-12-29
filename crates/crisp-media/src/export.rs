#![forbid(unsafe_code)]
//! The encoders consume one borrowed frame at a time. Output errors are
//! propagated to the caller, who should publish the file only on success.
use std::{
    borrow::Cow,
    collections::BTreeMap,
    io::{Seek, SeekFrom, Write},
};

use memmap2::MmapMut;

use crate::{CursorHighlight, Error, Frame, LiveInkCanvas, Result, Timeline, ink};

/// Both overlays use the original capture clock, including on trimmed exports.
#[derive(Clone, Copy, Default)]
pub struct ExportOptions<'a> {
    pub ink: Option<&'a LiveInkCanvas>,
    pub cursor: Option<&'a dyn Fn(u64) -> Option<CursorHighlight>>,
}

impl ExportOptions<'_> {
    pub(crate) fn render(self, frame: &mut Frame<'_>, size: crisp_core::SizeU32) -> Result<()> {
        let time = frame.source_timestamp_ms;
        ink::overlay(
            frame.bgra,
            size,
            time,
            self.ink,
            self.cursor.and_then(|cursor| cursor(time)),
        )
    }
}

fn rgba_frames(
    clip: &mut Timeline<'_>,
    options: ExportOptions<'_>,
    mut encode: impl FnMut(Frame<'_>) -> Result<()>,
) -> Result<()> {
    let size = clip.size();
    clip.for_each(|mut frame| {
        options.render(&mut frame, size)?;
        for pixel in frame.bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        encode(frame)
    })
}

// Screen captures often have long runs of identical pixels. Map them once,
// keeping the (potentially multi-megabyte) index plane in a reusable mapping.
fn gif_palette(rgba: &mut [u8], indices: &mut [u8]) -> (Vec<u8>, Option<u8>) {
    let mut colors = BTreeMap::new();
    let mut palette = Vec::with_capacity(256 * 3);
    let mut transparent = None;
    let mut last = None;
    let mut index = 0;
    for (pixel, slot) in rgba.as_chunks::<4>().0.iter().zip(indices.iter_mut()) {
        let [r, g, b, a] = *pixel;
        let color = if a == 0 { [0; 4] } else { [r, g, b, 255] };
        if last != Some(color) {
            last = Some(color);
            if let Some(&known) = colors.get(&color) {
                index = known;
            } else {
                let Ok(next) = u8::try_from(colors.len()) else {
                    return quantize(rgba, indices);
                };
                index = next;
                colors.insert(color, index);
                palette.extend_from_slice(&color[..3]);
                if a == 0 {
                    transparent = Some(index);
                }
            }
        }
        *slot = index;
    }
    (palette, transparent)
}

fn quantize(rgba: &mut [u8], indices: &mut [u8]) -> (Vec<u8>, Option<u8>) {
    // Dedicate one slot to transparency so no opaque pixel can quantize to it.
    let mut transparent = None;
    for pixel in rgba.as_chunks_mut::<4>().0 {
        if pixel[3] == 0 {
            *pixel = [0; 4];
            transparent = Some(255);
        } else {
            pixel[3] = 255;
        }
    }
    let colors = 256 - usize::from(transparent.is_some());
    let quantizer = color_quant::NeuQuant::new(10, colors, rgba);
    let mut palette = quantizer.color_map_rgb();
    palette.resize(256 * 3, 0);
    for (pixel, slot) in rgba.as_chunks::<4>().0.iter().zip(indices) {
        *slot = if pixel[3] == 0 {
            255
        } else {
            quantizer.index_of(pixel) as u8
        };
    }
    (palette, transparent)
}

/// GIF89a with local, exact palettes up to 256 colors and NeuQuant thereafter.
/// GIF supports binary transparency and a minimum nonzero delay of 10 ms.
/// Round cumulative boundaries, coalescing frames that share a centisecond.
/// Even a clip shorter than 5 ms produces one visible frame.
pub fn export_gif(
    clip: &mut Timeline<'_>,
    output: impl Write,
    options: ExportOptions<'_>,
) -> Result<()> {
    let size = clip.size();
    let width = size.width.try_into().map_err(|_| Error::FormatLimit)?;
    let height = size.height.try_into().map_err(|_| Error::FormatLimit)?;
    let mut indices = MmapMut::map_anon(size.width as usize * size.height as usize)?;
    let mut encoder = gif::Encoder::new(output, width, height, &[])?;
    encoder.set_repeat(gif::Repeat::Infinite)?;
    let mut written_cs = 0;
    rgba_frames(clip, options, |frame| {
        let end = frame.timestamp_ms + frame.duration_ms;
        let end_cs = (end / 10 + u64::from(end % 10 >= 5)).max(1);
        if end_cs == written_cs {
            return Ok(());
        }
        let delay = end_cs - written_cs;
        let (palette, transparent) = gif_palette(frame.bgra, &mut indices);
        encoder.write_frame(&gif::Frame {
            width,
            height,
            buffer: Cow::Borrowed(&indices),
            palette: Some(palette),
            transparent,
            delay: delay.try_into().map_err(|_| Error::FormatLimit)?,
            dispose: gif::DisposalMethod::Background,
            ..Default::default()
        })?;
        written_cs = end_cs;
        Ok(())
    })?;
    encoder.into_inner()?.flush()?;
    Ok(())
}

/// Lossless, full-canvas APNG. Each frame replaces all previous pixels,
/// including pixels that become transparent.
pub fn export_apng(
    clip: &mut Timeline<'_>,
    output: impl Write,
    options: ExportOptions<'_>,
) -> Result<()> {
    let size = clip.size();
    // One fcTL per frame plus one fdAT for every frame after the first.
    if clip.frame_count() > u64::from(u32::MAX).div_ceil(2) {
        return Err(Error::FormatLimit);
    }
    let mut encoder = png::Encoder::new(output, size.width, size.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fastest);
    encoder.set_animated(clip.frame_count() as u32, 0)?;
    encoder.set_blend_op(png::BlendOp::Source)?;
    let mut writer = encoder.write_header()?;
    rgba_frames(clip, options, |frame| {
        let (mut a, mut b) = (frame.duration_ms, 1000);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let num = (frame.duration_ms / a)
            .try_into()
            .map_err(|_| Error::FormatLimit)?;
        writer.set_frame_delay(num, (1000 / a) as u16)?;
        writer.write_image_data(frame.bgra)?;
        Ok(())
    })?;
    writer.finish()?;
    Ok(())
}

// image-webp 0.2.5 copies the entire RGBA input with data.to_vec() for
// its lossless transforms and buffers a VP8L chunk. Limit the input copy
// to 32 MiB (includes 3840 × 2160), independent of the RIFF size limit.
const WEBP_MAX_PIXELS: u64 = 8 * 1024 * 1024;

/// Lossless animated WebP, limited to 8,388,608 pixels per frame.
/// The destination must be seekable so RIFF and
/// ANMF sizes can be filled in without buffering the movie (RIFF limit 4 GiB).
pub fn export_webp(
    clip: &mut Timeline<'_>,
    mut output: impl Write + Seek,
    options: ExportOptions<'_>,
) -> Result<()> {
    let size = clip.size();
    if size.width > 16384
        || size.height > 16384
        || u64::from(size.width) * u64::from(size.height) > WEBP_MAX_PIXELS
    {
        return Err(Error::FormatLimit);
    }
    let start = output.stream_position()?;
    let mut dimensions = [0; 6];
    dimensions[..3].copy_from_slice(&(size.width - 1).to_le_bytes()[..3]);
    dimensions[3..].copy_from_slice(&(size.height - 1).to_le_bytes()[..3]);
    output.write_all(b"RIFF\0\0\0\0WEBPVP8X")?;
    output.write_all(&10u32.to_le_bytes())?;
    output.write_all(&[0x12, 0, 0, 0])?; // Alpha and animation.
    output.write_all(&dimensions)?;
    output.write_all(b"ANIM")?;
    output.write_all(&6u32.to_le_bytes())?;
    output.write_all(&[0; 6])?; // Transparent background, loop forever.
    rgba_frames(clip, options, |frame| {
        if frame.duration_ms > 0xff_ffff {
            return Err(Error::FormatLimit);
        }
        let position = output.stream_position()?;
        // The metadata-free lossless encoder emits a 12-byte RIFF/WEBP
        // prefix followed by a padded VP8L chunk. Overwrite that prefix
        // with the second half of our 24-byte ANMF header in place.
        output.write_all(&[0; 12])?;
        // encode consumes this per-frame encoder, dropping both temporary
        // buffers before backpatching ANMF or decoding the next frame.
        let encoder = image_webp::WebPEncoder::new(&mut output);
        encoder.encode(
            frame.bgra,
            size.width,
            size.height,
            image_webp::ColorType::Rgba8,
        )?;
        let end = output.stream_position()?;
        if end - start > u64::from(u32::MAX) - 1 {
            return Err(Error::FormatLimit);
        }
        output.seek(SeekFrom::Start(position))?;
        output.write_all(b"ANMF")?;
        output.write_all(&((end - position - 8) as u32).to_le_bytes())?;
        output.write_all(&[0; 6])?; // Full frame at (0,0).
        output.write_all(&dimensions)?;
        output.write_all(&frame.duration_ms.to_le_bytes()[..3])?;
        output.write_all(&[2])?; // No blending.
        output.seek(SeekFrom::Start(end))?;
        Ok(())
    })?;
    let end = output.stream_position()?;
    output.seek(SeekFrom::Start(start + 4))?;
    output.write_all(&((end - start - 8) as u32).to_le_bytes())?;
    output.seek(SeekFrom::Start(end))?;
    output.flush()?;
    Ok(())
}
