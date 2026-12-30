#![forbid(unsafe_code)]

mod common;

use std::{fs, io::Read};

use crisp_history::*;

fn native<'a>(order: u32, format: &str, bytes: &'a [u8]) -> NativeRepresentation<&'a [u8]> {
    NativeRepresentation {
        platform: "macos".into(),
        format_name: format.into(),
        item_order: order,
        transfer_semantics: "copy".into(),
        payload: bytes,
    }
}

fn capture(data: &[u8]) -> NewEvent<'_> {
    let mut event = NewEvent::new(1_700_000_000_000, Origin::Capture);
    event.native.push(native(0, "public.png", data));
    event.derived.push(DerivedRepresentation {
        searchable_text: "screenshot".into(),
        thumbnail: Some(b"small"),
        ..Default::default()
    });
    event
}

#[test]
fn recall_counts_only_live_capture_images_in_creation_order() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let mut event = capture(b"first");
    event.timestamp_ms += 1;
    let first = h.insert(&event)?;
    event.native.push(native(0, "PNG", b"second format"));
    let second = h.insert(&event)?;
    let oldest = h.insert(&capture(b"older timestamp"))?;
    h.record_use(oldest, event.timestamp_ms + 100)?;
    event.origin = Origin::Pin;
    h.insert(&event)?;
    event.origin = Origin::Capture;
    event.expiry_ms = Some(1);
    h.insert(&event)?;
    event.expiry_ms = None;
    event.native = vec![native(0, "public.text", b"no image")];
    h.insert(&event)?;
    assert_eq!(h.capture_at(0)?, Some(second));
    assert_eq!(h.capture_at(1)?, Some(first));
    assert_eq!(h.capture_at(2)?, Some(oldest));
    assert_eq!(h.capture_at(3)?, None);
    assert_eq!(h.capture_ids(0, 2)?, [second, first]);
    assert_eq!(h.capture_ids(1, 6)?, [first, oldest]);
    Ok(())
}

#[test]
fn ordered_native_and_derived_data_survive_reopen() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::with_blob_threshold(dir.path(), 5)?;
    let mut event = capture(b"12345");
    event.source_app = SourceApp {
        bundle_id: Some("org.example".into()),
        exe: Some("Example".into()),
        title: Some("标题".into()),
    };
    event.native.insert(0, native(1, "public.rtf", b"abc"));
    event.native.push(native(0, "public.html", b"html"));
    event.derived.push(DerivedRepresentation {
        searchable_text: "".into(),
        plain_text: Some("portable".into()),
        html_preview: Some("<b>portable</b>".into()),
        ..Default::default()
    });
    let id = h.insert(&event)?;
    drop(h);
    let mut h = History::open(dir.path())?;
    let stored = h.get(id)?.unwrap();
    assert_eq!(stored.source_app, event.source_app);
    assert_eq!(stored.event_id, id);
    assert_eq!(stored.timestamp_ms, event.timestamp_ms);
    assert_eq!(stored.origin, Origin::Capture);
    assert_eq!(stored.privacy_policy, PrivacyPolicy::default());
    assert_eq!(
        stored
            .native
            .iter()
            .map(|n| (n.item_order, n.format_name.as_str()))
            .collect::<Vec<_>>(),
        [(0, "public.png"), (0, "public.html"), (1, "public.rtf")]
    );
    assert_eq!(stored.native[0].transfer_semantics, "copy");
    assert_eq!(stored.native[0].platform, "macos");
    assert_eq!(
        stored.native[0].payload,
        Payload::Blob {
            hash: blake3::hash(b"12345"),
            byte_len: 5
        }
    );
    assert_eq!(stored.native[1].payload, Payload::Inline(b"html".to_vec()));
    assert_eq!(stored.native[2].payload.byte_len(), 3);
    assert_eq!(stored.derived[0].searchable_text, "screenshot");
    assert_eq!(stored.derived[1].plain_text, event.derived[1].plain_text);
    assert_eq!(
        stored.derived[1].html_preview,
        event.derived[1].html_preview
    );
    assert_eq!(h.search(Search::new("portable"))?[0].event_id, id);
    for invalid in ["49152", "0xC000", " "] {
        event.native[0].format_name = invalid.into();
        assert!(matches!(h.insert(&event), Err(Error::Invalid(_))));
    }
    Ok(())
}

#[test]
fn provenance_survives_intermediate_deletion_without_dangling_ids() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let original = h.insert(&capture(b"source"))?;
    let mut edit = capture(b"edited");
    edit.provenance_parent_id = Some(original);
    let edited = h.insert(&edit)?;
    let mut ocr = NewEvent::new(3, Origin::Clipboard);
    ocr.provenance_parent_id = Some(edited);
    ocr.derived.push(DerivedRepresentation {
        searchable_text: "recognized".into(),
        ..Default::default()
    });
    let result = h.insert(&ocr)?;
    assert_eq!(h.get(edited)?.unwrap().provenance_parent_id, Some(original));
    assert_eq!(h.get(result)?.unwrap().provenance_parent_id, Some(edited));
    assert!(h.delete(edited)?);
    assert!(!h.delete(edited)?);
    assert!(h.get(edited)?.is_none());
    assert!(h.get(result)?.unwrap().provenance_parent_id.is_none());
    assert!(h.get(original)?.is_some());
    assert!(h.insert(&ocr).is_err());
    Ok(())
}

