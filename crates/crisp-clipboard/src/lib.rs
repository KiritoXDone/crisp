//! Ordered native clipboard payloads and foreground-aware screenshot projection.
//! The agent serializes clipboard, foreground and confirmed IDE focus events here.
//!
//! Apply [ClipboardSnapshot::privacy_policy] before persisting, deriving or
//! syncing content. Feed OS sequence notifications to [SmartPasteCoordinator::ownership]
//! and app activations or IDE focus changes to [SmartPasteCoordinator::on_foreground_changed].
//! Each notification needs a fresh identity. For extension-only dispatch use
//! [SmartPasteCoordinator::bridge_path] with the exact token from the copy.
//!
//! AppKit exposes separate change-count and clear operations. A competing write
//! in that window can be detected only after clearing. The backend stages data
//! first, checks the sequence on both sides and never retries a lost claim.
#![deny(unsafe_code)]

#[forbid(unsafe_code)]
mod backend;
#[forbid(unsafe_code)]
mod model;
#[forbid(unsafe_code)]
mod privacy;
#[forbid(unsafe_code)]
mod projection;
#[forbid(unsafe_code)]
pub mod rules;
#[forbid(unsafe_code)]
mod store;
#[forbid(unsafe_code)]
mod transform;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
pub mod macos;

#[cfg(any(windows, test))]
mod win_formats;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod windows;

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(any(target_os = "linux", test))]
mod linux_transfer;
#[cfg(any(target_os = "linux", all(test, unix)))]
pub mod wayland;
#[cfg(any(target_os = "linux", all(test, unix)))]
mod wayland_wire;
#[cfg(any(target_os = "linux", test))]
mod x11_transfer;

pub use backend::{ClipboardBackend, MemoryClipboard};
pub use bytes::Bytes;
#[cfg(target_os = "linux")]
pub use linux::{LinuxClipboard, WaylandClipboard, X11Clipboard};
pub use model::{
    ClipboardSnapshot, DerivedRepresentation, ForegroundAppIdentity, IdeFocus, ImageMetadata,
    NativeRepresentation, Platform, Transfer, payload,
};
pub use projection::{
    ClipboardOwnershipToken, PasteOutcome, PathStyle, Screenshot, SmartPasteCoordinator,
};
pub use rules::*;
pub use store::{PNG_TTL, TempPngStore};
pub use transform::{TextTransform, Transform, apply_transform, transform};
