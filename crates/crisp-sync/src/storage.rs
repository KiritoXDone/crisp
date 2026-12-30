//! Private per-device identity and authenticated peer records.

use std::collections::HashSet;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use crate::{
    DeviceId, DeviceIdentity, MAX_SYNC_ROUTES, PeerRoute, Result, RouteSource, SyncError,
    SyncSession, TrustStore, is_tailscale_ip, route::classify_endpoint,
};

const KEY: &str = "identity.key";
const TRUST: &str = "trust.json";
const MAX_TRUST_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedPeer {
    pub device_id: DeviceId,
    pub public_key: [u8; 32],
    pub name: String,
    pub last_address: SocketAddr,
    pub via_tailscale: bool,
    #[serde(default)]
    pub routes: Vec<PeerRoute>,
    #[serde(default)]
    pub active_route: Option<SocketAddr>,
}

#[derive(Serialize, Deserialize)]
struct SavedTrust {
    #[serde(default)]
    version: u8,
    local_id: DeviceId,
    peers: Vec<PairedPeer>,
}

pub(crate) fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
        return Err(SyncError::InvalidState);
    }
    Ok(())
}

impl PairedPeer {
    fn normalize(&mut self) -> Result<()> {
        self.routes.sort_by_key(|route| route.kind);
        self.last_address = self
            .active_route
            .or_else(|| self.routes.first().map(|r| r.address))
            .ok_or(SyncError::InvalidState)?;
        self.via_tailscale = is_tailscale_ip(self.last_address.ip());
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        let mut seen = HashSet::new();
        if !(1..=MAX_SYNC_ROUTES).contains(&self.routes.len())
            || self.routes.iter().any(|r| {
                r.source == RouteSource::Discovered
                    || !seen.insert(r.address)
                    || classify_endpoint(r.address) != Some(r.kind)
            })
            || !self.routes.is_sorted_by_key(|route| route.kind)
            || self.active_route.is_some_and(|a| !seen.contains(&a))
            || self.last_address != self.active_route.unwrap_or(self.routes[0].address)
            || self.via_tailscale != is_tailscale_ip(self.last_address.ip())
        {
            return Err(SyncError::InvalidState);
        }
        Ok(())
    }
}

impl SavedTrust {
    fn validate(&self, local_id: DeviceId) -> Result<()> {
        if self.version != 2 || self.local_id != local_id || self.peers.len() > 256 {
            return Err(SyncError::InvalidState);
        }
        let mut seen = HashSet::new();
        for peer in &self.peers {
            peer.validate()?;
            validate_name(&peer.name)?;
            if peer.device_id != DeviceId::from_public_key(&peer.public_key)
                || peer.device_id == local_id
                || !seen.insert(peer.device_id)
            {
                return Err(SyncError::InvalidState);
            }
        }
        Ok(())
    }
}

// A child spawned concurrently can inherit the locked file description until
// exec. Closing our descriptor alone can then leave the next writer locked out.
struct WriterLock(File);

impl Drop for WriterLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// One writer per state directory. Supply a trusted per-user parent directory
/// (on Windows its private ACL is inherited by the state files).
pub struct SyncStateDir {
    dir: PathBuf,
    pub(crate) identity: Arc<DeviceIdentity>,
    peers: Vec<PairedPeer>,
    _lock: WriterLock,
}

