#![forbid(unsafe_code)]

mod common;

use std::{fs, path::Path, sync::Arc};

use crisp_history::*;

fn assert_file_no_cleartext(path: &Path, markers: &[&[u8]]) -> Result<()> {
    let bytes = fs::read(path)?;
    for marker in markers {
        assert!(
            !bytes.windows(marker.len()).any(|w| w == *marker),
            "cleartext in {path:?}"
        );
    }
    Ok(())
}

fn assert_no_cleartext_inner(root: &Path, markers: &[&[u8]], skip_live_locks: bool) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.is_dir() {
            assert_no_cleartext_inner(&path, markers, skip_live_locks)?;
        } else {
            if skip_live_locks {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name == "writer.lock" {
                    assert_eq!(fs::metadata(&path)?.len(), 0);
                    continue;
                }
                if name.ends_with("-shm") {
                    continue;
                }
            }
            assert_file_no_cleartext(&path, markers)?;
        }
    }
    Ok(())
}

fn assert_no_cleartext(root: &Path, markers: &[&[u8]]) -> Result<()> {
    assert_no_cleartext_inner(root, markers, false)
}

#[test]
fn key_check_and_row_binding_reject_wrong_password_and_substitution() -> Result<()> {
    let dir = common::private_tempdir()?;
    let key = VaultKey::open_or_create(dir.path(), "sample high entropy key material")?;
    let secret = b"private payload 64b5";
    let sealed = key.seal_row("native", 17, secret)?;
    assert_ne!(key.seal_row("native", 17, secret)?, sealed);
    assert!(key.open_row("ocr", 17, &sealed).is_err());
    assert!(key.open_row("native", 18, &sealed).is_err());
    assert!(key.open_row("native", 17, &sealed[..12]).is_err());
    let other = VaultKey::open_or_create(dir.path(), "sample high entropy key material")?;
    assert_eq!(other.open_row("native", 17, &sealed)?.as_slice(), secret);
    assert!(matches!(
        VaultKey::open_or_create(dir.path(), "different"),
        Err(Error::Authentication)
    ));
    assert!(VaultKey::open_or_create(dir.path(), "").is_err());
    assert_no_cleartext(dir.path(), &[b"sample high entropy key material"])
}

#[test]
fn encrypted_blobs_authenticate_every_chunk_and_deduplicate() -> Result<()> {
    let dir = common::private_tempdir()?;
    let key = Arc::new(VaultKey::open_or_create(dir.path(), "test key")?);
    let store = EncryptedBlobStore::new(dir.path().join("blobs"), key)?;
    let secret = b"private capture 8938";
    let bytes = secret.repeat(7000);
    let hash = store.publish(&bytes)?;
    assert_eq!(store.publish(&bytes)?, hash);
    assert_eq!(fs::read_dir(dir.path().join("blobs"))?.count(), 1);
    assert_eq!(&*store.open(hash)?, bytes);
    assert!(store.open(store.publish(&[])?)?.is_empty());
    assert_no_cleartext(dir.path(), &[secret])?;
    let path = dir.path().join("blobs").join(hash.to_hex().as_str());
    let mut encrypted = fs::read(&path)?;
    let end = encrypted.len() - 1;
    encrypted[end] ^= 1;
    fs::write(&path, &encrypted)?;
    assert!(matches!(store.open(hash), Err(Error::Authentication)));
    assert!(store.publish(&bytes).is_err());
    fs::write(&path, &encrypted[..end])?;
    assert!(store.open(hash).is_err());
    Ok(())
}

