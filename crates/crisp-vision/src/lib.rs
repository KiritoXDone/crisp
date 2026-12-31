//! Local vision worker. Coordinates are fractions of the original image,
//! measured from its top-left corner. OCR runs locally. Translation sends
//! masked text only to the provider explicitly supplied by the caller.
#![deny(unsafe_code)]
#![cfg_attr(not(any(target_os = "macos", windows)), forbid(unsafe_code))]

mod apple;
mod bergamot;
mod child;
mod config;
mod download;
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
pub mod models;
mod ocr_pack;
mod pack;
mod pii;
mod qr;
mod scan;
mod table;
pub mod translate;
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows;
#[cfg(any(windows, test))]
mod windows_abi;

#[cfg(windows)]
pub use windows::windows_ocr_availability;
#[cfg(not(windows))]
pub fn windows_ocr_availability() -> Availability {
    Availability::Unsupported
}

pub use apple::{AppleTranslationProvider, apple_translation_availability};
pub use bergamot::{BergamotPackProvider, MissingTranslationPack};
pub use config::{ProviderKind, TranslationConfig};
pub use crisp_core::Availability;
pub use http_translate::{DeepLProvider, HttpTransport, OllamaProvider, OpenAiCompatProvider};
pub use math::{MathExpression, extract_math, render_latex_svg};
pub use model::{BgraImageRef, OcrSpan, VisionCapabilities, capabilities};
pub use ocr_pack::{OcrPackManifest, OcrPackProvider, needs_ocr_install, ocr_pack_availability};
pub use pii::{PiiDetection, PiiKind, detect_pii};
pub use qr::{BarcodeKind, QrContent, QrPayload};
pub use scan::detect_qr;
pub use table::{ExtractedTable, extract_table};
pub use translate::{
    BlockKind, FnProvider, OfflineGlossaryProvider, SideBySideTranslation, TextBlock,
    TranslatedBlock, TranslationProvider, segment_paragraphs, translate_blocks,
    translate_paragraphs,
};

pub const NAME: &str = "vision";

/// Recognize text locally in reading order. Only an explicit pack override
/// takes priority over system recognition. Windows tries the hinted
/// languages, a matching pack, then the user profile. Windows words have
/// confidence 0.0 because the native API does not expose a score.
pub fn recognize_text(
    image: BgraImageRef<'_>,
    languages: &[&str],
) -> std::io::Result<Vec<OcrSpan>> {
    #[cfg(any(target_os = "macos", windows))]
    if let Some(path) = std::env::var_os("CRISP_OCR_PACK_DIR") {
        match OcrPackProvider::from_dir(path).recognize_text(image, languages) {
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {}
            result => return result,
        }
    }
    #[cfg(target_os = "macos")]
    {
        match macos::recognize_text(image, languages) {
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {
                OcrPackProvider::discover()?.recognize_text(image, languages)
            }
            result => result,
        }
    }
    #[cfg(windows)]
    {
        match windows::recognize_text(image, languages) {
            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {}
            result => return result,
        }
        // Prefer a pack matching explicit hints to an unrelated profile language.
        match OcrPackProvider::discover().and_then(|p| p.recognize_text(image, languages)) {
            Err(e) if !languages.is_empty() && e.kind() == std::io::ErrorKind::Unsupported => {
                windows::recognize_text(image, &[])
            }
            result => result,
        }
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    OcrPackProvider::discover()?.recognize_text(image, languages)
}

/// Standard QR is always decoded locally. Other symbologies are optional.
pub fn detect_barcodes(image: BgraImageRef<'_>) -> std::io::Result<Vec<QrPayload>> {
    let mut codes = detect_qr(image)?;
    #[cfg(target_os = "macos")]
    let extra = macos::detect_barcodes(image);
    #[cfg(not(target_os = "macos"))]
    let extra = OcrPackProvider::discover().and_then(|pack| pack.detect_barcodes(image));
    match extra {
        Ok(other) => {
            for q in other {
                // A custom barcode adapter may also recognize a difficult QR.
                if q.kind != BarcodeKind::Qr || !scan::duplicate(&codes, &q.raw, q.x, q.y, q.w, q.h)
                {
                    codes.push(q);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::Unsupported => {}
        Err(e) if codes.is_empty() => return Err(e),
        Err(e) => eprintln!("optional barcode decoder unavailable ({:?})", e.kind()),
    }
    Ok(codes)
}
