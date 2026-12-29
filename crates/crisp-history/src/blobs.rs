use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::{BlobBytes, Error, Hash, Result, VaultKey, vault::BlobCipher};

pub(crate) struct Store {
    directory: PathBuf,
    cipher: Option<BlobCipher>,
}

impl Store {
    pub fn new(path: PathBuf) -> Result<Self> {
        private_dir(&path)?;
        Ok(Self {
            directory: path,
            cipher: None,
        })
    }

    pub fn encrypted(path: PathBuf, key: Arc<VaultKey>, domain: &'static str) -> Result<Self> {
        let mut store = Self::new(path)?;
        store.cipher = Some(BlobCipher { key, domain });
        Ok(store)
    }

    pub fn publish(&self, bytes: &[u8]) -> Result<Hash> {
        let hash = blake3::hash(bytes);
        let path = self.directory.join(hash.to_hex().as_str());
        if path.try_exists()? {
            if self.cipher.is_some() {
                self.read(hash)?;
            } else {
                self.open(hash)?;
            }
            return Ok(hash);
        }
        // The history lock serializes deduplication, publication and GC.
        // Never expose an incomplete file, even if SQLite rolls back later.
        let mut tmp = tempfile::Builder::new()
            .prefix(".pending-")
            .tempfile_in(&self.directory)?;
        if let Some(cipher) = &self.cipher {
            cipher.write(tmp.as_file_mut(), hash, bytes)?;
        } else {
            tmp.write_all(bytes)?;
        }
        tmp.as_file().sync_all()?;
        tmp.persist(path).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(hash)
    }

    pub fn open(&self, hash: Hash) -> Result<File> {
        if self.cipher.is_some() {
            return Err(Error::Invalid("vault requires read_blob or read_thumbnail"));
        }
        let mut file = File::open(self.directory.join(hash.to_hex().as_str()))?;
        if blake3::Hasher::new().update_reader(&mut file)?.finalize() != hash {
            return Err(Error::CorruptBlob(hash));
        }
        file.rewind()?;
        Ok(file)
    }

    pub fn read(&self, hash: Hash) -> Result<BlobBytes> {
        if let Some(cipher) = &self.cipher {
            let file = File::open(self.directory.join(hash.to_hex().as_str()))?;
            return cipher.read(file, hash);
        }
        let mut file = self.open(hash)?;
        let len = file
            .metadata()?
            .len()
            .try_into()
            .map_err(|_| Error::CorruptBlob(hash))?;
        let mut result = BlobBytes::new(len)?;
        file.read_exact(result.bytes_mut())?;
        Ok(result)
    }

    pub fn collect(&self, mut referenced: impl FnMut(Hash) -> Result<bool>) -> Result<usize> {
        let mut removed = 0;
        for entry in fs::read_dir(&self.directory)? {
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
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.is_symlink() {
        return Err(Error::Invalid("history requires a real directory"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // The kernel assigns our effective UID to a fresh anonymous file.
        // Compare that UID without trusting environment variables or using FFI.
        if meta.mode() & 0o7777 != 0o700 || meta.uid() != tempfile::tempfile()?.metadata()?.uid() {
            return Err(Error::Invalid(
                "history requires an owner-only 0700 directory",
            ));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(Error::Invalid(
                "history cannot use a directory reparse point",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn published_name_only_exposes_complete_bytes() -> Result<()> {
        let dir = crate::common::private_tempdir()?;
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
