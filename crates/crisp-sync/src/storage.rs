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
    DeviceId, DeviceIdentity, Result, SyncError, SyncSession, TrustStore, is_tailscale_ip,
    validate_bind_addr,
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
}

#[derive(Serialize, Deserialize)]
struct SavedTrust {
    local_id: DeviceId,
    peers: Vec<PairedPeer>,
}

pub(crate) fn validate_name(name: &str) -> Result<()> {
    if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
        return Err(SyncError::InvalidState);
    }
    Ok(())
}

impl SavedTrust {
    fn validate(&self, local_id: DeviceId) -> Result<()> {
        if self.local_id != local_id || self.peers.len() > 256 {
            return Err(SyncError::InvalidState);
        }
        let mut seen = HashSet::new();
        for peer in &self.peers {
            validate_bind_addr(peer.last_address)?;
            validate_name(&peer.name)?;
            if peer.device_id != DeviceId::from_public_key(&peer.public_key)
                || peer.device_id == local_id
                || !seen.insert(peer.device_id)
                || peer.last_address.port() == 0
                || peer.via_tailscale != is_tailscale_ip(peer.last_address.ip())
            {
                return Err(SyncError::InvalidState);
            }
        }
        Ok(())
    }
}

/// One writer per state directory. Supply a trusted per-user parent directory
/// (on Windows its private ACL is inherited by the state files).
pub struct SyncStateDir {
    dir: PathBuf,
    pub(crate) identity: Arc<DeviceIdentity>,
    peers: Vec<PairedPeer>,
    _lock: File,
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
        let peers = if let Some(file) = trust_file {
            let mut bytes = Vec::new();
            file.take(MAX_TRUST_BYTES + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_TRUST_BYTES {
                return Err(SyncError::InvalidState);
            }
            let saved: SavedTrust =
                serde_json::from_slice(&bytes).map_err(|_| SyncError::InvalidState)?;
            saved.validate(identity.id())?;
            saved.peers
        } else {
            Vec::new()
        };
        Ok(Self {
            dir,
            identity: Arc::new(identity),
            peers,
            _lock: lock,
        })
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
        if session.local_id != self.identity.id() {
            return Err(SyncError::UntrustedPeer);
        }
        let device_id = session.peer_id();
        let mut peers = self.peers.clone();
        peers.retain(|peer| peer.device_id != device_id);
        peers.push(PairedPeer {
            device_id,
            public_key: session.peer_key,
            name: name.to_owned(),
            last_address: address,
            via_tailscale: is_tailscale_ip(address.ip()),
        });
        self.replace(peers)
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
        let saved = SavedTrust { local_id, peers };
        saved.validate(local_id)?;
        let bytes = serde_json::to_vec(&saved).map_err(|_| SyncError::InvalidState)?;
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