impl SyncStateDir {
    pub fn open(dir: &Path) -> Result<Self> {
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        builder.recursive(true).create(dir)?;
        let metadata = fs::symlink_metadata(dir)?;
        if !metadata.is_dir() {
            return Err(SyncError::InvalidState);
        }
        #[cfg(unix)]
        if metadata.uid() != rustix::process::geteuid().as_raw() || metadata.mode() & 0o022 != 0 {
            return Err(SyncError::InvalidState);
        }
        #[cfg(windows)]
        if is_reparse_point(&metadata) {
            return Err(SyncError::InvalidState);
        }
        let dir = fs::canonicalize(dir)?;
        let lock = private_file(&dir.join("writer.lock"), true)?;
        lock.try_lock().map_err(io::Error::from)?;
        let lock = WriterLock(lock);

        let trust_file = existing(&dir.join(TRUST))?;
        let identity = if let Some(mut key) = existing(&dir.join(KEY))? {
            if key.metadata()?.len() != 32 {
                return Err(SyncError::InvalidState);
            }
            let mut secret = Zeroizing::new([0; 32]);
            key.read_exact(&mut *secret)?;
            DeviceIdentity::from_secret(*secret)
        } else {
            // Never silently attach existing pins to a replacement identity.
            if trust_file.is_some() {
                return Err(SyncError::InvalidState);
            }
            let identity = DeviceIdentity::generate()?;
            let temp = staged(&dir, &*identity.secret_bytes())?;
            temp.persist_noclobber(dir.join(KEY)).map_err(|e| e.error)?;
            #[cfg(unix)]
            File::open(&dir)?.sync_all()?;
            identity
        };
        let mut migrated = false;
        let peers = if let Some(file) = trust_file {
            let mut bytes = Vec::new();
            file.take(MAX_TRUST_BYTES + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_TRUST_BYTES {
                return Err(SyncError::InvalidState);
            }
            let mut saved: SavedTrust =
                serde_json::from_slice(&bytes).map_err(|_| SyncError::InvalidState)?;
            if saved.version <= 1 {
                for peer in &mut saved.peers {
                    if !peer.routes.is_empty() || peer.active_route.is_some() {
                        return Err(SyncError::InvalidState);
                    }
                    peer.routes
                        .push(PeerRoute::new(peer.last_address, RouteSource::Paired)?);
                    peer.active_route = Some(peer.last_address);
                }
                saved.version = 2;
                migrated = true;
            }
            saved.validate(identity.id())?;
            saved.peers
        } else {
            Vec::new()
        };
        let mut state = Self {
            dir,
            identity: Arc::new(identity),
            peers,
            _lock: lock,
        };
        if migrated {
            state.replace(state.peers.clone())?;
        }
        Ok(state)
    }

    pub fn identity(&self) -> &DeviceIdentity {
        &self.identity
    }

    pub fn peers(&self) -> &[PairedPeer] {
        &self.peers
    }

    /// A snapshot for a single handshake. Reload after any pairing or removal.
    pub fn trust_store(&self) -> TrustStore {
        TrustStore::from_keys(self.peers.iter().map(|peer| peer.public_key))
    }

    /// Only a confirmed session can supply a public key. Names are local labels.
    pub fn save_peer(
        &mut self,
        session: &SyncSession,
        name: &str,
        address: SocketAddr,
    ) -> Result<()> {
        self.save_paired_routes(session, name, &[address], Some(address))
    }

    pub(crate) fn save_paired_routes(
        &mut self,
        session: &SyncSession,
        name: &str,
        addrs: &[SocketAddr],
        active_route: Option<SocketAddr>,
    ) -> Result<()> {
        if session.local_id != self.identity.id() {
            return Err(SyncError::UntrustedPeer);
        }
        let device_id = session.peer_id();
        let mut peers = self.peers.clone();
        if peers
            .iter()
            .any(|p| p.device_id == device_id && p.public_key != session.peer_key)
        {
            return Err(SyncError::UntrustedPeer);
        }
        let address = *addrs.first().ok_or(SyncError::Protocol)?;
        let mut peer = PairedPeer {
            device_id,
            public_key: session.peer_key,
            name: name.to_owned(),
            last_address: address,
            via_tailscale: is_tailscale_ip(address.ip()),
            routes: addrs
                .iter()
                .map(|&a| PeerRoute::new(a, RouteSource::Paired))
                .collect::<Result<_>>()?,
            active_route,
        };
        peer.normalize()?;
        peers.retain(|p| p.device_id != device_id);
        peers.push(peer);
        self.replace(peers)
    }

    fn edit(
        &mut self,
        id: DeviceId,
        edit: impl FnOnce(&mut PairedPeer) -> Result<()>,
    ) -> Result<()> {
        let mut peers = self.peers.clone();
        let peer = peers
            .iter_mut()
            .find(|p| p.device_id == id)
            .ok_or(SyncError::UntrustedPeer)?;
        edit(peer)?;
        peer.normalize()?;
        if peers != self.peers {
            self.replace(peers)?;
        }
        Ok(())
    }

    pub fn add_peer_route(&mut self, id: DeviceId, address: SocketAddr) -> Result<()> {
        let route = PeerRoute::new(address, RouteSource::Manual)?;
        self.edit(id, |peer| {
            peer.routes.push(route);
            Ok(())
        })
    }

    pub fn remove_peer_route(&mut self, id: DeviceId, address: SocketAddr) -> Result<()> {
        PeerRoute::new(address, RouteSource::Manual)?;
        self.edit(id, |peer| {
            let index = peer
                .routes
                .iter()
                .position(|r| r.address == address)
                .ok_or(SyncError::InvalidState)?;
            peer.routes.remove(index);
            if peer.active_route == Some(address) {
                peer.active_route = None;
            }
            Ok(())
        })
    }

    /// Only for routes supplied by an authenticated peer. Discovery stays in memory.
    pub fn merge_peer_routes(
        &mut self,
        id: DeviceId,
        addresses: &[SocketAddr],
        active: Option<SocketAddr>,
    ) -> Result<()> {
        let mut seen = HashSet::new();
        if addresses.len() > MAX_SYNC_ROUTES || addresses.iter().any(|a| !seen.insert(a)) {
            return Err(SyncError::InvalidState);
        }
        self.edit(id, |peer| {
            for address in active.into_iter().chain(addresses.iter().copied()) {
                let route = PeerRoute::new(address, RouteSource::Learned)?;
                if peer.routes.iter().any(|r| r.address == address) {
                    continue;
                }
                if peer.routes.len() == MAX_SYNC_ROUTES {
                    // Keep explicit addresses. A working replacement takes precedence over a stale learned one.
                    if active != Some(address) {
                        continue;
                    }
                    let index = peer
                        .routes
                        .iter()
                        .rposition(|r| {
                            r.source == RouteSource::Learned && Some(r.address) != peer.active_route
                        })
                        .ok_or(SyncError::InvalidState)?;
                    peer.routes.remove(index);
                }
                peer.routes.push(route);
            }
            if let Some(address) = active {
                peer.active_route = Some(address);
            }
            Ok(())
        })
    }

    pub(crate) fn clear_active_route(&mut self, id: DeviceId) -> Result<()> {
        self.edit(id, |peer| {
            peer.active_route = None;
            Ok(())
        })
    }

    pub fn record_active_route(&mut self, id: DeviceId, address: SocketAddr) -> Result<()> {
        self.edit(id, |peer| {
            peer.active_route = Some(address);
            Ok(())
        })
    }

    pub fn forget(&mut self, id: DeviceId) -> Result<bool> {
        let mut peers = self.peers.clone();
        peers.retain(|peer| peer.device_id != id);
        if peers.len() == self.peers.len() {
            return Ok(false);
        }
        self.replace(peers)?;
        Ok(true)
    }

    fn replace(&mut self, peers: Vec<PairedPeer>) -> Result<()> {
        let local_id = self.identity.id();
        let saved = SavedTrust {
            version: 2,
            local_id,
            peers,
        };
        saved.validate(local_id)?;
        let bytes = serde_json::to_vec(&saved).map_err(|_| SyncError::InvalidState)?;
        if bytes.len() as u64 > MAX_TRUST_BYTES {
            return Err(SyncError::InvalidState);
        }
        staged(&self.dir, &bytes)?
            .persist(self.dir.join(TRUST))
            .map_err(|e| e.error)?;
        self.peers = saved.peers;
        #[cfg(unix)]
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }
}

// NamedTempFile creates an exclusive 0600 file on Unix. Stay on the same
// filesystem and sync all contents before publishing the new name.
fn staged(dir: &Path, bytes: &[u8]) -> io::Result<NamedTempFile> {
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn existing(path: &Path) -> Result<Option<File>> {
    match private_file(path, false) {
        Err(SyncError::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result.map(Some),
    }
}

fn private_file(path: &Path, lock: bool) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(lock).create(lock).truncate(false);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        options
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    // Check the opened handle, without following a symlink or racing a prior stat.
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(SyncError::InvalidState);
    }
    #[cfg(unix)]
    if meta.uid() != rustix::process::geteuid().as_raw()
        || meta.nlink() != 1
        || meta.mode() & 0o777 != 0o600
    {
        return Err(SyncError::InvalidState);
    }
    #[cfg(windows)]
    if is_reparse_point(&meta) {
        return Err(SyncError::InvalidState);
    }
    Ok(file)
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    meta.file_attributes() & 0x400 != 0
}

#[cfg(all(test, unix))]
#[test]
fn restart_releases_writer_even_while_a_child_holds_a_duplicate() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("state");
    let state = SyncStateDir::open(&dir)?;
    let id = state.identity().id();
    // Model a concurrent spawn between fork and exec without forking the test runner.
    let inherited = state._lock.0.try_clone()?;
    assert!(matches!(
        SyncStateDir::open(&dir),
        Err(SyncError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock
    ));
    drop(state);
    let restarted = SyncStateDir::open(&dir)?;
    assert_eq!(restarted.identity().id(), id);
    drop(inherited);
    assert!(matches!(
        SyncStateDir::open(&dir),
        Err(SyncError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock
    ));
    Ok(())
}
