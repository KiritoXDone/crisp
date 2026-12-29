#![forbid(unsafe_code)]

use crate::{Availability, TranslationProvider, child, translate::guess_language};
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

    fn load(&self, source: &str, target: &str) -> io::Result<Manifest> {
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
        let meta = fs::metadata(&pack.binary)?;
        if !meta.is_file() || !pack.models_dir.is_dir() {
            return Err(invalid());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                return Err(invalid());
            }
        }
        #[cfg(windows)]
        if !pack
            .binary
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
        {
            return Err(invalid());
        }
        if let Some(hash) = &pack.binary_blake3 {
            let expected = blake3::Hash::from_hex(hash).map_err(|_| invalid())?;
            let mut hasher = blake3::Hasher::new();
            io::copy(&mut File::open(&pack.binary)?, &mut hasher)?;
            if hasher.finalize() != expected {
                return Err(invalid());
            }
        }
        Ok(pack)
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
        let mut cmd = Command::new(&pack.binary);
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
