#![forbid(unsafe_code)]

use crate::{
    Availability, TranslationProvider, child, pack::StagedHelper, translate::guess_language,
};
use crisp_core::translation::offline_pack;
use serde::Deserialize;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::Command,
    time::Duration,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    name: String,
    binary: PathBuf,
    binary_blake3: Option<String>,
    models_dir: PathBuf,
    pairs: Vec<(String, String)>,
}

struct Pack {
    source: File,
    expected: Option<blake3::Hash>,
    models_dir: PathBuf,
}

impl Pack {
    fn open(pack: Manifest) -> io::Result<Self> {
        let expected = pack
            .binary_blake3
            .as_deref()
            .map(blake3::Hash::from_hex)
            .transpose()
            .map_err(|_| invalid())?;
        // Reject special files before opening (e.g. blocking FIFOs), then
        // validate the handle from which both the copy and digest are made.
        let original = fs::symlink_metadata(&pack.binary)?;
        if !original.is_file() || !pack.models_dir.is_dir() {
            return Err(invalid());
        }
        #[cfg(windows)]
        if !pack
            .binary
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
        {
            return Err(invalid());
        }
        let source = File::open(&pack.binary)?;
        let metadata = source.metadata()?;
        if !metadata.is_file() {
            return Err(invalid());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if original.dev() != metadata.dev()
                || original.ino() != metadata.ino()
                || metadata.mode() & 0o111 == 0
            {
                return Err(invalid());
            }
        }
        Ok(Self {
            source,
            expected,
            models_dir: pack.models_dir,
        })
    }

    // Opening Settings should never stage an executable or create temp files.
    fn verify(self) -> io::Result<()> {
        if let Some(expected) = self.expected {
            let mut hash = blake3::Hasher::new();
            if hash.update_reader(self.source)?.finalize() != expected {
                return Err(invalid());
            }
        }
        Ok(())
    }

    fn stage(self) -> io::Result<StagedHelper> {
        StagedHelper::new("crisp-bergamot-", self.source, self.expected)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Custom,
    Managed,
    Legacy,
}

/// User-supplied adapters and the managed engine share a JSON protocol.
/// Their manifests are stored separately, even for the same language pair.
pub struct BergamotPackProvider {
    kind: Kind,
    pub pack_dir: PathBuf,
    pub timeout: Duration,
}

/// An absent managed direction is actionable. A broken pack, a failed
/// subprocess or an unsupported source language needs a different diagnosis.
#[derive(Debug)]
pub struct MissingTranslationPack;

impl std::fmt::Display for MissingTranslationPack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Offline translation model not installed")
    }
}

impl std::error::Error for MissingTranslationPack {}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid offline translation pack or checksum",
    )
}

fn inside(root: &Path, path: &Path) -> io::Result<PathBuf> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(invalid());
    }
    let path = root.join(path).canonicalize()?;
    if !path.starts_with(root) {
        return Err(invalid());
    }
    Ok(path)
}

impl BergamotPackProvider {
    pub fn new(pack_dir: impl Into<PathBuf>) -> Self {
        Self {
            kind: Kind::Custom,
            pack_dir: pack_dir.into(),
            timeout: Duration::from_secs(20),
        }
    }

    pub fn managed(data: &Path) -> Self {
        Self {
            kind: Kind::Managed,
            ..Self::new(data.join("packs/bergamot"))
        }
    }

    pub(crate) fn legacy(data: &Path) -> Self {
        Self {
            kind: Kind::Legacy,
            ..Self::new(data.join("packs/marian"))
        }
    }

    fn load(&self, source: &str, target: &str) -> io::Result<Pack> {
        let absent = |p: &Path| {
            p.symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        };
        if self.kind == Kind::Managed && absent(&self.pack_dir) {
            return Err(io::Error::other(MissingTranslationPack));
        }
        let root = self.pack_dir.canonicalize()?;
        let manifest = inside(&root, Path::new("manifest.json"))?;
        let mut bytes = vec![];
        if !manifest.is_file() {
            return Err(invalid());
        }
        File::open(manifest)?.take(65537).read_to_end(&mut bytes)?;
        if bytes.len() > 65536 {
            return Err(invalid());
        }
        let mut pack: Manifest = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if pack.schema != 1 || pack.name != self.name() {
            return Err(invalid());
        }
        if !pack
            .pairs
            .iter()
            .any(|(a, b)| a.eq_ignore_ascii_case(source) && b.eq_ignore_ascii_case(target))
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unsupported offline language pair",
            ));
        }
        pack.binary = inside(&root, &pack.binary)?;
        pack.models_dir = inside(&root, &pack.models_dir)?;
        if self.kind != Kind::Custom {
            if pack.binary_blake3.is_none() {
                return Err(invalid());
            }
            let direction = offline_pack(target).ok_or_else(invalid)?;
            if self.kind == Kind::Managed && absent(&pack.models_dir.join(direction)) {
                // A valid managed pack may have just the opposite direction.
                // Missing files inside a present directory are corruption.
                Pack::open(pack)?.verify()?;
                return Err(io::Error::other(MissingTranslationPack));
            }
            if self.kind == Kind::Legacy {
                crate::models::check_legacy(&pack.models_dir, direction)?;
            } else {
                crate::models::check_files(&pack.models_dir, direction)?;
            }
        }
        Pack::open(pack)
    }

    pub fn availability(&self, source: &str, target: &str) -> Availability {
        if self.load(source, target).and_then(Pack::verify).is_ok() {
            Availability::Available
        } else {
            Availability::Unsupported
        }
    }
}