#[test]
fn vault_covers_history_search_wal_originals_thumbnails_and_settings() -> Result<()> {
    let dir = common::private_tempdir()?;
    let root = dir.path();
    let password = "test-vault-passphrase-907";
    let mut h = History::open_vault(root, password)?;
    let private = "rareocrneedle47";
    let inline = b"small-native-092";
    let image = b"protected-image-82".repeat(1200);
    let thumb = b"private-thumbnail-27";
    let tag = "secret-label-093";
    let markers: &[&[u8]] = &[
        private.as_bytes(),
        inline,
        b"protected-image-82",
        thumb,
        tag.as_bytes(),
        password.as_bytes(),
    ];
    let mut e = NewEvent::new(42, Origin::Capture);
    for (name, payload) in [("image/png", image.as_slice()), ("text/plain", inline)] {
        e.native.push(NativeRepresentation {
            platform: "x11".into(),
            format_name: name.into(),
            item_order: 0,
            transfer_semantics: "copy".into(),
            payload,
        });
    }
    e.derived.push(DerivedRepresentation {
        thumbnail: Some(thumb),
        ocr: vec![OcrSpan {
            text: private.into(),
            x: 0.,
            y: 0.,
            w: 1.,
            h: 1.,
            confidence: 1.,
        }],
        ..Default::default()
    });
    let id = h.insert(&e)?;
    h.set_tags(id, &[tag])?;
    h.set_action_rule(&ActionRule {
        id: "settings".into(),
        trigger: "OnCapture".into(),
        match_pattern: private.into(),
        action: tag.into(),
        enabled: true,
        priority: 1,
    })?;
    h.enqueue(id)?;
    h.shelf_add(id)?;
    h.save_workspace(
        tag,
        &[SavedPin {
            event_id: id,
            title: tag.into(),
            x: 0,
            y: 0,
            width: 5,
            height: 5,
            zoom: 1.,
            opacity: 0.9,
            click_through: true,
            text_snippet: Some(private.into()),
        }],
    )?;
    let wal = root.join("history.vault-wal");
    assert!(wal.try_exists()?);
    assert!(fs::metadata(&wal)?.len() > 0);
    assert_file_no_cleartext(&wal, markers)?;
    assert_no_cleartext_inner(root, markers, true)?;
    drop(h);
    assert_no_cleartext(root, markers)?;
    assert!(History::open(root).is_err());
    assert!(matches!(
        History::open_vault(root, "wrong"),
        Err(Error::Authentication)
    ));
    assert!(!root.join("history.sqlite3").try_exists()?);
    let mut h = History::open_vault(root, password)?;
    let loaded = h.get(id)?.unwrap();
    assert_eq!(loaded.tags, [tag]);
    assert_eq!(h.tag_counts(1)?, [(tag.to_owned(), 1)]);
    assert_eq!(loaded.native[1].payload, Payload::Inline(inline.to_vec()));
    let Payload::Blob { hash, .. } = loaded.native[0].payload else {
        panic!()
    };
    let thumb_hash = loaded.derived[0].thumbnail.unwrap();
    let preview = h.preview(id, History::PREVIEW_CHARS, 1)?.unwrap();
    assert_eq!(preview.text, private);
    assert_eq!(preview.thumbnail, Some(thumb_hash));
    assert!(preview.has_image);
    assert_eq!(&*h.read_blob(hash)?, image);
    assert_eq!(&*h.read_thumbnail(thumb_hash)?.unwrap(), thumb);
    assert!(h.open_blob(hash).is_err());
    assert!(h.open_thumbnail(thumb_hash).is_err());
    assert_eq!(h.search(Search::new(private))?[0].event_id, id);
    assert_eq!(h.semantic_search("rareocrnedle47", 1)?[0].0, id);
    assert_eq!(h.get_action_rule("settings")?.unwrap().action, tag);
    assert_eq!(
        h.load_workspace(tag)?.unwrap()[0].text_snippet.as_deref(),
        Some(private)
    );
    assert_eq!(h.shelf_list()?, [id]);
    assert_eq!(h.pop_next()?, Some(id));
    h.set_favorite(id, true)?;
    drop(h);
    let mut h = History::open_vault(root, password)?;
    assert_eq!(h.pop_next()?, None);
    assert!(h.get(id)?.unwrap().favorite);
    let path = root.join("thumbnails").join(thumb_hash.to_hex().as_str());
    fs::copy(root.join("blobs").join(hash.to_hex().as_str()), &path)?;
    assert!(matches!(
        h.read_thumbnail(thumb_hash),
        Err(Error::Authentication)
    ));
    fs::remove_file(path)?;
    assert!(h.read_thumbnail(thumb_hash)?.is_none());
    h.delete(id)?;
    assert_eq!(h.gc_orphans()?, 1);
    drop(h);
    assert_no_cleartext(root, markers)
}

#[test]
fn corrupt_database_is_rejected_and_plain_directories_are_never_converted() -> Result<()> {
    let dir = common::private_tempdir()?;
    let root = dir.path();
    let password = "fresh vault";
    drop(History::open_vault(root, password)?);
    let disk = rusqlite::Connection::open(root.join("history.vault"))?;
    disk.execute(
        "UPDATE vault_pages SET sealed=zeroblob(length(sealed)) WHERE id=1",
        [],
    )?;
    drop(disk);
    assert!(matches!(
        History::open_vault(root, password),
        Err(Error::Authentication)
    ));
    let plain = root.join("plain");
    drop(History::open(&plain)?);
    assert!(History::open_vault(&plain, password).is_err());
    assert!(!plain.join("vault.meta").try_exists()?);
    History::open(&plain)?;
    Ok(())
}

#[test]
fn interrupted_creation_resumes_only_with_the_original_pending_key() -> Result<()> {
    let dir = common::private_tempdir()?;
    let root = dir.path();
    let password = "interrupted initialization";
    let meta = root.join("vault.meta");
    let pending = root.join("vault.meta.pending");
    let disk = root.join("history.vault");

    // Crash after staging the key but before the first SQLite transaction.
    VaultKey::open_or_create(root, password)?;
    fs::rename(&meta, &pending)?;
    let original = fs::read(&pending)?;
    assert!(History::open(root).is_err());
    assert!(matches!(
        History::open_vault(root, "wrong"),
        Err(Error::Authentication)
    ));
    assert!(!disk.try_exists()?);
    assert!(!meta.try_exists()?);
    drop(rusqlite::Connection::open(&disk)?);
    let mut h = History::open_vault(root, password)?;
    assert_eq!(fs::read(&meta)?, original);
    assert!(!pending.try_exists()?);
    let id = h.insert(&NewEvent::new(42, Origin::Clipboard))?;
    drop(h);

    // A committed manifest must be authenticated and loaded, never replaced,
    // even if promotion of metadata was interrupted.
    fs::rename(&meta, &pending)?;
    let h = History::open_vault(root, password)?;
    assert!(h.get(id)?.is_some());
    drop(h);
    assert_eq!(fs::read(&meta)?, original);

    // Published metadata with a missing database is damage, not a new vault.
    fs::remove_file(&disk)?;
    assert!(matches!(
        History::open_vault(root, password),
        Err(Error::Authentication)
    ));
    assert!(!disk.try_exists()?);
    assert_eq!(fs::read(&meta)?, original);
    Ok(())
}
