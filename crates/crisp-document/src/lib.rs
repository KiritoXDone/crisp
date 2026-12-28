//! Physical-pixel annotations over a borrowed snapshot. Editing never owns pixels.
//! All rectangles are half-open, in signed desktop coordinates unless noted.
//! Use [`export_secure`], [`export_secure_beautified`] or [`export_secure_pdf`]
//! for copy/save, never the preview tile cache.
//!
//! The display pipeline supplies premultiplied BGRA8 and a unique snapshot
//! revision. Paint colors are in that same color space. The encoder omits
//! profiles and metadata, so supply sRGB pixels for an untagged sRGB PNG.
//! Keep the original and the undo stack private. Only enabled redaction
//! boxes protect pixels and OCR, regardless of cosmetic filter ordering.
//!
//! ```
//! use crisp_core::{ColorSpaceRef, PixelFormat, PointI32, RectI32, SizeU32};
//! use crisp_document::*;
//! # fn main() -> Result<(), Error> {
//! let bounds = RectI32 {
//!     origin: PointI32::default(),
//!     size: SizeU32 { width: 32, height: 16 },
//! };
//! let pixels = [255; 32 * 16 * 4];
//! let source = Snapshot::new(bounds, 128, PixelFormat::Bgra8, ColorSpaceRef::Srgb, 1, &pixels)?;
//! let mut doc = AnnotationDocument::new(bounds)?;
//! doc.apply(Command::Add {
//!     bounds,
//!     primitive: Primitive::RedactBox { enabled: true, label: None },
//!     style: Style { color: [0, 0, 0, 255], ..Style::default() },
//! })?;
//! let export = export_secure(&doc, ExportInput { source, ocr: &[], metadata: None })?;
//! let mut png = Vec::new();
//! export.write_png(&mut png)?;
//! assert!(export.verify(&doc, &[], &png)?);
//! # Ok(()) }
//! ```
//!
//! For a styled document, pass a [`BeautifySpec`] to [`export_secure_beautified`]
//! to regenerate the thumbnail and place scrubbed OCR on the final canvas.
//! For a collage, flatten each document first. [`compose_collage`],
//! [`split_image`] and [`write_split_pngs`] operate on pixels alone and have
//! no access to annotation layers. Their coordinates start at the top left.
//!
//! ```
//! use crisp_document::{BeautifyPreset, CollageOptions, Error, SecureExport, compose_collage};
//! # fn pair(a: &SecureExport, b: &SecureExport, output: impl std::io::Write) -> Result<(), Error> {
//! let options = CollageOptions {
//!     gap: 16,
//!     padding: 32,
//!     backdrop: BeautifyPreset::Ocean.backdrop(),
//!     max_dimension: Some(2048),
//!     ..Default::default()
//! };
//! let pair = compose_collage(&[a.image(), b.image()], &options)?;
//! pair.write_png(output)?;
//! # Ok(()) }
//! ```
#![forbid(unsafe_code)]

mod batch;
mod beautify;
mod collage;
mod composite;
mod damage;
mod export;
mod filters;
mod pdf;
mod render;
mod scene;
mod tiles;
mod vector;
mod watermark;

pub use batch::*;
pub use beautify::*;
pub use collage::*;
pub use damage::selection_damage;
pub use export::*;
pub use pdf::*;
pub use render::*;
pub use scene::*;
pub use tiles::*;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("empty, overflowing, or out-of-range physical geometry")]
    Geometry,
    #[error("expected a matching BGRA8 snapshot with valid dimensions and stride")]
    Snapshot,
    #[error("invalid annotation, target, or layer index")]
    Annotation,
    #[error("edit exceeds undo history budget")]
    HistoryLimit,
    #[error("tile budget cannot hold a single tile")]
    TileBudget,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Png(#[from] png::EncodingError),
}