impl TranslationProvider for BergamotPackProvider {
    fn name(&self) -> &str {
        match self.kind {
            Kind::Legacy => "marian",
            _ => "bergamot",
        }
    }
    fn ascii_placeholders(&self) -> bool {
        true
    }

    fn local_batch(&self, target: &str) -> Option<&BergamotPackProvider> {
        let pair = offline_pack(target)?;
        (self.kind == Kind::Managed && self.pack_dir.join("models").join(pair).is_dir())
            .then_some(self)
    }

    fn translate(&self, text: &str, source: Option<&str>, target: &str) -> io::Result<String> {
        let source = source.unwrap_or_else(|| guess_language(text));
        let (source, target) = if self.kind != Kind::Custom {
            let Some(pair) = direction(text, source, target)? else {
                return Ok(text.to_owned());
            };
            pair
        } else {
            (source, target)
        };
        read_text(self.exchange(source, target, text.into())?)
    }
}

fn read_text(value: serde_json::Value) -> io::Result<String> {
    match value {
        serde_json::Value::String(s) if !s.is_empty() => Ok(s),
        _ => Err(io::ErrorKind::InvalidData.into()),
    }
}

fn direction(
    text: &str,
    source: &str,
    target: &str,
) -> io::Result<Option<(&'static str, &'static str)>> {
    let source = source.split('-').next().unwrap_or_default();
    let Some((from, target)) = offline_pack(target).and_then(|pair| pair.split_once('-')) else {
        return Err(io::ErrorKind::Unsupported.into());
    };
    if source == target || !text.chars().any(char::is_alphabetic) {
        return Ok(None);
    }
    if source != from || (source == "en" && !text.bytes().any(|b| b.is_ascii_alphabetic())) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(Some((from, target)))
}

impl BergamotPackProvider {
    // One target has exactly one managed source. Only send text in the
    // supported direction, and keep the other rows in their original slots.
    pub(crate) fn translate_many(&self, items: &mut [String], target: &str) -> io::Result<()> {
        let mut batch = Vec::new();
        let mut slots = Vec::new();
        let mut pair = None;
        for item in items {
            if let Some(languages) = direction(item, guess_language(item), target)? {
                pair = Some(languages);
                batch.push(std::mem::take(item).into());
                slots.push(item);
            }
        }
        let Some((from, to)) = pair else {
            return Ok(());
        };
        let serde_json::Value::Array(replies) =
            self.exchange(from, to, serde_json::Value::Array(batch))?
        else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        if replies.len() != slots.len() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        for (slot, reply) in slots.into_iter().zip(replies) {
            *slot = read_text(reply)?;
        }
        Ok(())
    }

    fn exchange(
        &self,
        source: &str,
        target: &str,
        text: serde_json::Value,
    ) -> io::Result<serde_json::Value> {
        let pack = self.load(source, target).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Missing offline translation pack files",
                )
            } else {
                e
            }
        })?;
        let mut input = serde_json::to_vec(&serde_json::json!({
            "source": source, "target": target, "text": text,
            "models_dir": pack.models_dir.to_str().ok_or_else(invalid)?,
        }))?;
        input.push(b'\n');
        if input.len() > 1 << 20 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let staged = pack.stage()?;
        let mut cmd = Command::new(staged.binary());
        cmd.current_dir(&self.pack_dir);
        let bytes = child::exchange(&mut cmd, input, 1 << 20, self.timeout)?;
        #[derive(Deserialize)]
        struct Reply {
            translated: serde_json::Value,
        }
        let reply: Reply = serde_json::from_slice(&bytes)
            .map_err(|_| io::Error::other("invalid offline translation response"))?;
        Ok(reply.translated)
    }
}

#[test]
fn only_missing_supported_directions_request_an_install() {
    let dir = tempfile::tempdir().unwrap();
    let managed = BergamotPackProvider::managed(dir.path());
    let needs_setup = |text: &str, target: &str| {
        managed.translate(text, None, target).is_err_and(|e| {
            e.get_ref()
                .is_some_and(|cause| cause.is::<MissingTranslationPack>())
        })
    };
    assert!(needs_setup("A train is coming.", "zh-Hans"));
    assert!(needs_setup("下一班车", "en-GB"));
    assert!(!needs_setup("The next train", "en"));
    assert!(!needs_setup("1234", "zh"));
    assert!(!needs_setup("日本語の文章", "zh"));
    assert!(!needs_setup("Пример", "zh"));
    assert!(!needs_setup("Hello", "fr"));
    // Invalid metadata is not a request to overwrite user files.
    fs::create_dir_all(managed.pack_dir.join("models")).unwrap();
    fs::write(managed.pack_dir.join("manifest.json"), b"{}").unwrap();
    assert!(!needs_setup("Hello", "zh"));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn replacing_the_pack_after_validation_cannot_change_the_executed_bytes() {
        let root = tempfile::tempdir().unwrap();
        let binary = root.path().join("translator");
        let script = b"#!/bin/sh\nprintf verified";
        fs::write(&binary, script).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let staged = Pack::open(Manifest {
            schema: 1,
            name: "bergamot".into(),
            pairs: vec![],
            binary: binary.clone(),
            models_dir: root.path().into(),
            binary_blake3: Some(blake3::hash(script).to_hex().to_string()),
        })
        .unwrap()
        .stage()
        .unwrap();
        fs::write(&binary, b"#!/bin/sh\nprintf replaced").unwrap();
        let path = staged.binary();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o500);
        assert_eq!(
            path.parent()
                .unwrap()
                .metadata()
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(Command::new(&path).output().unwrap().stdout, b"verified");
        drop(staged);
        assert!(!path.parent().unwrap().exists());
    }
}
