use std::io::{self, Write};

use crate::{
    AnnotationDocument, BeautifySpec, Error, Image, Quality, Snapshot, beautify, damage::rect,
    render_frame,
};
use crisp_core::{PointI32, RectI32};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OcrBounds {
    /// Absolute source pixels.
    Pixels(RectI32),
    /// Half-open edges in `[0, 1]` relative to the uncropped source.
    Normalized {
        left: f64,
        top: f64,
        right: f64,
        bottom: f64,
    },
}

impl OcrBounds {
    fn pixels(self, canvas: RectI32) -> Option<RectI32> {
        match self {
            Self::Pixels(r) => Some(r),
            Self::Normalized {
                left,
                top,
                right,
                bottom,
            } => {
                if !(0.0 <= left
                    && left < right
                    && right <= 1.0
                    && 0.0 <= top
                    && top < bottom
                    && bottom <= 1.0)
                {
                    return None;
                }
                // Round outwards. Even a fractional intersection drops the whole span.
                let w = f64::from(canvas.size.width);
                let h = f64::from(canvas.size.height);
                let x = (left * w).floor() as u32;
                let y = (top * h).floor() as u32;
                Some(rect(
                    canvas.origin.x.checked_add_unsigned(x)?,
                    canvas.origin.y.checked_add_unsigned(y)?,
                    (right * w).ceil() as u32 - x,
                    (bottom * h).ceil() as u32 - y,
                ))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OcrSpan {
    pub text: String,
    pub bounds: OcrBounds,
}

#[derive(Default)]
pub struct DocumentMetadata {
    pub source_app: Option<String>,
    pub title: Option<String>,
    pub captured_at_ms: Option<u64>,
    pub modified_at_ms: Option<u64>,
    pub custom_tags: Vec<(String, String)>,
}

/// Extra input is borrowed. No metadata, editor state, original pixel handle
/// or preexisting thumbnail can be attached to the resulting export.
pub struct ExportInput<'a> {
    pub source: Snapshot<'a>,
    pub ocr: &'a [OcrSpan],
    pub metadata: Option<&'a DocumentMetadata>,
}

pub struct SecureExport {
    image: Image,
    thumbnail: Image,
    ocr: Vec<OcrSpan>,
    // Decorations can cover or soften opaque fills. Audit them before
    // compositing and bind that audit to the exact immutable scene revision.
    audited_revision: Option<u64>,
}

/// Flatten at full quality into new mappings. All outputs use crop-local pixels.
pub fn export_secure(
    doc: &AnnotationDocument,
    input: ExportInput<'_>,
) -> Result<SecureExport, Error> {
    flatten(doc, input, None)
}

pub(crate) fn flatten(
    doc: &AnnotationDocument,
    input: ExportInput<'_>,
    decoration: Option<&BeautifySpec>,
) -> Result<SecureExport, Error> {
    let image = flatten_image(doc, input.source, decoration)?;
    let thumbnail = thumbnail(&image)?;
    let ocr = scrub(doc, input.ocr, &image);
    Ok(SecureExport {
        image,
        thumbnail,
        ocr,
        audited_revision: decoration.map(|_| doc.scene_revision()),
    })
}

// Pixel-only formats can share the exact security boundary without
// constructing a thumbnail or copying any OCR text into the export path.
pub(crate) fn flatten_image(
    doc: &AnnotationDocument,
    source: Snapshot<'_>,
    decoration: Option<&BeautifySpec>,
) -> Result<Image, Error> {
    let mut image = render_frame(doc, source, Quality::Full)?;
    image.bounds.origin = PointI32::default();
    if let Some(spec) = decoration {
        if !masks_match(doc, &image) {
            return Err(Error::Annotation);
        }
        image = beautify(&image, spec)?;
    }
    Ok(image)
}

fn scrub(doc: &AnnotationDocument, spans: &[OcrSpan], image: &Image) -> Vec<OcrSpan> {
    let crop = doc.crop();
    let dx = ((image.bounds.size.width - crop.size.width) / 2) as i32;
    let dy = ((image.bounds.size.height - crop.size.height) / 2) as i32;
    spans
        .iter()
        .filter_map(|span| {
            let r = span.bounds.pixels(doc.canvas())?;
            if r.intersection(crop) != Some(r)
                || doc
                    .query(r)
                    .iter()
                    .any(|a| a.redaction().is_some() && a.bounds.overlaps(r))
            {
                return None;
            }
            let local = rect(
                r.origin.x - crop.origin.x + dx,
                r.origin.y - crop.origin.y + dy,
                r.size.width,
                r.size.height,
            );
            Some(OcrSpan {
                bounds: OcrBounds::Pixels(local),
                text: span.text.clone(),
            })
        })
        .collect()
}

// Center-sampled nearest neighbor avoids creating new colors at mask edges.
fn thumbnail(image: &Image) -> Result<Image, Error> {
    let size = image.bounds.size;
    let longest = size.width.max(size.height).max(256);
    let scale = |n: u32| ((u64::from(n) * 256 / u64::from(longest)) as u32).max(1);
    let (w, h) = (scale(size.width), scale(size.height));
    let bounds = rect(0, 0, w, h);
    let mut out = Image::new(bounds, false)?;
    let center = |i: usize, src: u32, dst: u32| {
        ((2 * i + 1) as u64 * u64::from(src) / (2 * u64::from(dst))) as u32
    };
    for (y, row) in out.rows_mut(bounds).enumerate() {
        let src = image.row(center(y, size.height, h));
        for (x, p) in row.iter_mut().enumerate() {
            *p = src[center(x, size.width, w) as usize];
        }
    }
    Ok(out)
}

impl SecureExport {
    pub fn image(&self) -> &Image {
        &self.image
    }
    pub fn thumbnail(&self) -> &Image {
        &self.thumbnail
    }
    /// Surviving spans use output-local pixels, including any padding added
    /// by [`crate::export_secure_beautified`].
    pub fn ocr(&self) -> &[OcrSpan] {
        &self.ocr
    }

    /// Emit only IHDR, IDAT and IEND. PNG stores straight RGBA. Conversion and
    /// compression stream one row at a time without a second full-frame copy.
    pub fn write_png(&self, output: impl Write) -> Result<(), Error> {
        self.image.write_png(output)
    }

    /// Check mask fills (last enabled mask wins), derived data and the exact
    /// canonical PNG stream. Reject unexpected chunks, changes or trailing bytes.
    /// Beautified exports require the same scene revision whose opaque mask
    /// fills were checked immediately before applying presentation effects.
    pub fn verify(
        &self,
        doc: &AnnotationDocument,
        spans: &[OcrSpan],
        png: &[u8],
    ) -> Result<bool, Error> {
        let audited = match self.audited_revision {
            Some(revision) => doc.scene_revision() == revision,
            None => self.image.bounds.size == doc.crop().size && masks_match(doc, &self.image),
        };
        if !audited
            || scrub(doc, spans, &self.image) != self.ocr
            || thumbnail(&self.image)?.bytes() != self.thumbnail.bytes()
        {
            return Ok(false);
        }
        let mut compare = Compare {
            remaining: png,
            matches: true,
        };
        self.write_png(&mut compare)?;
        Ok(compare.matches && compare.remaining.is_empty())
    }
}

impl Image {
    /// Stream this flattened image as an untagged, metadata-free RGBA PNG.
    /// For annotated content obtain the image from [`export_secure`] first.
    pub fn write_png(&self, output: impl Write) -> Result<(), Error> {
        let size = self.bounds.size;
        self.write_png_region(rect(0, 0, size.width, size.height), output)
    }

    pub(crate) fn write_png_region(&self, area: RectI32, output: impl Write) -> Result<(), Error> {
        let size = area.size;
        let mut encoder = png::Encoder::new(output, size.width, size.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fastest);
        let mut writer = encoder.write_header()?;
        let mut stream = writer.stream_writer()?;
        // Keep conversion scratch bounded even for very wide stitches.
        let mut rgba = [[0u8; 4]; 4096];
        for src in self.local_rows(area) {
            for part in src.chunks(rgba.len()) {
                let row = &mut rgba[..part.len()];
                for (out, &[b, g, r, a]) in row.iter_mut().zip(part) {
                    *out = match a {
                        255 => [r, g, b, 255],
                        0 => [0; 4],
                        _ => {
                            let alpha = u32::from(a);
                            let straight =
                                |v: u8| ((u32::from(v) * 255 + alpha / 2) / alpha).min(255) as u8;
                            [straight(r), straight(g), straight(b), a]
                        }
                    };
                }
                stream.write_all(row.as_flattened())?;
            }
        }
        stream.finish()?;
        writer.finish()?;
        Ok(())
    }
}

fn masks_match(doc: &AnnotationDocument, image: &Image) -> bool {
    let crop = doc.crop();
    let masks: Vec<_> = doc
        .layers()
        .iter()
        .filter_map(|n| Some((n.bounds.intersection(crop)?, n.redaction()?)))
        .collect();
    for (i, &(area, fill)) in masks.iter().enumerate() {
        let end = area.end().unwrap();
        for y in area.origin.y..end.y {
            let row = image.row(y.abs_diff(crop.origin.y));
            for x in area.origin.x..end.x {
                if row[x.abs_diff(crop.origin.x) as usize] != fill
                    && !masks[i + 1..]
                        .iter()
                        .any(|(r, _)| r.contains(PointI32 { x, y }))
                {
                    return false;
                }
            }
        }
    }
    true
}

struct Compare<'a> {
    remaining: &'a [u8],
    matches: bool,
}

impl Write for Compare<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(rest) = self.remaining.strip_prefix(bytes) {
            self.remaining = rest;
        } else {
            self.matches = false;
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Check the dimensions and chunk allowlist of a secure export. This is a
/// structural check only. The receiver must also decode and verify the PNG.
pub fn is_flat_png(png: &[u8], expected: crisp_core::SizeU32) -> bool {
    if png.len() < 33
        || !png.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        || png[16..20] != expected.width.to_be_bytes()
        || png[20..24] != expected.height.to_be_bytes()
        || png[24..29] != [8, 6, 0, 0, 0]
    {
        return false;
    }
    let mut chunks = &png[33..];
    let mut has_data = false;
    while chunks.len() >= 12 {
        let len = u32::from_be_bytes(chunks[..4].try_into().unwrap()) as usize;
        if &chunks[4..8] == b"IEND" {
            return has_data && len == 0 && chunks.len() == 12;
        }
        if &chunks[4..8] != b"IDAT" || len > chunks.len() - 12 {
            return false;
        }
        has_data |= len > 0;
        chunks = &chunks[len + 12..];
    }
    false
}
