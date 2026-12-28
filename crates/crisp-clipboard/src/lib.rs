//! Ordered native clipboard payloads, source privacy and text transforms.
#![deny(unsafe_code)]

#[forbid(unsafe_code)]
mod backend;
#[forbid(unsafe_code)]
mod model;
#[forbid(unsafe_code)]
mod privacy;
#[forbid(unsafe_code)]
mod transform;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod macos;

pub use backend::{ClipboardBackend, MemoryClipboard};
pub use bytes::Bytes;
pub use model::{
    ClipboardSnapshot, DerivedRepresentation, ForegroundAppIdentity, IdeFocus, ImageMetadata,
    NativeRepresentation, Platform, Transfer, payload,
};
pub use transform::{Transform, transform};
