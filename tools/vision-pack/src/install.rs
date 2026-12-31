use crate::Result;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File},
    io::{self, Read},
    path::Path,
};

#[derive(Deserialize)]
struct Resource<'a> {
    file: &'a str,
    url: &'a str,
    #[serde(borrow)]
    gzip: Option<FileSpec<'a>>,
    #[serde(flatten, borrow)]
    installed: FileSpec<'a>,
}

#[derive(Deserialize)]
struct FileSpec<'a> {
    size: u64,
    sha256: &'a str,
}

fn resources() -> Result<Vec<Resource<'static>>> {
    Ok(serde_json::from_str(include_str!("../models.json"))?)
}

impl FileSpec<'_> {
    fn read(&self, path: &Path) -> Result<Vec<u8>> {
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() != self.size {
            return Err("incomplete model file".into());
        }
        let f = File::open(path)?;
        if !f.metadata()?.is_file() || f.metadata()?.len() != self.size {
            return Err("incomplete model file".into());
        }
        let mut data = Vec::with_capacity(self.size as usize);
        f.take(self.size + 1).read_to_end(&mut data)?;
        if format!("{:x}", Sha256::digest(&data)) != self.sha256 {
            return Err("model checksum mismatch".into());
        }
        Ok(data)
    }
}

impl Resource<'_> {
    fn install(&self, models: &Path, cache: Option<&Path>) -> Result<()> {
        let path = models.join(self.file);
        fs::create_dir_all(path.parent().unwrap())?;
        let Some(archive) = &self.gzip else {
            if let Some(dir) = cache {
                fs::write(&path, self.installed.read(&dir.join(self.file))?)?;
            } else {
                download::https(self.url, &path, self.installed.size)?;
                self.installed.read(&path)?;
            }
            return Ok(());
        };

        // Offline caches accept the original .gz or the exact expanded file.
        // A corrupt archive must never fall through to another source.
        let compressed = if let Some(dir) = cache {
            let source = dir.join(format!("{}.gz", self.file));
            match source.symlink_metadata() {
                Ok(_) => archive.read(&source)?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::write(path, self.installed.read(&dir.join(self.file))?)?;
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            }
        } else {
            let temp = models.join("download.gz");
            download::https(self.url, &temp, archive.size)?;
            let bytes = archive.read(&temp)?;
            fs::remove_file(temp)?;
            bytes
        };
        // Authenticate the compressed bytes first. Use a fixed destination
        // (ignore any filename in the gzip header) and cap the output too.
        let decoder = flate2::read::GzDecoder::new(compressed.as_slice());
        let mut out = File::create_new(&path)?;
        let bytes = io::copy(&mut decoder.take(self.installed.size + 1), &mut out)?;
        if bytes != self.installed.size {
            return Err("unexpected decompressed model size".into());
        }
        drop(out);
        drop(compressed);
        self.installed.read(&path)?;
        Ok(())
    }
}

// The verifier and model loader consume exactly the same bytes.
pub fn model(root: &Path, name: &str) -> Result<Vec<u8>> {
    let entry = resources()?
        .into_iter()
        .find(|r| r.file == name)
        .ok_or("unknown model")?;
    entry.installed.read(&root.join(name))
}

fn selected(kind: &str, resource: &Resource<'_>) -> bool {
    match kind {
        "ocr" => resource.file.starts_with("paddle"),
        "translate" => !resource.file.starts_with("paddle"),
        _ => resource
            .file
            .split_once('/')
            .is_some_and(|(pair, _)| pair == kind),
    }
}

