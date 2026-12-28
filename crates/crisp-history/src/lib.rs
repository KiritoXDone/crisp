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
mod model;
mod organization;
mod search;
mod semantic;
mod storage;
mod timeline;
pub mod vault;

use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;

pub use blake3::Hash;
use blobs::Store;
pub use crisp_core::{EventId, PrivacyPolicy};
pub use model::*;
use rusqlite::Connection;
pub use search::{Cursor, Search, SearchHit, SearchMode};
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

pub struct History {
    db: Connection,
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
        let root = directory.as_ref();
        blobs::private_dir(root)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("writer.lock"))?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Error::WriterBusy,
            TryLockError::Error(e) => e.into(),
        })?;
        let mut db = Connection::open(root.join("history.sqlite3"))?;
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
        match db.query_row("PRAGMA user_version", [], |r| r.get(0))? {
            version @ (0 | 1) => {
                let tx = db.transaction()?;
                if version == 0 {
                    tx.execute_batch(include_str!("schema.sql"))?;
                }
                tx.execute_batch(include_str!("v2.sql"))?;
                semantic::backfill(&tx)?;
                tx.commit()?;
            }
            2 => (),
            other => return Err(Error::Schema(other)),
        }
        Ok(Self {
            db,
            blobs: Store::new(root.join("blobs"))?,
            thumbnails: Store::new(root.join("thumbnails"))?,
            blob_threshold: bytes,
            _lock: lock,
        })
    }

    /// Read back SQLite's actual setting, in KiB (negative PRAGMA units).
    pub fn cache_limit_kib(&self) -> Result<i64> {
        self.db
            .query_row("PRAGMA cache_size", [], |r| r.get::<_, i64>(0))?
            .checked_neg()
            .ok_or(Error::Invalid("invalid cache size"))
    }

    /// Verify the entire file before returning it, rewound, for mapping.
    pub fn open_blob(&self, hash: Hash) -> Result<File> {
        self.blobs.open(hash)
    }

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
        let dir = tempfile::tempdir()?;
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
