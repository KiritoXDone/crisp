//! Explicit, blocking sync operations over the host's TCP stack.

use std::io::{self, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::storage::validate_name;
use crate::transfer::Offer;
use crate::wire::Message;
use crate::{
    BlobRef, BlobSink, ClipboardSyncItem, DeviceId, EchoFilter, PairedPeer, Result, Role,
    SyncError, SyncSession, SyncStateDir, SyncTransferPolicy, TransferStats, validate_bind_addr,
};

/// One listener and identity. Each push uses a new authenticated connection.
/// A monitor may push while another thread is waiting to receive. Only the
/// short fingerprint operations share a lock, never the socket or blob I/O.
pub struct SyncNode {
    listener: TcpListener,
    state: SyncStateDir,
    policy: SyncTransferPolicy,
    echoes: Arc<Mutex<EchoFilter>>,
}

impl SyncNode {
    /// Port zero chooses an ephemeral port. Reuse the returned local address
    /// on restart for peers to reconnect at the same address.
    pub fn bind(
        address: SocketAddr,
        state: SyncStateDir,
        policy: SyncTransferPolicy,
    ) -> Result<Self> {
        validate_bind_addr(address)?;
        if policy.connect_timeout.is_zero() || policy.io_timeout.is_zero() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "zero sync timeout").into());
        }
        Ok(Self {
            listener: TcpListener::bind(address)?,
            state,
            policy,
            echoes: Arc::default(),
        })
    }

    /// Poll the listener between control commands. Accepted sockets still
    /// use the transfer policy's blocking I/O deadlines.
    pub fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
        self.listener.set_nonblocking(enabled)
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn id(&self) -> DeviceId {
        self.state.identity().id()
    }

    pub fn peers(&self) -> &[PairedPeer] {
        self.state.peers()
    }

    pub fn forget(&mut self, id: DeviceId) -> Result<bool> {
        self.state.forget(id)
    }

    /// On explicit user request, compare the six digits out of band. The
    /// friendly name is chosen locally and never supplied by the remote.
    pub fn pair_with(
        &mut self,
        address: SocketAddr,
        name: &str,
        verify: impl FnOnce(DeviceId, &str) -> bool,
    ) -> Result<DeviceId> {
        validate_name(name)?;
        let stream = self.connect(address)?;
        let local = self.local_addr()?;
        // The responder combines our observed source IP with our listen port.
        if stream.local_addr()?.ip() != local.ip() {
            return Err(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "bind the listener on the interface used to reach this peer",
            )
            .into());
        }
        let mut session =
            SyncSession::pair_confirmed(stream, Role::Initiator, self.state.identity(), verify)?;
        let channel = session.channel.as_mut().ok_or(SyncError::Closed)?;
        channel.send(&Message::ListenPort(local.port()))?;
        if !matches!(channel.receive()?, Message::Ack) {
            return Err(SyncError::Protocol);
        }
        self.state.save_peer(&session, name, address)?;
        Ok(session.peer_id())
    }

    /// Wait for one interactive pairing attempt. Never called by receive.
    pub fn accept_pair(
        &mut self,
        name: &str,
        verify: impl FnOnce(DeviceId, &str) -> bool,
    ) -> Result<DeviceId> {
        validate_name(name)?;
        let (stream, mut address) = self.accept()?;
        let mut session =
            SyncSession::pair_confirmed(stream, Role::Responder, self.state.identity(), verify)?;
        // Trust the authenticated return port only. A peer cannot redirect us
        // to another host, or cause us to save the ephemeral TCP source port.
        let Message::ListenPort(port) = session
            .channel
            .as_mut()
            .ok_or(SyncError::Closed)?
            .receive()?
        else {
            return Err(SyncError::Protocol);
        };
        if port == 0 {
            return Err(SyncError::Protocol);
        }
        address.set_port(port);
        self.state.save_peer(&session, name, address)?;
        session
            .channel
            .as_mut()
            .ok_or(SyncError::Closed)?
            .send(&Message::Ack)?;
        Ok(session.peer_id())
    }

    /// Enforce effective privacy, the unique-byte limit and echo suppression
    /// before opening either a TCP connection or a blob reader.
    pub fn push<R: Read>(
        &self,
        peer: DeviceId,
        item: &ClipboardSyncItem,
        open: impl FnMut(BlobRef) -> io::Result<R>,
    ) -> Result<TransferStats> {
        let offer = Offer::prepare(item)?;
        if offer.bytes() > self.policy.max_auto_blob_bytes {
            return Err(SyncError::TransferTooLarge);
        }
        if self
            .echoes
            .lock()
            .map_err(|_| SyncError::InvalidState)?
            .is_echo(item, Instant::now())
        {
            return Err(SyncError::EchoSuppressed);
        }
        let address = self
            .peers()
            .iter()
            .find(|entry| entry.device_id == peer)
            .ok_or(SyncError::UntrustedPeer)?
            .last_address;
        let mut session = SyncSession::authenticate(
            self.connect(address)?,
            Role::Initiator,
            self.state.identity(),
            &self.state.trust_store(),
            peer,
        )?;
        session.send_offer(offer, open)
    }

    /// Wait for one push from any pinned device. Preserve the sender's policy
    /// and namespace event IDs by the authenticated device. Record the echo
    /// before returning the verified item to the local clipboard publisher.
    pub fn receive(&self, sink: &mut impl BlobSink) -> Result<(DeviceId, ClipboardSyncItem)> {
        self.accept_incoming()?.receive(sink)
    }

    /// Accept just the socket. The listener and writer lock stay with the
    /// control thread. Recheck current pins before publishing the result.
    pub fn accept_incoming(&self) -> Result<Incoming> {
        let (stream, _) = self.accept()?;
        let deadline = Instant::now()
            .checked_add(self.policy.io_timeout.min(self.policy.connect_timeout))
            .ok_or(SyncError::InvalidState)?;
        Ok(Incoming {
            stream,
            deadline,
            transfer_timeout: self.policy.io_timeout,
            identity: self.state.identity.clone(),
            trust: self.state.trust_store(),
            echoes: self.echoes.clone(),
        })
    }

    fn connect(&self, address: SocketAddr) -> Result<TcpStream> {
        validate_bind_addr(address)?;
        let stream = TcpStream::connect_timeout(&address, self.policy.connect_timeout)?;
        self.configure(&stream)?;
        Ok(stream)
    }

    fn accept(&self) -> Result<(TcpStream, SocketAddr)> {
        let (stream, address) = self.listener.accept()?;
        validate_bind_addr(address)?;
        stream.set_nonblocking(false)?;
        self.configure(&stream)?;
        Ok((stream, address))
    }

    fn configure(&self, stream: &TcpStream) -> io::Result<()> {
        stream.set_read_timeout(Some(self.policy.io_timeout))?;
        stream.set_write_timeout(Some(self.policy.io_timeout))
    }
}

/// One accepted connection. No mutable node state is borrowed during socket I/O.
pub struct Incoming {
    stream: TcpStream,
    deadline: Instant,
    transfer_timeout: Duration,
    identity: Arc<crate::DeviceIdentity>,
    trust: crate::TrustStore,
    echoes: Arc<Mutex<EchoFilter>>,
}

impl Incoming {
    pub fn receive(self, sink: &mut impl BlobSink) -> Result<(DeviceId, ClipboardSyncItem)> {
        let mut session =
            SyncSession::accept_pinned(self.stream, &self.identity, &self.trust, self.deadline)?;
        let deadline = Instant::now()
            .checked_add(self.transfer_timeout)
            .ok_or(SyncError::InvalidState)?;
        session
            .channel
            .as_mut()
            .ok_or(SyncError::Closed)?
            .set_deadline(deadline);
        let item = session.receive_item(sink)?.ok_or(SyncError::Closed)?;
        self.echoes
            .lock()
            .map_err(|_| SyncError::InvalidState)?
            .record_received(&item, Instant::now());
        Ok((session.peer_id(), item))
    }
}
