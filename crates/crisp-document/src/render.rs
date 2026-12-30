use crisp_core::{ColorSpaceRef, PixelFormat, PointI32, RectI32, SizeU32};
use memmap2::MmapMut;

use crate::{
    AnnotationDocument, Error, Primitive, TILE_SIZE, damage::subtract, filters,
    scene::validate_rect, vector,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    /// One box pass, subsampled mosaic and non-antialiased vector paths.
    Preview,
    Full,
}

/// Borrowed premultiplied BGRA8. The producer must change `source_revision`
/// whenever pixels, stride, color space or capture identity change.
#[derive(Clone, Copy)]
pub struct Snapshot<'a> {
    bounds: RectI32,
    stride: usize,
    pixels: &'a [u8],
    source_revision: u64,
    color_space: ColorSpaceRef,
}

impl<'a> Snapshot<'a> {
    pub fn new(
        bounds: RectI32,
        stride: usize,
        format: PixelFormat,
        color_space: ColorSpaceRef,
        source_revision: u64,
        pixels: &'a [u8],
    ) -> Result<Self, Error> {
        validate_rect(bounds)?;
        if format != PixelFormat::Bgra8
            || (bounds.size.width as usize)
                .checked_mul(4)
                .is_none_or(|n| n > stride)
            || stride
                .checked_mul(bounds.size.height as usize)
                .is_none_or(|n| n > pixels.len())
        {
            return Err(Error::Snapshot);
        }
        Ok(Self {
            bounds,
            stride,
            pixels,
            source_revision,
            color_space,
        })
    }

    pub fn source_revision(&self) -> u64 {
        self.source_revision
    }
    pub fn color_space(&self) -> ColorSpaceRef {
        self.color_space
    }
    pub fn bounds(&self) -> RectI32 {
        self.bounds
    }
}

/// Page-backed premultiplied BGRA8. Edge tiles have padding to a full tile.
/// Use `row` for local, padding-free rows or `pixel` in the image's coordinate system.
pub struct Image {
    pub(crate) bounds: RectI32,
    pub(crate) stride: usize,
    pub(crate) data: MmapMut,
}

impl Image {
    pub(crate) fn new(bounds: RectI32, tile: bool) -> Result<Self, Error> {
        let size = if tile {
            SizeU32 {
                width: TILE_SIZE,
                height: TILE_SIZE,
            }
        } else {
            bounds.size
        };
        let len = size
            .byte_len(PixelFormat::Bgra8)
            .filter(|&n| n <= isize::MAX as usize)
            .ok_or(Error::Geometry)?;
        Ok(Self {
            bounds,
            stride: size.width as usize * 4,
            data: MmapMut::map_anon(len)?,
        })
    }

    pub fn bounds(&self) -> RectI32 {
        self.bounds
    }
    pub fn stride(&self) -> usize {
        self.stride
    }
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    pub fn row(&self, y: u32) -> &[[u8; 4]] {
        assert!(y < self.bounds.size.height);
        let start = y as usize * self.stride;
        self.data[start..start + self.bounds.size.width as usize * 4]
            .as_chunks()
            .0
    }

    /// Padding-free rows of a local, origin-zero subrectangle, independent
    /// of the source's desktop origin and any tile stride.
    pub(crate) fn local_rows(&self, area: RectI32) -> impl Iterator<Item = &[[u8; 4]]> {
        let x = area.origin.x as usize;
        let y = area.origin.y as u32;
        let end = x + area.size.width as usize;
        (0..area.size.height).map(move |dy| &self.row(y + dy)[x..end])
    }

    pub fn pixel(&self, p: PointI32) -> Option<[u8; 4]> {
        let origin = self.bounds.origin;
        self.bounds
            .contains(p)
            .then(|| self.row(p.y.abs_diff(origin.y))[p.x.abs_diff(origin.x) as usize])
    }

    pub(crate) fn rows_mut(&mut self, area: RectI32) -> impl Iterator<Item = &mut [[u8; 4]]> {
        debug_assert_eq!(self.bounds.intersection(area), Some(area));
        let x = area.origin.x.abs_diff(self.bounds.origin.x) as usize * 4;
        let y = area.origin.y.abs_diff(self.bounds.origin.y) as usize;
        let end = x + area.size.width as usize * 4;
        self.data
            .chunks_exact_mut(self.stride)
            .skip(y)
            .take(area.size.height as usize)
            .map(move |row| row[x..end].as_chunks_mut().0)
    }

