//! Explicit listeners, authenticated route learning, and per-peer failover.
use std::collections::HashMap;
use std::io::{self, Read};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};

use crate::storage::validate_name;
use crate::transfer::Offer;
use crate::wire::Message;
use crate::{
    BlobRef, BlobSink, ClipboardSyncItem, DeviceId, DeviceIdentity, EchoFilter, MAX_SYNC_ROUTES,
    PairedPeer, PeerProbeReport, PeerRoute, Result, Role, RouteKind, RouteProbe, RouteSource,
    SyncError, SyncSession, SyncStateDir, SyncTransferPolicy, TransferStats, TrustStore,
    classify_ip, is_lan_ip, is_tailscale_ip, validate_bind_addr,
};

#[derive(Default)]
struct Health {
    lan_failed_at: Option<Instant>,
    last_lan: Option<SocketAddr>,
    last_tail: Option<SocketAddr>,
    hints: Vec<(PeerRoute, Instant)>,
    seen: Option<Instant>,
}

impl Health {
    fn candidates(&self, peer: &PairedPeer, sticky: bool) -> Vec<PeerRoute> {
        let mut routes = peer.routes.clone();
        for &(route, ts) in &self.hints {
            if routes.len() < MAX_SYNC_ROUTES
                && ts.elapsed() < Duration::from_secs(30)
                && !routes.iter().any(|r| r.address == route.address)
            {
                routes.push(route);
            }
        }
        routes.sort_by_key(|r| {
            let previous = if r.kind == RouteKind::Lan {
                self.last_lan
            } else {
                self.last_tail
            };
            (
                (r.kind == RouteKind::Tailscale) != sticky,
                Some(r.address) != peer.active_route,
                Some(r.address) != previous,
            )
        });
        routes
    }
}

// Serialize changes to the one on-disk writer. Socket and blob I/O always use snapshots.
struct Registry {
    state: SyncStateDir,
    health: HashMap<DeviceId, Health>,
    epoch: u64,
}

impl Registry {
    fn peer(&self, id: DeviceId) -> Result<&PairedPeer> {
        self.state
            .peers()
            .iter()
            .find(|p| p.device_id == id)
            .ok_or(SyncError::UntrustedPeer)
    }

    fn check(&self, epoch: u64, peer: DeviceId) -> Result<()> {
        if self.epoch != epoch {
            return Err(SyncError::UntrustedPeer);
        }
        self.peer(peer).map(|_| ())
    }

    fn record(
        &mut self,
        peer: DeviceId,
        epoch: u64,
        routes: &[SocketAddr],
        active: Option<SocketAddr>,
        tried_lan: bool,
    ) -> Result<()> {
        self.check(epoch, peer)?;
        let previous = self.peer(peer)?.active_route;
        self.state.merge_peer_routes(peer, routes, active)?;
        let h = self.health.entry(peer).or_default();
        if let Some(last) = previous {
            if is_lan_ip(last.ip()) {
                h.last_lan = previous;
            } else {
                h.last_tail = previous;
            }
        }
        h.seen = Some(Instant::now());
        if let Some(address) = active {
            if is_lan_ip(address.ip()) {
                h.lan_failed_at = None;
                h.last_lan = active;
            } else {
                if tried_lan {
                    h.lan_failed_at = Some(Instant::now());
                }
                h.last_tail = active;
            }
        }
        Ok(())
    }
}

pub struct SyncNode {
    listeners: Vec<(SocketAddr, TcpListener)>,
    next: AtomicUsize,
    nonblocking: AtomicBool,
    registry: Arc<Mutex<Registry>>,
    identity: Arc<DeviceIdentity>,
    policy: SyncTransferPolicy,
    echoes: Arc<Mutex<EchoFilter>>,
}

impl SyncNode {
    pub fn bind(
        address: SocketAddr,
        state: SyncStateDir,
        policy: SyncTransferPolicy,
    ) -> Result<Self> {
        Self::bind_many(&[address], state, policy)
    }

    pub fn bind_many(
        addrs: &[SocketAddr],
        state: SyncStateDir,
        policy: SyncTransferPolicy,
    ) -> Result<Self> {
        Self::bind_all(addrs, state, policy, false)
    }

