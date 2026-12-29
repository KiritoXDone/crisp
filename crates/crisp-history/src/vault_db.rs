//! SQLite runs the logical history (including FTS) in memory. The on-disk
//! SQLite connection sees only encrypted pages and an encrypted manifest.
//! Compare page hashes at each logical commit, publishing changed pages and
//! the manifest in one durable transaction. The manifest detects missing,
//! reordered or individually rolled-back pages.

use std::{path::Path, sync::Arc};

use crate::{BlobBytes, Error, Hash, Result, VaultKey, vault::PENDING_META};
use rusqlite::{Connection, MAIN_DB, params};

// Independent of SQLite's own page size. This is part of the vault format.
const PAGE: usize = 16 * 1024;
const TABLE: &str = "vault_pages";

pub(crate) struct VaultDb {
    disk: Connection,
    pub key: Arc<VaultKey>,
    hashes: Vec<Hash>,
}

fn fingerprints(bytes: &[u8]) -> (Vec<Hash>, [u8; 40]) {
    let mut root = blake3::Hasher::new();
    let hashes = bytes
        .chunks(PAGE)
        .map(|page| {
            let hash = blake3::hash(page);
            root.update(hash.as_bytes());
            hash
        })
        .collect();
    let mut manifest = [0; 40];
    manifest[..8].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
    manifest[8..].copy_from_slice(root.finalize().as_bytes());
    (hashes, manifest)
}

impl VaultDb {
    pub fn open(root: &Path, passphrase: &[u8]) -> Result<(Self, Connection)> {
        let path = root.join("history.vault");
        let existing = path.try_exists()?;
        let published = root.join("vault.meta").try_exists()?;
        if published && !existing {
            return Err(Error::Authentication);
        }
        if !published {
            if !existing
                && (root.join("history.vault-wal").try_exists()?
                    || root.join("history.vault-shm").try_exists()?
                    || root.join("history.vault-journal").try_exists()?)
            {
                return Err(Error::Authentication);
            }
            for name in ["blobs", "thumbnails"] {
                let dir = root.join(name);
                if dir.try_exists()? && dir.read_dir()?.next().is_some() {
                    return Err(Error::Invalid("vault requires a fresh history directory"));
                }
            }
        }
        // Only unpublished metadata can authorize resuming an empty database.
        // Never generate a new key alongside an existing database.
        let name = if published {
            "vault.meta"
        } else {
            PENDING_META
        };
        let key = Arc::new(VaultKey::metadata(root, passphrase, name, !existing)?);
        let disk = crate::open_database(root, "history.vault")?;
        disk.execute_batch(
            "PRAGMA trusted_schema=OFF;
             PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             PRAGMA cache_size=-512;
             PRAGMA temp_store=MEMORY;",
        )?;
        let mut vault = Self {
            disk,
            key,
            hashes: Vec::new(),
        };
        let empty: bool =
            vault
                .disk
                .query_row("SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)", [], |r| {
                    r.get(0)
                })?;
        let mut db = if !published && empty {
            Self::memory(None)?
        } else {
            vault.load()?
        };
        crate::initialize_schema(&mut db)?;
        vault.save(&mut db)?;
        if !published {
            // Keep the authenticated pending key on failure, including a crash
            // between committing the initial manifest and promoting metadata.
            let mut pending = tempfile::TempPath::try_from_path(root.join(PENDING_META))?;
            pending.disable_cleanup(true);
            #[cfg(unix)]
            std::fs::File::open(root)?.sync_all()?;
            pending
                .persist_noclobber(root.join("vault.meta"))
                .map_err(|e| e.error)?;
            #[cfg(unix)]
            std::fs::File::open(root)?.sync_all()?;
        }
        Ok((vault, db))
    }

