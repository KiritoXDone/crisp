#![forbid(unsafe_code)]

use crate::{Availability, TranslationProvider};
use std::io;

/// A missing source on a status probe assumes English (Chinese for an English target).
pub fn apple_translation_availability(source: Option<&str>, target: &str) -> Availability {
    match run(source, target, None) {
        Ok(_) => Availability::Available,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Availability::NeedsUserGesture,
        Err(_) => Availability::Unsupported,
    }
}

#[cfg(target_os = "macos")]
use crate::macos::apple_translation as run;

#[cfg(not(target_os = "macos"))]
fn run(_: Option<&str>, _: &str, _: Option<&str>) -> io::Result<String> {
    Err(io::ErrorKind::Unsupported.into())
}

#[derive(Clone, Copy, Default)]
pub struct AppleTranslationProvider;

impl TranslationProvider for AppleTranslationProvider {
    fn name(&self) -> &str {
        "apple"
    }

    fn ascii_placeholders(&self) -> bool {
        true
    }

    fn translate(&self, text: &str, source: Option<&str>, target: &str) -> io::Result<String> {
        run(source, target, Some(text))
    }
}
