//! Local vision worker. Coordinates are fractions of the original image,
//! measured from its top-left corner. No image or detection leaves the device.
#![forbid(unsafe_code)]

mod model;
mod pii;
mod table;

pub use model::OcrSpan;
pub use pii::{PiiDetection, PiiKind, detect_pii};
pub use table::{ExtractedTable, extract_table};

pub const NAME: &str = "vision";
