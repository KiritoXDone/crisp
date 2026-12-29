#![forbid(unsafe_code)]

use crate::{Availability, TranslationProvider, child, translate::guess_language};
use serde::Deserialize;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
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

struct StagedPack {
    directory: tempfile::TempDir,
    models_dir: PathBuf,
}

impl StagedPack {
    fn binary(&self) -> PathBuf {
        self.directory.path().join(if cfg!(windows) {
            "helper.exe"
        } else {
            "helper"
        })
    }

    fn stage(pack: Manifest) -> io::Result<Self> {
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
        let mut source = File::open(&pack.binary)?;
        let metadata = source.metadata()?;
        if !metadata.is_file() {
            return Err(invalid());
        }
        let mut builder = tempfile::Builder::new();
        builder.prefix("crisp-bergamot-").rand_bytes(24);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            if metadata.mode() & 0o111 == 0
                || original.dev() != metadata.dev()
                || original.ino() != metadata.ino()
            {
                return Err(invalid());
            }
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        let staged = Self {
            directory: builder.tempdir()?,
            models_dir: pack.models_dir,
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let dir = fs::symlink_metadata(staged.directory.path())?;
            if !dir.is_dir()
                || dir.mode() & 0o777 != 0o700
                || dir.uid() != rustix::process::geteuid().as_raw()
            {
                return Err(invalid());
            }
        }
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut copy = options.open(staged.binary())?;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = [0; 32 * 1024];
        loop {
            let n = source.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
            copy.write_all(&buffer[..n])?;
        }
        if expected.is_some_and(|hash| hash != hasher.finalize()) {
            return Err(invalid());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            copy.set_permissions(fs::Permissions::from_mode(0o500))?;
            let meta = copy.metadata()?;
            if meta.mode() & 0o777 != 0o500
                || meta.nlink() != 1
                || meta.uid() != rustix::process::geteuid().as_raw()
            {
                return Err(invalid());
            }
        }
        // Close the writer before exec. TempDir removes even a partial copy
        // on a failed check, spawn error, timeout or normal return.
        drop(copy);
        Ok(staged)
    }
}

pub struct BergamotPackProvider {
    pub pack_dir: PathBuf,
    pub timeout: Duration,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Bergamot pack or checksum",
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
            pack_dir: pack_dir.into(),
            timeout: Duration::from_secs(20),
        }
    }

    fn load(&self, source: &str, target: &str) -> io::Result<StagedPack> {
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
        if pack.schema != 1 || pack.name != "bergamot" {
            return Err(invalid());
        }
        if !pack
            .pairs
            .iter()
            .any(|(a, b)| a.eq_ignore_ascii_case(source) && b.eq_ignore_ascii_case(target))
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Unsupported Bergamot language pair",
            ));
        }
        pack.binary = inside(&root, &pack.binary)?;
        pack.models_dir = inside(&root, &pack.models_dir)?;
        StagedPack::stage(pack)
    }

    pub fn availability(&self, source: &str, target: &str) -> Availability {
        if self.load(source, target).is_ok() {
            Availability::Available
        } else {
            Availability::Unsupported
        }
    }
}

impl TranslationProvider for BergamotPackProvider {
    fn name(&self) -> &str {
        "bergamot"
    }
    fn ascii_placeholders(&self) -> bool {
        true
    }

    fn translate(&self, text: &str, source: Option<&str>, target: &str) -> io::Result<String> {
        let source = source.unwrap_or_else(|| guess_language(text));
        let pack = self.load(source, target).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "Unsupported: missing Bergamot pack files",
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
        let mut cmd = Command::new(pack.binary());
        cmd.current_dir(&self.pack_dir);
        let bytes = child::exchange(&mut cmd, input, 1 << 20, self.timeout)?;
        #[derive(Deserialize)]
        struct Reply {
            translated: String,
        }
        let reply: Reply = serde_json::from_slice(&bytes)
            .map_err(|_| io::Error::other("invalid Bergamot response"))?;
        if reply.translated.is_empty() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(reply.translated)
    }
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
        let staged = StagedPack::stage(Manifest {
            schema: 1,
            name: "bergamot".into(),
            pairs: vec![],
            binary: binary.clone(),
            models_dir: root.path().into(),
            binary_blake3: Some(blake3::hash(script).to_hex().to_string()),
        })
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
