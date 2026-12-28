use std::fs::{self, File};
use std::io::{ErrorKind, Seek, Write};
use std::path::{Path, PathBuf};

use crate::{Error, Hash, Result};

pub(crate) struct Store(PathBuf);

impl Store {
    pub fn new(path: PathBuf) -> Result<Self> {
        private_dir(&path)?;
        Ok(Self(path))
    }

    pub fn publish(&self, bytes: &[u8]) -> Result<Hash> {
        let hash = blake3::hash(bytes);
        let path = self.0.join(hash.to_hex().as_str());
        if path.try_exists()? {
            self.open(hash)?;
            return Ok(hash);
        }
        // The history lock serializes deduplication, publication and GC.
        // Never expose an incomplete file, even if SQLite rolls back later.
        let mut tmp = tempfile::Builder::new()
            .prefix(".pending-")
            .tempfile_in(&self.0)?;
        tmp.write_all(bytes)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(&self.0)?.sync_all()?;
        Ok(hash)
    }

    pub fn open(&self, hash: Hash) -> Result<File> {
        let mut file = File::open(self.0.join(hash.to_hex().as_str()))?;
        if blake3::Hasher::new().update_reader(&mut file)?.finalize() != hash {
            return Err(Error::CorruptBlob(hash));
        }
        file.rewind()?;
        Ok(file)
    }

    pub fn collect(&self, mut referenced: impl FnMut(Hash) -> Result<bool>) -> Result<usize> {
        let mut removed = 0;
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Ok(hash) = Hash::from_hex(name) {
                if referenced(hash)? {
                    continue;
                }
            } else if !name.starts_with(".pending-") {
                continue;
            }
            match fs::remove_file(entry.path()) {
                Ok(()) => removed += 1,
                Err(error) if error.kind() == ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(removed)
    }
}

pub(crate) fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn published_name_only_exposes_complete_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().to_owned())?;
        let data = vec![0x5au8; 512 * 1024];
        let expected = blake3::hash(&data);
        let path = dir.path().join(expected.to_hex().as_str());
        std::thread::scope(|scope| -> Result<()> {
            let writer = scope.spawn(|| store.publish(&data));
            while !writer.is_finished() {
                if path.try_exists()? {
                    let mut file = File::open(&path)?;
                    assert_eq!(file.metadata()?.len(), data.len() as u64);
                    let mut result = Vec::new();
                    file.read_to_end(&mut result)?;
                    assert_eq!(result, data);
                    break;
                }
                std::thread::yield_now();
            }
            assert_eq!(writer.join().unwrap()?, expected);
            Ok(())
        })?;
        assert_eq!(fs::read(path)?, data);
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
