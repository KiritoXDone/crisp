//! Disk-backed vertical scrolling capture.
#![forbid(unsafe_code)]

mod frame;
mod scroll;

pub use frame::BgraFrame;
pub use scroll::{Alignment, AlignmentError, Chrome, ScrollStitcher, StitchError, StitchUpdate};
