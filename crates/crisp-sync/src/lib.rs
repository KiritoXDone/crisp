//! Opt-in, blocking LAN and Tailscale sync.
//!
//! Open a [SyncStateDir] and explicitly [bind](SyncNode::bind) a [SyncNode]
//! for paired transfers. Pair only on user request and compare the six digits
//! out of band. Discovery never grants trust. No background listener is started.
//!
//! For lower-level use, supply a connected TCP stream (set read/write timeouts before
//! handing it over), the device secret, verified pins and scoped blob access.
//! Only enter [SyncSession::pair] on an explicit user action at both ends.
//! Use [SyncSession::authenticate] for every subsequent connection. The two
//! endpoints take turns calling [SyncSession::send_item] and
//! [SyncSession::receive_item].
//!
//! A sender offers up to 256 representations and 1 GiB of unique blob data
//! per item. The receiver replies with the hashes it already holds and the
//! sorted complement it needs. Each missing blob arrives in [CHUNK_BYTES]
//! blocks with an exact final remainder. An acknowledgement covers the entire
//! item. After any mid-transfer error, reconnect with a fresh handshake.
//!
//! ```no_run
//! use crisp_sync::{BlobSink, DeviceId, DeviceIdentity, Result, Role, SyncSession, TrustStore};
//! use std::{net::TcpListener, time::Duration};
//!
//! fn receive(listener: &TcpListener, me: &DeviceIdentity, pins: &TrustStore,
//!            expected: DeviceId, sink: &mut impl BlobSink) -> Result<()> {
//!     let (socket, _) = listener.accept()?;
//!     let timeout = Some(Duration::from_secs(15));
//!     socket.set_read_timeout(timeout)?;
//!     socket.set_write_timeout(timeout)?;
//!     let mut peer = SyncSession::authenticate(socket, Role::Responder, me, pins, expected)?;
//!     while let Some(item) = peer.receive_item(sink)? {
//!         // Forward to the agent with peer.peer_id() and item.policy intact.
//!         assert!(item.policy.allow_sync);
//!     }
//!     Ok(())
//! }
//! ```
#![forbid(unsafe_code)]

pub mod discovery;
pub mod echo;
mod handshake;
mod item;
pub mod node;
pub mod route;
pub mod storage;
pub mod tailscale;
mod transfer;
mod wire;

pub use discovery::{LanAnnouncement, LanDiscovery, discover_local_ips};
pub use echo::{EchoFilter, SyncTransferPolicy};
pub use handshake::{DeviceId, DeviceIdentity, Role, TrustStore};
pub use item::{
    BlobHash, BlobRef, ClipboardSyncItem, Origin, PortableFormat, Representation, prepare_sync_item,
};
pub use node::SyncNode;
pub use route::{
    MAX_SYNC_ROUTES, PeerProbeReport, PeerRoute, RouteKind, RouteProbe, RouteSource, classify_ip,
    is_lan_ip,
};
pub use storage::{PairedPeer, SyncStateDir};
pub use tailscale::{
    TailscaleDiscovery, TailscalePeer, TailscaleStatus, discover_tailscale_peers,
    is_private_or_loopback, is_tailscale_ip, parse_status_json, validate_bind_addr,
};
pub use transfer::{BlobSink, CHUNK_BYTES, TransferStats};
pub use wire::MAX_FRAME_BYTES;

pub const NAME: &str = "sync";

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("invalid or insecure sync state")]
    InvalidState,
    #[error("refusing a wildcard or non-private sync address")]
    UnsafeBindAddress,
    #[error("invalid Tailscale status")]
    InvalidTailscaleStatus,
    #[error("clipboard item excluded from sync")]
    SyncExcluded,
    #[error("clipboard item matches a recent remote transfer")]
    EchoSuppressed,
    #[error("unique blob data exceeds the automatic transfer limit")]
    TransferTooLarge,
    #[error("peer is not pinned for this device ID")]
    UntrustedPeer,
    #[error("pairing code not verified")]
    PairingRejected,
    #[error("peer or message authentication failed")]
    Authentication,
    #[error("invalid or oversized frame")]
    FrameSize,
    #[error("unexpected or exhausted frame counter")]
    Sequence,
    #[error("unexpected sync message or invalid metadata")]
    Protocol,
    #[error("blob failed integrity verification")]
    Integrity,
    #[error("sync session has ended")]
    Closed,
    #[error("device randomness unavailable")]
    Randomness,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Codec(#[from] postcard::Error),
}

pub type Result<T> = std::result::Result<T, SyncError>;

/// Exists only after both peers have confirmed possession of their keys.
pub struct SyncSession {
    local_id: DeviceId,
    peer_key: [u8; 32],
    channel: Option<wire::Channel>,
}

impl SyncSession {
    /// Namespace received event IDs and provenance by this authenticated device.
    pub fn peer_id(&self) -> DeviceId {
        DeviceId::from_public_key(&self.peer_key)
    }

    pub fn goodbye(mut self) -> Result<()> {
        self.channel
            .take()
            .ok_or(SyncError::Closed)?
            .send(&wire::Message::Goodbye)
    }
}
