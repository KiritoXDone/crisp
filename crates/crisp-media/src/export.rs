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
fn gif_palette(rgba: &[u8], indices: &mut [u8], clearing: bool) -> (Vec<u8>, Option<u8>) {
    let mut colors = BTreeMap::new();
    let mut palette = Vec::with_capacity(256 * 3);
    let mut transparent = None;
    let mut last = None;
    let mut index = 0;
    for (pixel, slot) in rgba.as_chunks::<4>().0.iter().zip(indices.iter_mut()) {
        let color = *pixel;
        if last != Some(color) {
            last = Some(color);
            if let Some(&known) = colors.get(&color) {
                index = known;
            } else {
                let Ok(next) = u8::try_from(colors.len()) else {
                    return quantize(rgba, indices, clearing);
                };
                index = next;
                colors.insert(color, index);
                palette.extend_from_slice(&color[..3]);
                if color[3] == 0 {
                    transparent = Some(index);
                }
            }
        }
        *slot = index;
    }
    (palette, transparent)
}

fn quantize(rgba: &[u8], indices: &mut [u8], clearing: bool) -> (Vec<u8>, Option<u8>) {
    // Dedicate one slot to transparency so no opaque pixel can quantize to it.
    let transparent =
        (clearing || rgba.as_chunks::<4>().0.iter().any(|p| p[3] == 0)).then_some(255);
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

enum Change {
    Same,
    Clear,
    Rect {
        left: usize,
        top: usize,
        right: usize,
        bottom: usize,
    },
}

fn gif_change(previous: &[u8], current: &[u8], width: usize) -> Change {
    let (mut left, mut right, mut top, mut bottom) = (width, 0, usize::MAX, 0);
    let rows = previous
        .chunks_exact(width * 4)
        .zip(current.chunks_exact(width * 4));
    for (y, (before, after)) in rows.enumerate() {
        if before == after {
            continue;
        }
        top = top.min(y);
        bottom = y + 1;
        for (x, (old, new)) in before
            .as_chunks::<4>()
            .0
            .iter()
            .zip(after.as_chunks::<4>().0)
            .enumerate()
        {
            if old != new {
                if new[3] == 0 {
                    return Change::Clear;
                }
                left = left.min(x);
                right = right.max(x + 1);
            }
        }
    }
    if right == 0 {
        Change::Same
    } else {
        Change::Rect {
            left,
            top,
            right,
            bottom,
        }
    }
}

// A transparent GIF pixel leaves the canvas untouched. To erase a pixel we
// must change the *preceding* frame's disposal and cover the entire canvas.
// Keep its indices pending until the next distinct frame reveals that need.
fn write_gif_frame(
    encoder: &mut gif::Encoder<impl Write>,
    mut frame: gif::Frame<'static>,
    indices: &mut [u8],
    clear: bool,
    previous: &[u8],
    canvas: (u16, u16),
) -> Result<()> {
    if clear {
        frame.left = 0;
        frame.top = 0;
        (frame.width, frame.height) = canvas;
        frame.dispose = gif::DisposalMethod::Background;
        let (mut palette, mut transparent) = gif_palette(previous, indices, true);
        // Some players clear to opaque black unless the disposing frame
        // itself signals transparency. Never repurpose an occupied slot.
        if transparent.is_none() && palette.len() < 256 * 3 {
            transparent = Some((palette.len() / 3) as u8);
            palette.extend_from_slice(&[0; 3]);
        }
        frame.palette = Some(palette);
        frame.transparent = transparent;
    }
    let count = usize::from(frame.width) * usize::from(frame.height);
    encoder.write_frame(&gif::Frame {
        buffer: Cow::Borrowed(&indices[..count]),
        ..frame
    })?;
    Ok(())
}

/// GIF89a with binary transparency, exact local palettes up to 256 colors
/// and NeuQuant thereafter. Round cumulative boundaries to centiseconds,
/// preserving at least one frame even for clips shorter than 5 ms.
pub fn export_gif(
    clip: &mut Timeline<'_>,
    output: impl Write,
    options: ExportOptions<'_>,
) -> Result<()> {
    let size = clip.size();
    let width = size.width.try_into().map_err(|_| Error::FormatLimit)?;
    let height = size.height.try_into().map_err(|_| Error::FormatLimit)?;
    let pixels = usize::from(width) * usize::from(height);
    let mut indices = MmapMut::map_anon(pixels)?;
    let mut previous = MmapMut::map_anon(pixels * 4)?;
    let mut initial_holes = None;
    let mut encoder = gif::Encoder::new(output, width, height, &[])?;
    encoder.set_repeat(gif::Repeat::Infinite)?;
    let mut written_cs = 0;
    let mut pending: Option<gif::Frame<'static>> = None;
    clip.for_each(|mut frame| {
        let end = frame.timestamp_ms + frame.duration_ms;
        let end_cs = (end / 10 + u64::from(end % 10 >= 5)).max(1);
        if end_cs == written_cs {
            return Ok(());
        }
        let mut delay = u16::try_from(end_cs - written_cs).map_err(|_| Error::FormatLimit)?;
        written_cs = end_cs;
        options.render(&mut frame, size)?;
        // Compare exactly what GIF can represent, ignoring hidden RGB.
        for pixel in frame.bgra.as_chunks_mut::<4>().0 {
            if pixel[3] == 0 {
                *pixel = [0; 4];
            } else {
                pixel.swap(0, 2);
                pixel[3] = 255;
            }
        }
        let stride = usize::from(width);
        let mut next = gif::Frame {
            width,
            height,
            dispose: gif::DisposalMethod::Keep,
            ..Default::default()
        };
        let mut rgba = frame.bgra;
        if let Some(mut last) = pending.take() {
            let change = gif_change(&previous, rgba, stride);
            if matches!(change, Change::Same) {
                let extra = delay.min(u16::MAX - last.delay);
                last.delay += extra;
                delay -= extra;
                if delay == 0 {
                    pending = Some(last);
                    return Ok(());
                }
            }
            write_gif_frame(
                &mut encoder,
                last,
                &mut indices,
                matches!(change, Change::Clear),
                &previous,
                (width, height),
            )?;
            if let Change::Rect {
                left,
                top,
                right,
                bottom,
            } = change
            {
                next.left = left as u16;
                next.top = top as u16;
                next.width = (right - left) as u16;
                next.height = (bottom - top) as u16;
                // Pack forwards into the borrowed render scratch, saving the
                // original color before masking the unchanged pixels.
                let src = rgba.as_chunks_mut::<4>().0;
                let prev = previous.as_chunks_mut::<4>().0;
                let mut dst = 0;
                for y in top..bottom {
                    for i in y * stride + left..y * stride + right {
                        let color = src[i];
                        src[dst] = if color == prev[i] { [0; 4] } else { color };
                        prev[i] = color;
                        dst += 1;
                    }
                }
                rgba = &mut rgba[..dst * 4];
            } else {
                previous.copy_from_slice(rgba);
            }
        } else {
            previous.copy_from_slice(rgba);
        }
        let (palette, transparent) = gif_palette(rgba, &mut indices, false);
        if frame.timestamp_ms == 0 && transparent.is_some() {
            // Check the loop boundary too, without retaining a second image.
            let mut holes = MmapMut::map_anon(pixels.div_ceil(8))?;
            for (i, color) in previous.as_chunks::<4>().0.iter().enumerate() {
                if color[3] == 0 {
                    holes[i / 8] |= 1 << (i % 8);
                }
            }
            initial_holes = Some(holes);
        }
        next.palette = Some(palette);
        next.transparent = transparent;
        next.delay = delay;
        pending = Some(next);
        Ok(())
    })?;
    let clear = initial_holes.is_some_and(|holes| {
        previous
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
            .any(|(i, color)| color[3] != 0 && holes[i / 8] & (1 << (i % 8)) != 0)
    });
    write_gif_frame(
        &mut encoder,
        pending.ok_or(Error::Timeline)?,
        &mut indices,
        clear,
        &previous,
        (width, height),
    )?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FrameSpool;
    use std::time::Instant;

    // Compare the same spool, palette policy and GIF writer, changing only
    // frame differencing. Time is diagnostic, never a CI pass criterion.
    #[test]
    fn sparse_motion_beats_full_frames() -> Result<()> {
        const W: u16 = 320;
        const H: u16 = 180;
        let mut spool = FrameSpool::new(W.into(), H.into())?;
        let count = usize::from(W) * usize::from(H);
        let mut image = MmapMut::map_anon(count * 4)?;
        for i in 0..60 {
            for (n, color) in image.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let (x, y) = (n % W as usize, n / W as usize);
                let shade = ((x / 8 + y / 4) % 16 * 12) as u8;
                *color = if x / 4 == i && (60..68).contains(&y) {
                    [0, 0, 255, 255]
                } else {
                    [shade, shade, shade, 255]
                };
            }
            spool.push(i as u64 * 40, &image, u32::from(W) * 4)?;
        }
        let mut clip = spool.timeline()?;
        let mut sparse = Vec::new();
        let start = Instant::now();
        export_gif(&mut clip, &mut sparse, Default::default())?;
        let sparse_time = start.elapsed();
        let mut full = Vec::new();
        let start = Instant::now();
        let mut indices = MmapMut::map_anon(count)?;
        let mut encoder = gif::Encoder::new(&mut full, W, H, &[])?;
        encoder.set_repeat(gif::Repeat::Infinite)?;
        rgba_frames(&mut clip, Default::default(), |frame| {
            let (palette, _) = gif_palette(frame.bgra, &mut indices, false);
            encoder.write_frame(&gif::Frame {
                width: W,
                height: H,
                delay: 4,
                palette: Some(palette),
                buffer: Cow::Borrowed(&indices),
                dispose: gif::DisposalMethod::Background,
                ..Default::default()
            })?;
            Ok(())
        })?;
        encoder.into_inner()?.flush()?;
        let full_time = start.elapsed();
        eprintln!(
            "320x180x60 sparse {} bytes {sparse_time:?}, full {} bytes {full_time:?}",
            sparse.len(),
            full.len()
        );
        assert!(sparse.len() * 10 < full.len());
        Ok(())
    }
}