    fn memory(bytes: Option<&[u8]>) -> Result<Connection> {
        let mut db = Connection::open_in_memory()?;
        if let Some(data) = bytes {
            db.deserialize_read_exact(MAIN_DB, data, data.len(), false)?;
        }
        db.execute_batch(
            "PRAGMA temp_store=MEMORY;
             PRAGMA journal_mode=MEMORY;
             PRAGMA secure_delete=ON;
             PRAGMA foreign_keys=ON;
             PRAGMA cache_size=-896;",
        )?;
        Ok(db)
    }

    pub fn load(&mut self) -> Result<Connection> {
        let mut stmt = self
            .disk
            .prepare("SELECT id,sealed FROM vault_pages ORDER BY id")?;
        let mut rows = stmt.query([])?;
        let mut read = |id: u64, len: usize| -> Result<_> {
            let row = rows.next()?.ok_or(Error::Authentication)?;
            let bytes = row.get_ref(1)?.as_blob().map_err(rusqlite::Error::from)?;
            if row.get::<_, u64>(0)? != id || bytes.len() != len + crate::vault::OVERHEAD {
                return Err(Error::Authentication);
            }
            self.key.open_row(TABLE, id, bytes)
        };
        let manifest = read(0, 40)?;
        let size = u64::from_le_bytes(manifest[..8].try_into().unwrap());
        let len = usize::try_from(size).map_err(|_| Error::Authentication)?;
        let mut data = BlobBytes::new(len)?;
        for (i, part) in data.bytes_mut().chunks_mut(PAGE).enumerate() {
            part.copy_from_slice(&read(i as u64 + 1, part.len())?);
        }
        let (hashes, expected) = fingerprints(&data);
        if rows.next()?.is_some() || *manifest != expected {
            return Err(Error::Authentication);
        }
        let db = Self::memory(Some(&data))?;
        self.hashes = hashes;
        Ok(db)
    }

    pub fn save(&mut self, db: &mut Connection) -> Result<()> {
        let bytes = db.serialize(MAIN_DB)?;
        let (hashes, manifest) = fingerprints(&bytes);
        if hashes == self.hashes {
            return Ok(());
        }
        let tx = self.disk.transaction()?;
        if self.hashes.is_empty() {
            // A crash leaves either no schema or a complete authenticated image.
            tx.execute_batch(
                "CREATE TABLE vault_pages(id INTEGER PRIMARY KEY, sealed BLOB NOT NULL) STRICT;",
            )?;
        }
        {
            let mut upsert = tx.prepare(
                "INSERT INTO vault_pages(id,sealed) VALUES (?,?)
                 ON CONFLICT(id) DO UPDATE SET sealed=excluded.sealed",
            )?;
            upsert.execute(params![0, self.key.seal_row(TABLE, 0, &manifest)?])?;
            for (i, part) in bytes.chunks(PAGE).enumerate() {
                if self.hashes.get(i) != Some(&hashes[i]) {
                    let id = i as u64 + 1;
                    upsert.execute(params![id, self.key.seal_row(TABLE, id, part)?])?;
                }
            }
        }
        tx.execute("DELETE FROM vault_pages WHERE id>?", [hashes.len()])?;
        tx.commit()?;
        self.hashes = hashes;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{History, NewEvent, Origin, Result};

    #[test]
    fn failed_page_publication_discards_uncommitted_changes() -> Result<()> {
        let dir = crate::common::private_tempdir()?;
        let mut h = History::open_vault(dir.path(), "test vault")?;
        let id = h.insert(&NewEvent::new(0, Origin::Clipboard))?;
        h.vault.as_ref().unwrap().disk.execute_batch(
            "CREATE TEMP TRIGGER fail_write BEFORE UPDATE ON vault_pages
            BEGIN SELECT raise(ABORT,'test failure'); END;",
        )?;
        assert!(h.delete(id).is_err());
        assert!(h.get(id)?.is_some());
        h.vault
            .as_ref()
            .unwrap()
            .disk
            .execute_batch("DROP TRIGGER fail_write;")?;
        assert!(h.delete(id)?);
        drop(h);
        assert_eq!(History::open_vault(dir.path(), "test vault")?.count()?, 0);
        Ok(())
    }
}
