//! Image-only PDF 1.4. The output is sequential, including the compressed
//! streams, so a caller can write directly to a file or pipe without seeking.

use std::io::{self, BufWriter, Write};

use crisp_core::{RectI32, SizeU32};
use flate2::{Compression, write::ZlibEncoder};

use crate::{
    AnnotationDocument, BeautifySpec, Error, ExportInput, Image, SplitMode, damage::rect,
    export::flatten_image,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PdfPageSize {
    /// One point per pixel at 72 DPI. No margins, even with a nonzero margin_pt.
    #[default]
    FitImage,
    /// Portrait, 595.28 × 841.89 points.
    A4,
    /// Portrait, 612 × 792 points.
    Letter,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PdfOptions {
    pub page_size: PdfPageSize,
    /// Positive pixels per inch for FitImage. Fixed sheets fit to the margins.
    pub dpi: f32,
    /// Minimum inset on each side of A4 and Letter sheets, in points.
    pub margin_pt: f32,
}

impl Default for PdfOptions {
    fn default() -> Self {
        Self {
            page_size: PdfPageSize::FitImage,
            dpi: 144.0,
            margin_pt: 24.0,
        }
    }
}

struct Layout {
    paper: (f64, f64),
    drawn: (f64, f64),
}

impl PdfOptions {
    fn layout(self, size: SizeU32) -> Result<Layout, Error> {
        if size.is_empty()
            || !self.dpi.is_finite()
            || self.dpi <= 0.0
            || !self.margin_pt.is_finite()
            || self.margin_pt < 0.0
        {
            return Err(Error::Geometry);
        }
        let (w, h) = (f64::from(size.width), f64::from(size.height));
        let (pw, ph) = match self.page_size {
            PdfPageSize::FitImage => {
                let pt = 72.0 / f64::from(self.dpi);
                let paper = (w * pt, h * pt);
                // PDF 1.4 has no /UserUnit. Keep the media box within 200 inches
                // and reject extents that would round to zero in the matrix.
                if paper.0.max(paper.1) > 14_400.0 || paper.0.min(paper.1) < 0.000001 {
                    return Err(Error::Geometry);
                }
                return Ok(Layout {
                    paper,
                    drawn: paper,
                });
            }
            PdfPageSize::A4 => (595.28, 841.89),
            PdfPageSize::Letter => (612.0, 792.0),
        };
        let inset = 2.0 * f64::from(self.margin_pt);
        let scale = ((pw - inset) / w).min((ph - inset) / h);
        let drawn = (w * scale, h * scale);
        if drawn.0.min(drawn.1) < 0.000001 {
            return Err(Error::Geometry);
        }
        Ok(Layout {
            paper: (pw, ph),
            drawn,
        })
    }
}

/// Write one page per already flattened image, in order, compositing alpha
/// over white. For annotated documents use [`export_secure_pdf`] or supply
/// [`crate::SecureExport::image`]. FitImage supports up to 14,400 pt per edge.
pub fn export_pdf(images: &[&Image], options: PdfOptions, output: impl Write) -> Result<(), Error> {
    let pages = images.iter().map(|&image| {
        let SizeU32 { width, height } = image.bounds.size;
        (image, rect(0, 0, width, height))
    });
    write_pdf(pages, options, output)
}

/// Stream the regions of a flattened image in split order, including overlaps.
/// Each page borrows the source rows directly, even for vertical cuts.
pub fn export_split_pdf(
    image: &Image,
    mode: SplitMode,
    options: PdfOptions,
    output: impl Write,
) -> Result<(), Error> {
    let regions = mode.regions(image.bounds.size)?;
    write_pdf(regions.map(|area| (image, area)), options, output)
}

/// Flatten enabled redactions before optional presentation effects. Only
/// sanitized pixels reach the writer. OCR and metadata are never embedded.
pub fn export_secure_pdf(
    doc: &AnnotationDocument,
    input: ExportInput<'_>,
    beautify: Option<&BeautifySpec>,
    options: PdfOptions,
    output: impl Write,
) -> Result<(), Error> {
    let image = flatten_image(doc, input.source, beautify.filter(|s| s.enabled))?;
    export_pdf(&[&image], options, output)
}

// Two shared objects, followed by Page, Contents, Image and its indirect
// Length for each page. Object zero is the required free xref entry.
const FIRST_PAGE: usize = 3;
const PER_PAGE: usize = 4;

fn write_pdf<'a>(
    pages: impl ExactSizeIterator<Item = (&'a Image, RectI32)> + Clone,
    options: PdfOptions,
    output: impl Write,
) -> Result<(), Error> {
    let count = pages.len();
    // Bound object numbers and the xref allocation before writing the header.
    if count == 0 || count > (8_388_607 - FIRST_PAGE) / PER_PAGE {
        return Err(Error::Geometry);
    }
    for (_, area) in pages.clone() {
        options.layout(area.size)?;
    }

    let mut pdf = Pdf {
        sink: BufWriter::new(output),
        position: 0,
        offsets: Vec::with_capacity(FIRST_PAGE - 1 + count * PER_PAGE),
    };
    pdf.write_all(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n")?;
    pdf.object()?;
    writeln!(pdf, "<< /Type /Catalog /Pages 2 0 R >>\nendobj")?;
    pdf.object()?;
    write!(pdf, "<< /Type /Pages /Kids [")?;
    for i in 0..count {
        write!(pdf, "{} 0 R ", FIRST_PAGE + i * PER_PAGE)?;
    }
    writeln!(pdf, "] /Count {count} >>\nendobj")?;
    for (image, area) in pages {
        pdf.page(image, area, options.layout(area.size)?)?;
    }
    pdf.finish()
}

struct Pdf<W: Write> {
    sink: BufWriter<W>,
    position: u64,
    offsets: Vec<u64>,
}

impl<W: Write> Write for Pdf<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.sink.write(bytes)?;
        self.position += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.sink.flush()
    }
}

impl<W: Write> Pdf<W> {
    fn object(&mut self) -> Result<usize, Error> {
        // A classical xref entry has exactly ten decimal offset digits.
        if self.position > 9_999_999_999 {
            return Err(Error::Geometry);
        }
        self.offsets.push(self.position);
        let id = self.offsets.len();
        writeln!(self, "{id} 0 obj")?;
        Ok(id)
    }

    fn page(&mut self, image: &Image, area: RectI32, layout: Layout) -> Result<(), Error> {
        let (pw, ph) = layout.paper;
        let (w, h) = layout.drawn;
        let (x, y) = ((pw - w) / 2.0, (ph - h) / 2.0);
        let id = self.object()?;
        writeln!(
            self,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.6} {ph:.6}] \
             /Resources << /XObject << /Im0 {} 0 R >> >> /Contents {} 0 R >>\nendobj",
            id + 2,
            id + 1,
        )?;
        let content = format!("q {w:.6} 0 0 {h:.6} {x:.6} {y:.6} cm /Im0 Do Q");
        self.object()?;
        writeln!(
            self,
            "<< /Length {} >>\nstream\n{content}\nendstream\nendobj",
            content.len()
        )?;

        self.object()?;
        writeln!(
            self,
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode \
             /Length {} 0 R >>\nstream",
            area.size.width,
            area.size.height,
            id + 3,
        )?;
        // A forward reference permits a single compression pass on any Write.
        let start = self.position;
        write_rgb(image, area, &mut *self)?;
        let length = i32::try_from(self.position - start).map_err(|_| Error::Geometry)?;
        writeln!(self, "\nendstream\nendobj")?;
        self.object()?;
        writeln!(self, "{length}\nendobj")?;
        Ok(())
    }

    fn finish(mut self) -> Result<(), Error> {
        let size = self.offsets.len() + 1;
        writeln!(self.sink, "xref\n0 {size}\n0000000000 65535 f ")?;
        for offset in self.offsets {
            writeln!(self.sink, "{offset:010} 00000 n ")?;
        }
        writeln!(
            self.sink,
            "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{}\n%%EOF",
            self.position
        )?;
        self.sink.flush()?;
        Ok(())
    }
}

fn write_rgb(image: &Image, area: RectI32, output: impl Write) -> io::Result<()> {
    let mut zlib = ZlibEncoder::new(output, Compression::fast());
    let mut rgb = [[0u8; 3]; 4096];
    for row in image.local_rows(area) {
        for chunk in row.chunks(rgb.len()) {
            let dst = &mut rgb[..chunk.len()];
            for (out, &[b, g, r, a]) in dst.iter_mut().zip(chunk) {
                // BGRA is already premultiplied, so only add white's contribution.
                *out = [r, g, b].map(|v| v.saturating_add(255 - a));
            }
            zlib.write_all(dst.as_flattened())?;
        }
    }
    zlib.finish()?;
    Ok(())
}