#[test]
fn rejection_precedes_disk_io_and_sync_consent_is_independent() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::with_blob_threshold(dir.path(), 1)?;
    let allowed = capture(b"allowed");
    let mut blocked = capture(b"secret");
    blocked.privacy_policy = PrivacyPolicy {
        allow_history: false,
        allow_sync: true,
    };
    assert!(matches!(
        h.insert_batch(&[allowed.clone(), blocked]),
        Err(Error::Excluded)
    ));
    for subdir in ["blobs", "thumbnails"] {
        assert_eq!(fs::read_dir(dir.path().join(subdir))?.count(), 0);
    }
    assert!(h.search(Search::new(""))?.is_empty());
    let id = h.insert(&allowed)?;
    assert!(!h.get(id)?.unwrap().privacy_policy.allow_sync);
    let mut synced = allowed;
    synced.privacy_policy.allow_sync = true;
    let id = h.insert(&synced)?;
    assert!(h.get(id)?.unwrap().privacy_policy.allow_sync);
    Ok(())
}

#[test]
fn dedup_reachability_integrity_and_disposable_thumbnails() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::with_blob_threshold(dir.path(), 1)?;
    let bytes = b"the same screenshot";
    let hash = blake3::hash(bytes);
    let thumb = blake3::hash(b"small");
    let ids = h.insert_batch(&[capture(bytes), capture(bytes)])?;
    let files = dir.path().join("blobs");
    assert_eq!(fs::read_dir(&files)?.count(), 1);
    let mut result = Vec::new();
    h.open_blob(hash)?.read_to_end(&mut result)?;
    assert_eq!(result, bytes);
    assert_eq!(h.get(ids[0])?.unwrap().derived[0].thumbnail, Some(thumb));
    assert!(h.open_thumbnail(thumb)?.is_some());
    fs::remove_file(dir.path().join("thumbnails").join(thumb.to_hex().as_str()))?;
    assert!(h.open_thumbnail(thumb)?.is_none());
    h.delete(ids[0])?;
    assert_eq!(h.gc_orphans()?, 0);
    h.open_blob(hash)?;
    fs::write(files.join(hash.to_hex().as_str()), b"damaged")?;
    assert!(matches!(h.open_blob(hash), Err(Error::CorruptBlob(h)) if h == hash));
    assert!(matches!(
        h.insert(&capture(bytes)),
        Err(Error::CorruptBlob(_))
    ));
    h.delete(ids[1])?;
    assert_eq!(h.gc_orphans()?, 1);
    assert_eq!(h.gc_orphans()?, 0);
    Ok(())
}

#[test]
fn rollback_and_crash_leftovers_are_collectible() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::with_blob_threshold(dir.path(), 1)?;
    let mut invalid = capture(b"orphan");
    invalid.provenance_parent_id = Some(EventId(900));
    assert!(h.insert_batch(&[capture(b"first"), invalid]).is_err());
    assert!(h.search(Search::new("screenshot"))?.is_empty());
    let files = dir.path().join("blobs");
    fs::write(files.join(".pending-crash"), b"unfinished")?;
    fs::write(files.join("unrelated"), b"keep")?;
    drop(h);
    let mut h = History::open(dir.path())?;
    assert_eq!(h.gc_orphans()?, 4); // two blobs, one shared thumbnail, one temp
    assert_eq!(fs::read_dir(files)?.count(), 1);
    Ok(())
}

#[test]
fn expiry_overrides_protection_but_age_retention_preserves_curated_events() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::with_blob_threshold(dir.path(), 1)?;
    let mut expired = capture(b"expired");
    expired.expiry_ms = Some(10);
    let id = h.insert(&expired)?;
    h.set_favorite(id, true)?;
    h.set_pinned(id, true)?;
    assert!(h.set_snippet(id, Some("expiring")).is_err());
    assert!(h.get(id)?.is_none());
    assert!(h.snippet("expiring")?.is_none());
    assert!(h.search(Search::new("screenshot"))?.is_empty());
    assert_eq!(h.prune(9, None)?, 0);
    assert_eq!(h.prune(10, None)?, 1);
    assert!(h.open_blob(blake3::hash(b"expired")).is_err());
    assert!(h.open_thumbnail(blake3::hash(b"small"))?.is_none());
    let ids = h.insert_batch(&[capture(b"a"), capture(b"b"), capture(b"c"), capture(b"d")])?;
    h.set_favorite(ids[0], true)?;
    h.set_pinned(ids[1], true)?;
    h.set_snippet(ids[2], Some("keep"))?;
    assert_eq!(h.prune(20, Some(i64::MAX))?, 1);
    assert_eq!(h.search(Search::new("screenshot"))?.len(), 3);
    assert!(h.open_blob(blake3::hash(b"d")).is_err());
    assert!(h.open_thumbnail(blake3::hash(b"small"))?.is_some());
    Ok(())
}