pub fn run(kind: &str, data: &Path, cache: Option<&Path>) -> Result<()> {
    let (name, mut manifest) = match kind {
        "ocr" => ("ppocr", serde_json::json!({"languages":["zh","en"]})),
        // The manifest describes engine capabilities. The presence of each
        // verified model directory determines which directions are installed.
        "translate" | "en-zh" | "zh-en" => (
            "bergamot",
            serde_json::json!({"pairs":[["en","zh"],["zh","en"]]}),
        ),
        _ => return Err("expected ocr, translate, en-zh or zh-en".into()),
    };
    let file = if cfg!(windows) {
        "engine.exe"
    } else {
        "engine"
    };
    let engine = env::current_exe()?;
    let hash_binary = |path: &Path| -> Result<blake3::Hash> {
        if !path.symlink_metadata()?.is_file() {
            return Err("invalid engine".into());
        }
        let mut hash = blake3::Hasher::new();
        hash.update_reader(File::open(path)?)?;
        Ok(hash.finalize())
    };
    manifest["schema"] = 1.into();
    manifest["name"] = name.into();
    manifest["models_dir"] = "models".into();
    manifest["binary"] = file.into();

    let parent = data.join("packs");
    let dest = parent.join(name);
    let files = resources()?;
    let mut missing = None;
    if dest.try_exists()? {
        // A retry of "install all" after a partial download should reuse
        // completed packs without overwriting unrelated files or using HTTPS.
        let metadata = dest.join("manifest.json");
        let meta = metadata.symlink_metadata()?;
        if !dest.symlink_metadata()?.is_dir() || !meta.is_file() || meta.len() > 65536 {
            return Err("invalid model directory".into());
        }
        // A new translation runtime also changes the standalone OCR engine's
        // release hash. An already complete pack can stay on its own version.
        // Check its manifest and every requested file, never run its binary.
        let installed_hash = hash_binary(&dest.join(file))?;
        manifest["binary_blake3"] = installed_hash.to_hex().as_str().into();
        if serde_json::from_slice::<serde_json::Value>(&fs::read(metadata)?)? != manifest {
            return Err("unrecognized model directory, move it aside before reinstalling".into());
        }
        let installed = dest.join("models");
        if !installed.symlink_metadata()?.is_dir() {
            return Err("invalid model directory".into());
        }
        for r in files.iter().filter(|r| selected(kind, r)) {
            let (folder, _) = r.file.split_once('/').ok_or("invalid model path")?;
            match installed.join(folder).symlink_metadata() {
                Ok(meta) if meta.is_dir() => {
                    r.installed.read(&installed.join(r.file))?;
                }
                Err(e) if kind != "ocr" && e.kind() == std::io::ErrorKind::NotFound => {
                    if missing.is_some_and(|other| other != folder) {
                        return Err("incomplete translation pack".into());
                    }
                    missing = Some(folder);
                }
                _ => return Err("invalid model subdirectory".into()),
            }
        }
        if missing.is_none() {
            return Ok(());
        }
        // Only extend a pack whose engine is the pinned installer itself.
        if installed_hash != hash_binary(&engine)? {
            return Err("translation engine version mismatch".into());
        }
    }
    // OCR may be the very first operation on a new profile. History and
    // preferences must be able to open it even after a failed download.
    let mut dirs = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dirs.mode(0o700);
    }
    dirs.recursive(true).create(&parent)?;
    let tmp = tempfile::Builder::new()
        .prefix(".vision-")
        .tempdir_in(&parent)?;
    let models = tmp.path().join("models");
    for r in files
        .iter()
        .filter(|r| selected(missing.unwrap_or(kind), r))
    {
        r.install(&models, cache)?;
    }
    if let Some(pair) = missing {
        // Adding the other direction must never rewrite the first one. The
        // existing engine stays usable even if this download fails.
        fs::rename(models.join(pair), dest.join("models").join(pair))?;
        return Ok(());
    }
    fs::copy(engine, tmp.path().join(file))?;
    manifest["binary_blake3"] = hash_binary(&tmp.path().join(file))?
        .to_hex()
        .as_str()
        .into();
    fs::write(
        tmp.path().join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    // Publish the entire pack only after all files have passed validation.
    fs::rename(tmp.path(), dest)?;
    Ok(())
}

