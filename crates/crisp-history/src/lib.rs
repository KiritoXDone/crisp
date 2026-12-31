//! Agent-owned history. Open one [History] per private directory. Payloads
//! are immutable: edits and OCR create new events with a provenance parent.
//!
//! Supply native bytes and search projections separately. The index includes
//! derived text, portable plain text, and OCR. Native formats are opaque.
//! [History::get] and [History::search] hide expired events immediately.
//! Call [History::prune] periodically to delete them and reclaim disk space.
//!
//! [Search::new] matches word prefixes and contiguous CJK sequences. Use
//! [SearchMode::Substring] for literal fragments inside identifiers. Literal
//! searches under three characters outside CJK scan the stored search text.
//! Results sort by exact text, leading text, use count, recency, then event
//! ID. Set [Search::after] to the last hit's cursor for the next page.
#![forbid(unsafe_code)]

mod blobs;
mod collections;
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;
mod model;
mod organization;
mod preview;
mod search;
mod semantic;
mod storage;
mod timeline;
pub mod vault;
mod vault_db;

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

pub use blake3::Hash;
use blobs::Store;
pub use crisp_core::{EventId, HistoryCollection, PrivacyPolicy};
pub use model::*;
pub use preview::EventPreview;
use rusqlite::Connection;
pub use search::{Cursor, Search, SearchHit, SearchMode, SearchScope};
pub use vault::{BlobBytes, EncryptedBlobStore, VaultKey};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("history persistence is forbidden by privacy policy")]
    Excluded,
    #[error("vault authentication failed")]
    Authentication,
    #[error("history directory already has a writer")]
    WriterBusy,
    #[error("unsupported history schema version {0}")]
    Schema(i64),
    #[error("invalid history input: {0}")]
    Invalid(&'static str),
    #[error("history search cancelled")]
    Cancelled,
    #[error("blob failed verification: {0}")]
    CorruptBlob(Hash),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

// SQLite's Unix VFS copies the database mode to new journals, WAL and SHM
// files. Set it before opening SQLite, including when upgrading older stores.
fn open_database(root: &Path, name: &str) -> Result<Connection> {
    let path = root.join(name);
    #[cfg(unix)]
    {
        use std::fs;
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
        let uid = root.metadata()?.uid();
        for suffix in ["-journal", "-wal", "-shm", ""] {
            let file = root.join(format!("{name}{suffix}"));
            match fs::symlink_metadata(&file) {
                Ok(meta) => {
                    if !meta.is_file() || meta.uid() != uid || meta.nlink() != 1 {
                        return Err(Error::Invalid("unsafe history database file"));
                    }
                    if meta.mode() & 0o7777 != 0o600 {
                        fs::set_permissions(file, fs::Permissions::from_mode(0o600))?;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if suffix.is_empty() {
                        OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .mode(0o600)
                            .open(file)?;
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(Connection::open(path)?)
}

fn initialize_schema(db: &mut Connection) -> Result<()> {
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if !(0..=2).contains(&version) {
        return Err(Error::Schema(version));
    }
    let tx = db.transaction()?;
    if version == 0 {
        tx.execute_batch(include_str!("schema.sql"))?;
    }
    if version < 2 {
        tx.execute_batch(include_str!("v2.sql"))?;
        semantic::backfill(&tx)?;
    }
    // Additive v2 caches. Older writers can still insert uncached events.
    tx.execute_batch(&format!(
        include_str!("preview.sql"),
        image_format = preview::IMAGE_FORMAT
    ))?;
    tx.commit()?;
    Ok(())
}

pub struct History {
    db: Connection,
    vault: Option<vault_db::VaultDb>,
    blobs: Store,
    thumbnails: Store,
    blob_threshold: usize,
    // Drop after the connection. Also serializes file publication with GC.
    _lock: File,
}

impl History {
    pub fn open(directory: impl AsRef<Path>) -> Result<Self> {
        Self::with_blob_threshold(directory, 16 * 1024)
    }

    /// Native payloads at or above the threshold go to the blob store.
    pub fn with_blob_threshold(directory: impl AsRef<Path>, bytes: usize) -> Result<Self> {
        Self::open_inner(directory.as_ref(), bytes, None)
    }

    /// Open or create a separate opt-in vault. Never silently mix plain
    /// and encrypted histories. While unlocked the logical SQLite image
    /// lives in RAM. Writes hash this image and persist only changed pages.
    /// Use read_blob/read_thumbnail to get authenticated anonymous mappings.
    pub fn open_vault(directory: impl AsRef<Path>, passphrase: impl AsRef<[u8]>) -> Result<Self> {
        Self::open_inner(directory.as_ref(), 16 * 1024, Some(passphrase.as_ref()))
    }

    fn open_inner(root: &Path, bytes: usize, passphrase: Option<&[u8]>) -> Result<Self> {
        blobs::private_dir(root)?;
        let mut options = OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("writer.lock"))?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Error::WriterBusy,
            TryLockError::Error(e) => e.into(),
        })?;
        let path = root.join("history.sqlite3");
        let (db, vault) = if let Some(password) = passphrase {
            if path.try_exists()? || root.join("history.sqlite3-wal").try_exists()? {
                return Err(Error::Invalid(
                    "vault requires a separate history directory",
                ));
            }
            let (vault, db) = vault_db::VaultDb::open(root, password)?;
            (db, Some(vault))
        } else {
            if root.join("vault.meta").try_exists()?
                || root.join(vault::PENDING_META).try_exists()?
                || root.join("history.vault").try_exists()?
            {
                return Err(Error::Invalid("vault passphrase required"));
            }
            let mut db = open_database(root, "history.sqlite3")?;
            db.execute_batch(
                "PRAGMA journal_mode=WAL;
                 PRAGMA synchronous=NORMAL;
                 PRAGMA foreign_keys=ON;
                 PRAGMA cache_size=-896;
                 PRAGMA mmap_size=0;",
            )?;
            let journal: String = db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
            if journal != "wal" {
                return Err(Error::Invalid("WAL unavailable"));
            }
            initialize_schema(&mut db)?;
            (db, None)
        };
        let store = |domain| match &vault {
            Some(v) => Store::encrypted(root.join(domain), v.key.clone(), domain),
            None => Store::new(root.join(domain)),
        };
        Ok(Self {
            db,
            blobs: store("blobs")?,
            thumbnails: store("thumbnails")?,
            vault,
            blob_threshold: bytes,
            _lock: lock,
        })
    }

    // Every mutation must cross this boundary before returning success or
    // starting orphan collection. Restore the last committed image on a
    // failed encrypted write, discarding the dirty image even if reload fails.
    fn write<T>(&mut self, change: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let result = change(&mut self.db)?;
        if let Some(vault) = &mut self.vault
            && let Err(error) = vault.save(&mut self.db)
        {
            self.db = Connection::open_in_memory()?;
            self.db = vault.load()?;
            return Err(error);
        }
        Ok(result)
    }

    fn execute(&mut self, sql: &str, params: impl rusqlite::Params) -> Result<usize> {
        self.write(|db| Ok(db.execute(sql, params)?))
    }

    /// Read both plain and vaulted originals without a plaintext temp file.
    pub fn read_blob(&self, hash: Hash) -> Result<BlobBytes> {
        self.blobs.read(hash)
    }

    pub fn read_thumbnail(&self, hash: Hash) -> Result<Option<BlobBytes>> {
        match self.thumbnails.read(hash) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Read back SQLite's actual setting, in KiB (negative PRAGMA units).
    pub fn cache_limit_kib(&self) -> Result<i64> {
        self.db
            .query_row("PRAGMA cache_size", [], |r| r.get::<_, i64>(0))?
            .checked_neg()
            .ok_or(Error::Invalid("invalid cache size"))
    }

    /// Plain history only. For a vault use [Self::read_blob].
    /// Verify the entire file before returning it, rewound, for mapping.
    pub fn open_blob(&self, hash: Hash) -> Result<File> {
        self.blobs.open(hash)
    }

    /// Plain history only. For a vault use [Self::read_thumbnail].
    /// A missing cache entry is a normal miss, independent of the original.
    pub fn open_thumbnail(&self, hash: Hash) -> Result<Option<File>> {
        match self.thumbnails.open(hash) {
            Ok(file) => Ok(Some(file)),
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Reclaim unpublished temporaries and unreferenced files, including
    /// those from failed transactions. Probes indexed references one at a time.
    pub fn gc_orphans(&mut self) -> Result<usize> {
        let mut blobs = self
            .db
            .prepare("SELECT EXISTS(SELECT 1 FROM native WHERE blob_hash=?1)")?;
        let mut thumbs = self
            .db
            .prepare("SELECT EXISTS(SELECT 1 FROM derived WHERE thumbnail_hash=?1)")?;
        let originals = self
            .blobs
            .collect(|h| Ok(blobs.query_row([h.as_bytes()], |r| r.get(0))?))?;
        let cache = self
            .thumbnails
            .collect(|h| Ok(thumbs.query_row([h.as_bytes()], |r| r.get(0))?))?;
        Ok(originals + cache)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_policy() -> Result<()> {
        let dir = crate::common::private_tempdir()?;
        let history = History::open(dir.path())?;
        assert!(matches!(History::open(dir.path()), Err(Error::WriterBusy)));
        assert_eq!(
            history
                .db
                .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?,
            "wal"
        );
        for pragma in ["PRAGMA synchronous", "PRAGMA foreign_keys"] {
            assert_eq!(history.db.query_row(pragma, [], |r| r.get::<_, i32>(0))?, 1);
        }
        assert!((512..=1024).contains(&history.cache_limit_kib()?));
        drop(history);
        History::open(dir.path())?;
        Ok(())
    }
}
