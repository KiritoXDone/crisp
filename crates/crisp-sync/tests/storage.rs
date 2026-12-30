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

#[test]
fn legacy_routes_migrate_atomically_and_invalid_edits_do_not_replace_pins() -> Result<()> {
    use crisp_sync::{DeviceIdentity, RouteKind, RouteSource};
    let root = tempfile::tempdir()?;
    let dir = &root.path().join("state");
    let me = SyncStateDir::open(dir)?.identity().id();
    let other = DeviceIdentity::generate()?;
    let id = other.id();
    let file = dir.join("trust.json");
    let legacy = serde_json::json!({
        "local_id": me, "peers": [{"device_id": id, "public_key": other.public_key(),
        "name": "Desktop", "last_address": "100.64.0.7:1234", "via_tailscale": true}]
    });
    fs::write(&file, legacy.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600))?;
    }
    let mut state = SyncStateDir::open(dir)?;
    let tail = "100.64.0.7:1234".parse().unwrap();
    let lan = "192.168.1.2:1234".parse().unwrap();
    let peer = &state.peers()[0];
    assert_eq!(peer.active_route, Some(tail));
    assert_eq!(peer.routes[0].source, RouteSource::Paired);
    assert!(fs::read_to_string(&file)?.contains("active_route"));
    assert!(state.remove_peer_route(id, tail).is_err());
    assert!(state.add_peer_route(id, tail).is_err());
    for bad in [
        "0.0.0.0:9",
        "127.0.0.2:9",
        "10.0.0.1:0",
        "8.8.8.8:9",
        "[::ffff:10.0.0.1]:9",
    ] {
        assert!(state.add_peer_route(id, bad.parse().unwrap()).is_err());
    }
    state.add_peer_route(id, lan)?;
    assert_eq!(state.peers()[0].routes[0].kind, RouteKind::Lan);
    assert_eq!(state.peers()[0].last_address, tail);
    state.record_active_route(id, lan)?;
    drop(state);
    let mut state = SyncStateDir::open(dir)?;
    assert!(!state.peers()[0].via_tailscale);
    assert_eq!(state.peers()[0].last_address, lan);
    assert_eq!(state.peers()[0].public_key, other.public_key());
    state.remove_peer_route(id, lan)?;
    assert_eq!(state.peers()[0].last_address, tail);
    for port in 1..16 {
        state.add_peer_route(id, ([10, 0, 0, 1], port).into())?;
    }
    assert!(state.add_peer_route(id, lan).is_err());
    assert_eq!(state.peers()[0].routes.len(), 16);
    drop(state);
    let good: serde_json::Value = serde_json::from_slice(&fs::read(&file)?).unwrap();
    for problem in 0..7 {
        let mut bad = good.clone();
        let peer = &mut bad["peers"][0];
        match problem {
            0 => peer["routes"][0]["kind"] = "Tailscale".into(),
            1 => peer["routes"][0] = peer["routes"][1].clone(),
            2 => peer["active_route"] = "10.0.0.1:42".into(),
            3 => peer["routes"][0]["address"] = "10.0.0.1:0".into(),
            4 => peer["routes"][0]["address"] = "169.254.1.1:42".into(),
            5 => peer["routes"] = serde_json::json!([]),
            _ => {
                let first = peer["routes"][0].clone();
                peer["routes"].as_array_mut().unwrap().push(first);
            }
        }
        fs::write(&file, bad.to_string())?;
        assert!(SyncStateDir::open(dir).is_err(), "{problem}");
    }
    Ok(())
}
