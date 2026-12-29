//! Local vision worker. Coordinates are fractions of the original image,
//! measured from its top-left corner. OCR runs locally. Translation sends
//! masked text only to the provider explicitly supplied by the caller.
#![deny(unsafe_code)]
#![cfg_attr(not(any(target_os = "macos", windows)), forbid(unsafe_code))]

mod apple;
mod bergamot;
mod child;
mod config;
pub mod http_translate;
#[cfg(windows)]
#[allow(unsafe_code)]
mod http_windows;
mod layout;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos;
pub mod math;
mod model;
mod pii;
mod qr;
mod table;
pub mod translate;

pub use apple::{AppleTranslationProvider, apple_translation_availability};
pub use bergamot::BergamotPackProvider;
pub use config::{ProviderKind, TranslationConfig};
pub use crisp_core::Availability;
pub use http_translate::{DeepLProvider, HttpTransport, OllamaProvider, OpenAiCompatProvider};
pub use math::{MathExpression, extract_math, render_latex_svg};
pub use model::{BgraImageRef, OcrSpan, VisionCapabilities, capabilities};
pub use pii::{PiiDetection, PiiKind, detect_pii};
pub use qr::{BarcodeKind, QrContent, QrPayload};
pub use table::{ExtractedTable, extract_table};
pub use translate::{
    BlockKind, FnProvider, OfflineGlossaryProvider, SideBySideTranslation, TextBlock,
    TranslatedBlock, TranslationProvider, segment_paragraphs, translate_blocks,
    translate_paragraphs,
};

pub const NAME: &str = "vision";

#[cfg(target_os = "macos")]
pub use macos::{detect_barcodes, recognize_text};

#[cfg(not(target_os = "macos"))]
pub fn recognize_text(_: BgraImageRef<'_>, _: &[&str]) -> std::io::Result<Vec<OcrSpan>> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(not(target_os = "macos"))]
pub fn detect_barcodes(_: BgraImageRef<'_>) -> std::io::Result<Vec<QrPayload>> {
    Err(std::io::ErrorKind::Unsupported.into())
}
