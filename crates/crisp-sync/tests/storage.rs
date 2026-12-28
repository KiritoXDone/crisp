use std::fs;

use crisp_sync::{Result, SyncError, SyncStateDir};

#[test]
fn identity_is_private_stable_and_exclusively_owned() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("sync");
    let state = SyncStateDir::open(&dir)?;
    let id = state.identity().id();
    assert!(state.peers().is_empty());
    assert!(SyncStateDir::open(&dir).is_err());
    let key = fs::metadata(dir.join("identity.key"))?;
    assert_eq!(key.len(), 32);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(key.mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&dir)?.mode() & 0o777, 0o700);
    }
    drop(state);
    assert_eq!(SyncStateDir::open(&dir)?.identity().id(), id);
    Ok(())
}

#[test]
fn damaged_or_missing_identity_is_never_silently_replaced() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("sync");
    drop(SyncStateDir::open(&dir)?);
    let key = dir.join("identity.key");
    for len in [0, 31, 33] {
        fs::write(&key, vec![1; len])?;
        assert!(matches!(
            SyncStateDir::open(&dir),
            Err(SyncError::InvalidState)
        ));
        assert_eq!(fs::metadata(&key)?.len(), len as u64);
    }
    fs::remove_file(&key)?;
    fs::write(dir.join("trust.json"), b"{}")?;
    assert!(SyncStateDir::open(&dir).is_err());
    assert!(!key.exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn refuses_exposed_or_linked_keys_and_linked_trust_files() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir()?;
    let dir = root.path().join("sync");
    drop(SyncStateDir::open(&dir)?);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o775))?;
    assert!(matches!(
        SyncStateDir::open(&dir),
        Err(SyncError::InvalidState)
    ));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let key = dir.join("identity.key");
    for mode in [0o644, 0o640, 0o604] {
        fs::set_permissions(&key, fs::Permissions::from_mode(mode))?;
        assert!(matches!(
            SyncStateDir::open(&dir),
            Err(SyncError::InvalidState)
        ));
    }
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600))?;
    let target = dir.join("original");
    fs::rename(&key, &target)?;
    symlink(&target, &key)?;
    assert!(SyncStateDir::open(&dir).is_err());
    fs::remove_file(&key)?;
    fs::hard_link(&target, &key)?;
    assert!(SyncStateDir::open(&dir).is_err());
    fs::remove_file(&target)?;
    symlink(&target, dir.join("trust.json"))?;
    assert!(SyncStateDir::open(&dir).is_err());
    Ok(())
}
