//! Explicit single-file drag gestures. This adapter never writes the clipboard.
use crate::{Availability, CaptureError};
use std::{io, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragOutRequest {
    pub file_path: PathBuf,
    pub mime_type: String,
}

impl DragOutRequest {
    /// Require a local, regular file and a concrete type/subtype without
    /// parameters. Reject controls before any path is passed to native code.
    pub fn validate(&self) -> io::Result<()> {
        let token = |s: &str| {
            !s.is_empty()
                && s.len() <= 127
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b))
        };
        if !self.file_path.is_absolute()
            || self
                .file_path
                .to_string_lossy()
                .chars()
                .any(char::is_control)
            || !self
                .mime_type
                .split_once('/')
                .is_some_and(|(a, b)| token(a) && token(b))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if !self.file_path.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(())
    }

    /// One local file URI for the X11 text/uri-list target. Encode native
    /// path bytes without a lossy Unicode conversion or shell interpretation.
    #[cfg(unix)]
    pub fn uri_list(&self) -> io::Result<String> {
        use std::{fmt::Write, os::unix::ffi::OsStrExt};
        self.validate()?;
        let mut out = String::from("file://");
        for &byte in self.file_path.as_os_str().as_bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
                out.push(char::from(byte));
            } else {
                write!(out, "%{byte:02X}").unwrap();
            }
        }
        out.push_str("\r\n");
        Ok(out)
    }
}

#[cfg(any(target_os = "macos", windows))]
pub type DragOutHandler = fn(&DragOutRequest) -> Result<(), CaptureError>;

#[cfg(any(target_os = "macos", windows))]
thread_local! {
    static HOST: std::cell::Cell<Option<DragOutHandler>> = const { std::cell::Cell::new(None) };
}

/// Install the UI thread's CPUI DragOut dispatch function, returning the
/// previous one. Clear it at host teardown. No CPUI types enter the agent.
#[cfg(any(target_os = "macos", windows))]
pub fn set_drag_out_handler(handler: Option<DragOutHandler>) -> Option<DragOutHandler> {
    HOST.replace(handler)
}

/// Backend support only. Starting a drag still requires an active gesture.
pub fn drag_out_availability() -> Availability {
    #[cfg(any(target_os = "macos", windows))]
    {
        Availability::Available
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux::xdnd::availability()
    }
}

/// Invoke from the UI's drag gesture. On macOS and Windows the registered
/// host dispatches CPUI DragOut::files. X11 runs a bounded synchronous XDND
/// exchange, so call it off the UI event loop while button 1 is down.
pub fn start_drag_out(req: &DragOutRequest) -> Result<(), CaptureError> {
    #[cfg(any(target_os = "macos", windows))]
    {
        req.validate()?;
        let handler = HOST
            .get()
            .ok_or(CaptureError::Unavailable(Availability::NeedsUserGesture))?;
        handler(req)
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux::xdnd::start(&req.uri_list()?)
    }
}