    pub(crate) fn fill(&mut self, area: RectI32, color: [u8; 4]) {
        for row in self.rows_mut(area) {
            row.fill(color);
        }
    }

    fn mask(&mut self, doc: &AnnotationDocument) {
        for node in doc.query(self.bounds) {
            if let Some(color) = node.redaction()
                && let Some(r) = node.bounds.intersection(self.bounds)
            {
                self.fill(r, color);
            }
        }
    }
}

/// Every filter reads the same immutable revision. Masking its *input* also
/// prevents secret colors escaping via a neighboring block or a blur halo.
pub(crate) struct Renderer<'a> {
    pub doc: &'a AnnotationDocument,
    pub source: Snapshot<'a>,
    pub quality: Quality,
}

impl Renderer<'_> {
    pub(crate) fn sample(&self, bounds: RectI32, tile: bool) -> Result<Image, Error> {
        let s = self.source;
        debug_assert_eq!(bounds.intersection(self.doc.crop()), Some(bounds));
        let x = bounds.origin.x.abs_diff(s.bounds.origin.x) as usize * 4;
        let y = bounds.origin.y.abs_diff(s.bounds.origin.y) as usize;
        let mut image = Image::new(bounds, tile)?;
        let width = bounds.size.width as usize * 4;
        for (dst, src) in image
            .data
            .chunks_exact_mut(image.stride)
            .zip(s.pixels.chunks_exact(s.stride).skip(y))
            .take(bounds.size.height as usize)
        {
            dst[..width].copy_from_slice(&src[x..x + width]);
        }
        image.mask(self.doc);
        Ok(image)
    }

    pub(crate) fn render(
        &self,
        bounds: RectI32,
        tile: bool,
        filter_crop: Option<RectI32>,
    ) -> Result<Image, Error> {
        if self.doc.canvas() != self.source.bounds {
            return Err(Error::Snapshot);
        }
        if self.doc.crop().intersection(bounds) != Some(bounds) {
            return Err(Error::Geometry);
        }
        let mut image = self.sample(bounds, tile)?;
        for node in self.doc.query(bounds) {
            match node.primitive {
                Primitive::RedactBox { .. } => (),
                Primitive::Mosaic { .. } | Primitive::GaussianBlur { .. } => {
                    let area = node.bounds.intersection(bounds).unwrap();
                    let mut apply = |region, crop| match node.primitive {
                        Primitive::Mosaic { block_size } => {
                            filters::mosaic(self, &mut image, region, crop, block_size)
                        }
                        Primitive::GaussianBlur { radius } => {
                            filters::blur(self, &mut image, region, crop, radius)
                        }
                        _ => unreachable!(),
                    };
                    // Keep the dimmed part of a crossing stroke visible. Only
                    // the selected part uses the export grid and edge pixels.
                    let full = self.doc.crop();
                    if let Some(crop) = filter_crop.and_then(|c| full.intersection(c))
                        && let Some(inside) = area.intersection(crop)
                    {
                        if inside != area {
                            apply(area, full)?;
                        }
                        apply(inside, crop)?;
                    } else {
                        apply(area, full)?;
                    }
                }
                Primitive::Spotlight => {
                    let opacity = u32::from(node.style.color[3]);
                    subtract(bounds, node.bounds, |r| {
                        for pixel in image.rows_mut(r).flatten() {
                            for v in &mut pixel[..3] {
                                *v = (u32::from(*v) * (255 - opacity) / 255) as u8;
                            }
                        }
                    });
                }
                _ => vector::paint(&mut image, node, self.quality, self.doc.crop())?,
            }
        }
        // Security masks always win, even over a later vector, filter or spotlight.
        image.mask(self.doc);
        Ok(image)
    }
}

pub fn render_region(
    doc: &AnnotationDocument,
    source: Snapshot<'_>,
    bounds: RectI32,
    quality: Quality,
) -> Result<Image, Error> {
    Renderer {
        doc,
        source,
        quality,
    }
    .render(bounds, false, None)
}

pub fn render_frame(
    doc: &AnnotationDocument,
    source: Snapshot<'_>,
    quality: Quality,
) -> Result<Image, Error> {
    render_region(doc, source, doc.crop(), quality)
}