#[path = "../../../crates/crisp-vision/src/download.rs"]
mod download;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_direction_never_pulls_in_ocr_or_the_reverse_model() {
        let files = resources().unwrap();
        for (pair, count, bytes) in [("en-zh", 4, 36_745_493), ("zh-en", 3, 49_932_172)] {
            let entries: Vec<_> = files.iter().filter(|r| selected(pair, r)).collect();
            assert_eq!(entries.len(), count);
            assert!(entries.iter().all(|r| r.file.starts_with(pair)));
            assert_eq!(
                entries
                    .iter()
                    .map(|r| r.gzip.as_ref().unwrap().size)
                    .sum::<u64>(),
                bytes
            );
        }
        assert!(files.iter().all(|r| selected("translate", r)
            == (selected("en-zh", r) || selected("zh-en", r))));
    }

    #[test]
    fn both_gzip_and_expanded_bytes_must_match_their_pins() {
        use flate2::{Compression, write::GzEncoder};
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let models = tmp.path().join("stage");
        fs::create_dir_all(cache.join("en-zh")).unwrap();
        let data = b"verified vocabulary";
        let mut encoder = GzEncoder::new(vec![], Compression::fast());
        encoder.write_all(data).unwrap();
        let gz = encoder.finish().unwrap();
        let file = "en-zh/vocab";
        let compressed = cache.join(format!("{file}.gz"));
        fs::write(cache.join(file), data).unwrap();
        let digest = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        let hash = digest(data);
        let gz_hash = digest(&gz);
        let mut r = Resource {
            file,
            url: "https://invalid.test/unreachable",
            gzip: Some(FileSpec {
                size: gz.len() as u64,
                sha256: &gz_hash,
            }),
            installed: FileSpec {
                size: data.len() as u64,
                sha256: &hash,
            },
        };
        let dest = models.join(file);
        r.install(&models, Some(&cache)).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), data);
        fs::remove_file(&dest).unwrap();
        fs::write(&compressed, vec![0; gz.len()]).unwrap();
        assert!(r.install(&models, Some(&cache)).is_err());
        assert!(!dest.exists());
        fs::write(&compressed, &gz).unwrap();
        r.install(&models, Some(&cache)).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), data);
        fs::remove_file(&dest).unwrap();
        r.installed.sha256 = &gz_hash;
        assert!(r.install(&models, Some(&cache)).is_err());
        fs::remove_file(&dest).unwrap();
        r.installed.size = 2;
        assert!(r.install(&models, Some(&cache)).is_err());
        assert!(fs::metadata(&dest).unwrap().len() <= 3);
    }

    #[test]
    fn offline_setup_fails_closed_without_touching_existing_files() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let resource = &resources().unwrap()[0];
        let bad = cache.join(resource.file);
        fs::create_dir_all(bad.parent().unwrap()).unwrap();
        // A same-length file still needs to pass the digest check.
        File::create(&bad)
            .unwrap()
            .set_len(resource.installed.size)
            .unwrap();
        let data = root.path().join("fresh");
        let install = || run("ocr", &data, Some(&cache));
        assert!(install().unwrap_err().to_string().contains("checksum"));
        let packs = data.join("packs");
        #[cfg(unix)]
        for path in [&data, &packs] {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o700);
        }
        assert_eq!(fs::read_dir(&packs).unwrap().count(), 0);
        let existing = packs.join("ppocr");
        fs::create_dir(&existing).unwrap();
        let manifest = existing.join("manifest.json");
        fs::write(&manifest, b"{}").unwrap();
        assert!(install().is_err());
        assert_eq!(fs::read(manifest).unwrap(), b"{}");
        assert!(run("unknown", root.path(), Some(&cache)).is_err());
    }

    #[test]
    fn catalog_uses_immutable_public_model_revisions_and_relative_paths() {
        let mut paths = std::collections::BTreeSet::new();
        for r in resources().unwrap() {
            assert!(paths.insert(r.file));
            assert!(r.file.split('/').all(|s| !matches!(s, "" | "." | "..")));
            if let Some(ref archive) = r.gzip {
                assert!(r.url.starts_with("https://storage.googleapis.com/moz-fx-translations-data--303e-prod-translations-data/models/"));
                assert!(r.url.ends_with(".gz"));
                assert!(archive.size > 0 && archive.size < r.installed.size);
                assert_eq!(archive.sha256.len(), 64);
                assert!(archive.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            } else {
                assert!(r.url.starts_with("https://huggingface.co/"));
                let revision = r
                    .url
                    .split_once("/resolve/")
                    .unwrap()
                    .1
                    .split('/')
                    .next()
                    .unwrap();
                assert_eq!(revision.len(), 40);
                assert!(revision.bytes().all(|b| b.is_ascii_hexdigit()));
            }
            assert!(r.installed.size > 0 && r.installed.size < 64 * 1024 * 1024);
            assert_eq!(r.installed.sha256.len(), 64);
            assert!(r.installed.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        }
    }
}
