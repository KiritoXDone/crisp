//! Physical-pixel region selection and disk-backed vertical scrolling capture.
#![forbid(unsafe_code)]

mod edges;
mod frame;
mod scroll;
mod session;

pub use edges::{detect_edge_box, detect_edge_boxes, has_visual_boundary};
pub use frame::BgraFrame;
pub use scroll::{Alignment, AlignmentError, Chrome, ScrollStitcher, StitchError, StitchUpdate};
pub use session::{Candidate, CaptureSession, Detection, DetectionId, Direction, Monitor};