#[test]
fn live_event_can_reclaim_an_expired_shortcut_before_pruning() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let old = h.insert(&capture(b"old"))?;
    let live = h.insert(&capture(b"live"))?;
    h.set_snippet(old, Some("logo"))?;
    h.set_snippet(live, Some("prior"))?;
    assert!(h.set_snippet(live, Some("logo")).is_err());
    assert_eq!(h.snippet("prior")?, Some(live));
    drop(h);
    let db = rusqlite::Connection::open(dir.path().join("history.sqlite3"))?;
    db.execute("UPDATE events SET expiry_ms=1 WHERE event_id=?", [old.0])?;
    drop(db);
    let mut h = History::open(dir.path())?;
    assert!(h.set_snippet(old, Some("gone")).is_err());
    assert!(h.set_snippet(EventId(9999), Some("logo")).is_err());
    h.set_snippet(live, Some("logo"))?;
    assert_eq!(h.snippet("prior")?, None);
    assert_eq!(h.snippet("logo")?, Some(live));
    Ok(())
}

#[test]
fn organize_and_reuse_a_snippet() -> Result<()> {
    let dir = common::private_tempdir()?;
    let mut h = History::open(dir.path())?;
    let parent = h.create_folder(None, "Work")?;
    let child = h.create_folder(Some(parent), "Design")?;
    assert_eq!(
        h.folders()?[1],
        Folder {
            id: child,
            parent_id: Some(parent),
            name: "Design".into()
        }
    );
    let id = h.insert(&capture(b"art"))?;
    let other = h.insert(&capture(b"other"))?;
    h.file_in(id, Some(child))?;
    h.set_tags(id, &["work", "界面", "work"])?;
    assert!(h.set_tags(id, &["bad", " "]).is_err());
    h.set_favorite(id, true)?;
    h.set_pinned(id, true)?;
    h.set_snippet(id, Some("logo"))?;
    assert_eq!(h.snippet("logo")?, Some(id));
    assert!(h.set_snippet(other, Some("logo")).is_err());
    h.record_use(id, 123)?;
    h.record_use(id, 456)?;
    let event = h.get(id)?.unwrap();
    assert_eq!(event.tags, ["work", "界面"]);
    assert_eq!(event.folder_id, Some(child));
    assert_eq!(event.use_count, 2);
    assert_eq!(event.last_used_ms, Some(456));
    assert!(event.pinned && event.favorite);
    assert_eq!(event.snippet.as_deref(), Some("logo"));
    for search in [
        Search {
            folder_id: Some(child),
            ..Search::new("")
        },
        Search {
            tag: Some("界面"),
            ..Search::new("screenshot")
        },
        Search {
            favorites_only: true,
            ..Search::new("")
        },
    ] {
        let hits = h.search(search)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].event_id, id);
    }
    h.delete_folder(parent)?;
    assert!(h.folders()?.is_empty());
    assert!(h.get(id)?.unwrap().folder_id.is_none());
    h.set_snippet(id, None)?;
    assert!(h.snippet("logo")?.is_none());
    Ok(())
}

#[cfg(unix)]
#[test]
fn history_rejects_public_or_linked_directories_before_creating_files() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = common::private_tempdir()?;
    let root = dir.path().join("data");
    fs::create_dir(&root)?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755))?;
    assert!(History::open(&root).is_err());
    assert!(History::open_vault(&root, "secret").is_err());
    assert_eq!(root.read_dir()?.count(), 0);
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    let link = dir.path().join("link");
    symlink(&root, &link)?;
    assert!(History::open(&link).is_err());
    assert_eq!(root.read_dir()?.count(), 0);
    symlink(dir.path(), root.join("blobs"))?;
    assert!(History::open(&root).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn sqlite_and_live_sidecars_are_owner_only() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = common::private_tempdir()?;
    for name in ["history.sqlite3", "history.vault"] {
        let root = dir.path().join(name);
        let _history = if name.ends_with("vault") {
            History::open_vault(&root, "secret")?
        } else {
            History::open(&root)?
        };
        assert_eq!(root.metadata()?.permissions().mode() & 0o777, 0o700);
        for suffix in ["", "-shm", "-wal"] {
            let file = root.join(format!("{name}{suffix}"));
            assert_eq!(
                file.metadata()?.permissions().mode() & 0o777,
                0o600,
                "{file:?}"
            );
        }
    }
    Ok(())
}