    pub fn bind_preferred_port(
        ips: &[IpAddr],
        port: u16,
        state: SyncStateDir,
        policy: SyncTransferPolicy,
    ) -> Result<Self> {
        let addrs: Vec<_> = ips.iter().map(|&ip| SocketAddr::new(ip, port)).collect();
        Self::bind_all(&addrs, state, policy, true)
    }

    fn bind_all(
        addrs: &[SocketAddr],
        state: SyncStateDir,
        policy: SyncTransferPolicy,
        preferred: bool,
    ) -> Result<Self> {
        if policy.connect_timeout.is_zero()
            || policy.io_timeout.is_zero()
            || policy.lan_connect_timeout.is_zero()
        {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "zero sync timeout").into());
        }
        let mut unique = Vec::new();
        for &addr in addrs {
            validate_bind_addr(addr)?;
            if !unique.contains(&addr) {
                unique.push(addr);
            }
            if unique.len() > MAX_SYNC_ROUTES {
                return Err(SyncError::InvalidState);
            }
        }
        if unique.is_empty() {
            return Err(SyncError::UnsafeBindAddress);
        }
        unique.sort_by_key(|a| classify_ip(a.ip()));
        let mut listeners = Vec::new();
        for addr in unique {
            let listener = match TcpListener::bind(addr) {
                Err(e) if preferred && e.kind() == io::ErrorKind::AddrInUse => {
                    TcpListener::bind((addr.ip(), 0))?
                }
                other => other?,
            };
            listener.set_nonblocking(true)?;
            listeners.push((listener.local_addr()?, listener));
        }
        Ok(Self {
            listeners,
            next: AtomicUsize::new(0),
            nonblocking: AtomicBool::new(false),
            identity: state.identity.clone(),
            registry: Arc::new(Mutex::new(Registry {
                state,
                health: HashMap::new(),
                epoch: 0,
            })),
            policy,
            echoes: Arc::default(),
        })
    }

    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().expect("sync registry poisoned")
    }

    pub fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
        self.nonblocking.store(enabled, Ordering::Relaxed);
        Ok(())
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.listeners[0].0)
    }
    pub fn listen_addrs(&self) -> Vec<SocketAddr> {
        self.listeners.iter().map(|l| l.0).collect()
    }
    pub fn id(&self) -> DeviceId {
        self.identity.id()
    }
    pub fn has_peers(&self) -> bool {
        !self.registry().state.peers().is_empty()
    }

    pub fn peers(&self) -> Vec<PairedPeer> {
        self.registry().state.peers().to_vec()
    }
    pub fn active_route(&self, peer: DeviceId) -> Option<SocketAddr> {
        self.registry().peer(peer).ok()?.active_route
    }

    pub fn recently_seen(&self, peer: DeviceId) -> bool {
        self.registry()
            .health
            .get(&peer)
            .and_then(|h| h.seen)
            .is_some_and(|ts| ts.elapsed() < Duration::from_secs(30))
    }

    pub fn forget(&self, id: DeviceId) -> Result<bool> {
        let mut reg = self.registry();
        let removed = reg.state.forget(id)?;
        if removed {
            reg.epoch += 1;
            reg.health.remove(&id);
        }
        Ok(removed)
    }

    pub fn add_peer_route(&self, id: DeviceId, address: SocketAddr) -> Result<()> {
        let mut reg = self.registry();
        reg.state.add_peer_route(id, address)?;
        if is_lan_ip(address.ip()) {
            reg.health.entry(id).or_default().lan_failed_at = None;
        }
        Ok(())
    }

    pub fn remove_peer_route(&self, id: DeviceId, address: SocketAddr) -> Result<()> {
        let mut reg = self.registry();
        reg.state.remove_peer_route(id, address)?;
        reg.epoch += 1;
        reg.health
            .entry(id)
            .or_default()
            .hints
            .retain(|(r, _)| r.address != address);
        Ok(())
    }

    pub fn inject_lan_hint(&self, peer: DeviceId, addr: SocketAddr) -> Result<()> {
        if !is_lan_ip(addr.ip()) {
            return Err(SyncError::UnsafeBindAddress);
        }
        self.sync_runtime_hints(peer, &[addr])
    }

    pub fn sync_runtime_hints(&self, peer: DeviceId, addresses: &[SocketAddr]) -> Result<()> {
        if addresses.len() > MAX_SYNC_ROUTES {
            return Err(SyncError::InvalidState);
        }
        let routes = addresses
            .iter()
            .map(|&a| PeerRoute::new(a, RouteSource::Discovered))
            .collect::<Result<Vec<_>>>()?;
        let mut reg = self.registry();
        reg.peer(peer)?;
        let h = reg.health.entry(peer).or_default();
        let now = Instant::now();
        for route in routes {
            if route.kind == RouteKind::Lan {
                h.lan_failed_at = None;
            }
            h.hints.retain(|(r, _)| r.address != route.address);
            h.hints.insert(0, (route, now));
            h.hints.truncate(MAX_SYNC_ROUTES);
        }
        Ok(())
    }

    fn plan(&self, id: DeviceId, probe: bool) -> Result<(Vec<PeerRoute>, TrustStore, u64)> {
        let reg = self.registry();
        let peer = reg.peer(id)?;
        let empty = Health::default();
        let h = reg.health.get(&id).unwrap_or(&empty);
        let sticky = !probe
            && peer.active_route.is_some_and(|a| is_tailscale_ip(a.ip()))
            && h.lan_failed_at
                .is_some_and(|t| t.elapsed() < self.policy.lan_recovery_interval);
        Ok((
            h.candidates(peer, sticky),
            reg.state.trust_store(),
            reg.epoch,
        ))
    }

    /// Take the active route and its candidates under the same lock. Never
    /// combine a pre-transfer pin snapshot with post-transfer route metadata.
    pub fn inspect_peer(&self, id: DeviceId) -> Result<(PairedPeer, Vec<PeerRoute>)> {
        let reg = self.registry();
        let peer = reg.peer(id)?;
        let routes = reg
            .health
            .get(&id)
            .map_or_else(|| peer.routes.clone(), |h| h.candidates(peer, false));
        Ok((peer.clone(), routes))
    }

    pub fn candidate_routes(&self, id: DeviceId) -> Result<Vec<PeerRoute>> {
        Ok(self.inspect_peer(id)?.1)
    }

    pub fn pair_with(
        &self,
        address: SocketAddr,
        name: &str,
        verify: impl FnOnce(DeviceId, &str) -> bool,
    ) -> Result<DeviceId> {
        validate_name(name)?;
        let route = PeerRoute::new(address, RouteSource::Paired)?;
        let stream = TcpStream::connect_timeout(&address, self.timeout(route.kind))?;
        self.configure(&stream)?;
        let local = stream.local_addr()?.ip();
        let mut session =
            SyncSession::pair_confirmed(stream, Role::Initiator, &self.identity, verify)?;
        let remote = exchange_routes(&mut session, self.listen_addrs(), local, address, true)?;
        let channel = session.channel.as_mut().ok_or(SyncError::Closed)?;
        channel.send(&Message::Ack)?;
        if !matches!(channel.receive()?, Message::Ack) {
            return Err(SyncError::Protocol);
        }
        self.save_pair(&session, name, remote)
    }

    pub fn accept_pair(
        &self,
        name: &str,
        verify: impl FnOnce(DeviceId, &str) -> bool,
    ) -> Result<DeviceId> {
        validate_name(name)?;
        let (stream, observed) = self.accept()?;
        let local = stream.local_addr()?.ip();
        let mut session =
            SyncSession::pair_confirmed(stream, Role::Responder, &self.identity, verify)?;
        let remote = exchange_routes(&mut session, self.listen_addrs(), local, observed, false)?;
        if !matches!(
            session
                .channel
                .as_mut()
                .ok_or(SyncError::Closed)?
                .receive()?,
            Message::Ack
        ) {
            return Err(SyncError::Protocol);
        }
        let id = self.save_pair(&session, name, remote)?;
        session
            .channel
            .as_mut()
            .ok_or(SyncError::Closed)?
            .send(&Message::Ack)?;
        Ok(id)
    }

    fn save_pair(
        &self,
        session: &SyncSession,
        name: &str,
        remote: RemoteRoutes,
    ) -> Result<DeviceId> {
        let id = session.peer_id();
        let mut reg = self.registry();
        reg.state
            .save_paired_routes(session, name, &remote.addresses, remote.observed)?;
        reg.health.insert(
            id,
            Health {
                seen: Some(Instant::now()),
                ..Default::default()
            },
        );
        Ok(id)
    }

    fn timeout(&self, kind: RouteKind) -> Duration {
        if kind == RouteKind::Lan {
            self.policy.lan_connect_timeout
        } else {
            self.policy.connect_timeout
        }
    }

    fn authenticate(
        &self,
        route: PeerRoute,
        peer: DeviceId,
        pins: &TrustStore,
    ) -> Result<(SyncSession, IpAddr)> {
        let timeout = self.timeout(route.kind);
        let deadline = deadline(timeout.min(self.policy.io_timeout))?;
        let stream = TcpStream::connect_timeout(&route.address, timeout)?;
        let local = stream.local_addr()?.ip();
        let session = SyncSession::authenticate_until(
            stream,
            Role::Initiator,
            &self.identity,
            pins,
            peer,
            Some(deadline),
        )?;
        Ok((session, local))
    }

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
        let (routes, pins, epoch) = self.plan(peer, false)?;
        let mut last = SyncError::UntrustedPeer;
        let mut tried_lan = false;
        for route in routes {
            self.registry().check(epoch, peer)?;
            tried_lan |= route.kind == RouteKind::Lan;
            let attempt = self
                .authenticate(route, peer, &pins)
                .and_then(|(mut session, local)| {
                    let remote = exchange_routes(
                        &mut session,
                        self.listen_addrs(),
                        local,
                        route.address,
                        true,
                    )?;
                    Ok((session, remote))
                });
            let (mut session, remote) = match attempt {
                Ok(success) => success,
                Err(e) => {
                    last = e;
                    continue;
                }
            };
            self.registry().check(epoch, peer)?;
            session
                .channel
                .as_mut()
                .ok_or(SyncError::Closed)?
                .set_deadline(deadline(self.policy.io_timeout)?);
            // Sending the offer is the commit point. No retry, even on a lost ACK.
            let mut stats = session.send_offer(offer, open)?;
            stats.route = Some(route.address);
            stats.route_kind = Some(route.kind);
            self.registry()
                .record(peer, epoch, &remote.addresses, stats.route, tried_lan)?;
            return Ok(stats);
        }
        Err(last)
    }

    pub fn probe_peer(&self, peer: DeviceId) -> Result<PeerProbeReport> {
        let (candidates, pins, epoch) = self.plan(peer, true)?;
        let mut routes = Vec::new();
        let mut reachable = Vec::new();
        for route in candidates {
            self.registry().check(epoch, peer)?;
            let start = Instant::now();
            let result = self
                .authenticate(route, peer, &pins)
                .and_then(|(s, _)| s.goodbye());
            if result.is_ok() {
                reachable.push(route.address);
            }
            routes.push(RouteProbe {
                address: route.address,
                kind: route.kind,
                reachable: result.is_ok(),
                rtt_ms: result
                    .is_ok()
                    .then(|| start.elapsed().as_millis().min(u32::MAX as u128) as u32),
                error: result.err().map(|e| e.to_string()),
            });
        }
        let selected = reachable.first().copied();
        let mut reg = self.registry();
        reg.check(epoch, peer)?;
        if selected.is_some() {
            reg.record(
                peer,
                epoch,
                &reachable,
                selected,
                routes.iter().any(|r| r.kind == RouteKind::Lan),
            )?;
        } else {
            reg.state.clear_active_route(peer)?;
            reg.health.entry(peer).or_default().seen = None;
        }
        Ok(PeerProbeReport {
            device_id: peer,
            selected,
            selected_kind: selected.and_then(|a| classify_ip(a.ip())),
            routes,
        })
    }

    pub fn receive(&self, sink: &mut impl BlobSink) -> Result<(DeviceId, ClipboardSyncItem)> {
        self.accept_incoming()?.receive(sink)
    }

    pub fn accept_incoming(&self) -> Result<Incoming> {
        let (stream, observed) = self.accept()?;
        let reg = self.registry();
        Ok(Incoming {
            stream,
            observed,
            listeners: self.listen_addrs(),
            deadline: deadline(self.policy.io_timeout.min(self.policy.connect_timeout))?,
            transfer_timeout: self.policy.io_timeout,
            identity: self.identity.clone(),
            trust: reg.state.trust_store(),
            registry: self.registry.clone(),
            epoch: reg.epoch,
            echoes: self.echoes.clone(),
        })
    }

    fn accept(&self) -> Result<(TcpStream, SocketAddr)> {
        loop {
            let first = self.next.load(Ordering::Relaxed);
            for offset in 0..self.listeners.len() {
                let index = (first + offset) % self.listeners.len();
                let (stream, address) = match self.listeners[index].1.accept() {
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                    other => other?,
                };
                self.next.store(index + 1, Ordering::Relaxed);
                validate_bind_addr(address)?;
                stream.set_nonblocking(false)?;
                self.configure(&stream)?;
                return Ok((stream, address));
            }
            if self.nonblocking.load(Ordering::Relaxed) {
                return Err(io::Error::from(io::ErrorKind::WouldBlock).into());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn configure(&self, stream: &TcpStream) -> io::Result<()> {
        stream.set_read_timeout(Some(self.policy.io_timeout))?;
        stream.set_write_timeout(Some(self.policy.io_timeout))
    }
}

fn deadline(timeout: Duration) -> Result<Instant> {
    Instant::now()
        .checked_add(timeout)
        .ok_or(SyncError::InvalidState)
}

struct RemoteRoutes {
    addresses: Vec<SocketAddr>,
    observed: Option<SocketAddr>,
}

fn advertised(mut addresses: Vec<SocketAddr>, local: IpAddr) -> Message {
    addresses.sort_by_key(|a| a.ip() != local);
    Message::PeerRoutes(addresses)
}

fn remote_routes(
    mut addresses: Vec<SocketAddr>,
    socket: SocketAddr,
    outbound: bool,
) -> Result<RemoteRoutes> {
    addresses.retain(|a| socket.ip().is_loopback() || !a.ip().is_loopback());
    // Never store a client's ephemeral source port. Only combine a matching
    // advertised listener with the observed source IP.
    let observed = if outbound {
        Some(socket)
    } else {
        addresses.iter().copied().find(|a| a.ip() == socket.ip())
    };
    if outbound && !addresses.contains(&socket) {
        addresses.truncate(MAX_SYNC_ROUTES - 1);
        addresses.push(socket);
    }
    if addresses.is_empty() {
        return Err(SyncError::Protocol);
    }
    Ok(RemoteRoutes {
        addresses,
        observed,
    })
}

fn exchange_routes(
    session: &mut SyncSession,
    addresses: Vec<SocketAddr>,
    local: IpAddr,
    socket: SocketAddr,
    outbound: bool,
) -> Result<RemoteRoutes> {
    let channel = session.channel.as_mut().ok_or(SyncError::Closed)?;
    channel.send(&advertised(addresses, local))?;
    let Message::PeerRoutes(routes) = channel.receive()? else {
        return Err(SyncError::Protocol);
    };
    remote_routes(routes, socket, outbound)
}

pub struct Incoming {
    stream: TcpStream,
    observed: SocketAddr,
    listeners: Vec<SocketAddr>,
    deadline: Instant,
    transfer_timeout: Duration,
    identity: Arc<DeviceIdentity>,
    trust: TrustStore,
    epoch: u64,
    registry: Arc<Mutex<Registry>>,
    echoes: Arc<Mutex<EchoFilter>>,
}

impl Incoming {
    pub fn receive(self, sink: &mut impl BlobSink) -> Result<(DeviceId, ClipboardSyncItem)> {
        let local = self.stream.local_addr()?.ip();
        let mut session =
            SyncSession::accept_pinned(self.stream, &self.identity, &self.trust, self.deadline)?;
        let peer = session.peer_id();
        let channel = session.channel.as_mut().ok_or(SyncError::Closed)?;
        channel.set_deadline(deadline(self.transfer_timeout)?);
        let (first, remote) = match channel.receive()? {
            Message::PeerRoutes(routes) => {
                let remote = remote_routes(routes, self.observed, false)?;
                channel.send(&advertised(self.listeners, local))?;
                (channel.receive()?, Some(remote))
            }
            first => (first, None), // low-level SyncSession or a probe
        };
        let item = session
            .receive_after(first, sink)?
            .ok_or(SyncError::Closed)?;
        {
            let mut reg = self.registry.lock().map_err(|_| SyncError::InvalidState)?;
            reg.check(self.epoch, peer)?;
            if let Some(remote) = remote {
                reg.record(peer, self.epoch, &remote.addresses, remote.observed, false)?;
            }
        }
        self.echoes
            .lock()
            .map_err(|_| SyncError::InvalidState)?
            .record_received(&item, Instant::now());
        Ok((peer, item))
    }
}
