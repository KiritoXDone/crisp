//! Discovery only produces short-lived candidates. A peer label and pin always
//! come from the private trust store, never a hostname or beacon.
use super::{DeviceId, PairedPeer, Reply, Request, SyncNode, SyncStateDir, hex, ipc, sync};
use std::{
    env, io,
    net::SocketAddr,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use sync::{LanAnnouncement, LanDiscovery, PeerRoute, RouteKind, RouteSource, TailscaleDiscovery};

const PORT: u16 = 41738;

fn tailscale() -> TailscaleDiscovery {
    if env::var("CRISP_SYNC_TAILSCALE").as_deref() == Ok("0") {
        TailscaleDiscovery::default()
    } else {
        sync::discover_tailscale_peers()
    }
}

pub(super) fn bind(state: SyncStateDir, discovery: &Discovery) -> io::Result<SyncNode> {
    let mut policy = sync::SyncTransferPolicy::default();
    for (key, field) in [
        ("CRISP_SYNC_LAN_TIMEOUT_MS", &mut policy.lan_connect_timeout),
        ("CRISP_SYNC_LAN_RETRY_MS", &mut policy.lan_recovery_interval),
    ] {
        if let Ok(value) = env::var(key) {
            *field = Duration::from_millis(value.parse().map_err(io::Error::other)?);
        }
    }
    let explicit = env::var_os("CRISP_SYNC_BIND_ADDRS").or_else(|| env::var_os("CRISP_SYNC_BIND"));
    let result = if let Some(list) = explicit {
        let addrs = list
            .to_str()
            .ok_or(io::ErrorKind::InvalidInput)?
            .split(',')
            .map(|s| s.trim().parse::<SocketAddr>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(io::Error::other)?;
        SyncNode::bind_many(&addrs, state, policy)
    } else {
        let ips = sync::discovery::local_ips(&discovery.tail);
        if ips.is_empty() {
            SyncNode::bind(([127, 0, 0, 1], 0).into(), state, policy)
        } else {
            SyncNode::bind_preferred_port(&ips, PORT, state, policy)
        }
    };
    result.map_err(io::Error::other)
}

pub(super) struct Discovery {
    tail: TailscaleDiscovery,
    refresh: Option<mpsc::Receiver<TailscaleDiscovery>>,
    lan: Vec<LanDiscovery>,
}

impl Discovery {
    pub fn new() -> Self {
        Self {
            tail: tailscale(),
            refresh: None,
            lan: Vec::new(),
        }
    }

    pub fn enable(&mut self, node: &SyncNode) -> io::Result<()> {
        if env::var("CRISP_SYNC_TAILSCALE").as_deref() != Ok("0") {
            let (tx, rx) = mpsc::sync_channel(1);
            thread::Builder::new()
                .name("sync-discovery".into())
                .spawn(move || {
                    loop {
                        thread::sleep(Duration::from_secs(20));
                        if tx.send(tailscale()).is_err() {
                            break;
                        }
                    }
                })?;
            self.refresh = Some(rx);
            self.tail_hints(node);
        }
        if env::var("CRISP_SYNC_DISCOVERY").as_deref() == Ok("0") {
            return Ok(());
        }
        let target = env::var("CRISP_SYNC_DISCOVERY_ADDR")
            .unwrap_or_else(|_| sync::discovery::DEFAULT_DISCOVERY_ADDR.into())
            .parse::<SocketAddr>()
            .map_err(io::Error::other)?;
        let mut seen = Vec::new();
        let listeners = node.listen_addrs();
        for addr in &listeners {
            let ip = addr.ip();
            if !sync::is_lan_ip(ip)
                || ip.is_loopback() != target.ip().is_loopback()
                || ip.is_ipv4() != target.is_ipv4()
                || seen.contains(&ip)
            {
                continue;
            }
            seen.push(ip);
            let msg = LanAnnouncement {
                version: 1,
                device_id: node.id(),
                name: "Crisp".into(),
                lan_addrs: listeners
                    .iter()
                    .copied()
                    .filter(|a| a.ip() == ip)
                    .take(8)
                    .collect(),
            };
            match LanDiscovery::bind(ip, target, msg) {
                Ok(beacon) => self.lan.push(beacon),
                Err(e) => eprintln!("sync discovery on {ip}: {e}"),
            }
        }
        Ok(())
    }

    fn tail_peers(&self) -> impl Iterator<Item = &sync::TailscalePeer> {
        self.tail.status.iter().flat_map(|s| &s.peers)
    }

    fn tail_hints(&self, node: &SyncNode) {
        let paired = node.peers();
        for host in self.tail_peers().filter(|host| host.online) {
            for peer in &paired {
                // Correlate only by an existing authenticated Tailscale endpoint.
                let Some(known) = matching_route(peer, host) else {
                    continue;
                };
                let addrs = tail_addrs(host, known.address.port());
                let _ = node.sync_runtime_hints(peer.device_id, &addrs);
            }
        }
    }

    pub fn poll(&mut self, node: &SyncNode) {
        if let Some(Ok(status)) = self.refresh.as_ref().map(|rx| rx.try_recv()) {
            self.tail = status;
            self.tail_hints(node);
        }
        for beacon in &mut self.lan {
            match beacon.poll(Instant::now()) {
                Ok(fresh) => {
                    for msg in fresh {
                        // Unpaired IDs are ignored by the node and remain display-only.
                        let _ = node.sync_runtime_hints(msg.device_id, &msg.lan_addrs);
                    }
                }
                Err(e) => eprintln!("sync LAN discovery: {e}"),
            }
        }
    }

    pub fn describe(
        &self,
        request: &Request,
        me: DeviceId,
        peers: &[PairedPeer],
        node: Option<&SyncNode>,
    ) -> Reply {
        if !matches!(request, Request::ListPeers) {
            return Reply::RouteStatus {
                enabled: node.is_some(),
                device_id_hex: hex(me),
                listen_addrs: node
                    .iter()
                    .flat_map(|n| n.listen_addrs())
                    .map(|a| a.to_string())
                    .collect(),
                paired_count: peers.len() as u32,
                tailscale_available: self.tail.availability == crisp_core::Availability::Available,
            };
        }
        let mut result: Vec<_> = peers
            .iter()
            .map(|peer| {
                let (peer, routes) = node
                    .and_then(|n| n.inspect_peer(peer.device_id).ok())
                    .unwrap_or_else(|| (peer.clone(), peer.routes.clone()));
                let online = node.is_some_and(|n| n.recently_seen(peer.device_id));
                ipc::SyncRoutePeerDto {
                    peer: ipc::SyncPeerDto {
                        device_id_hex: hex(peer.device_id),
                        name: peer.name.clone(),
                        address: peer.last_address.to_string(),
                        via_tailscale: peer.via_tailscale,
                        paired: true,
                        online,
                    },
                    routes: routes
                        .iter()
                        .map(|r| route_dto(*r, peer.active_route))
                        .collect(),
                }
            })
            .collect();
        for msg in self.lan.iter().flat_map(|b| b.peers()) {
            let id = hex(msg.device_id);
            // An unauthenticated beacon must not mark a pinned device online.
            if result.len() < ipc::MAX_SYNC_PEERS
                && !result.iter().any(|p| p.peer.device_id_hex == id)
            {
                result.push(unpaired(id, &msg.name, &msg.lan_addrs, true));
            }
        }
        for host in self.tail_peers() {
            if let Some(index) = peers
                .iter()
                .position(|peer| matching_route(peer, host).is_some())
            {
                result[index].peer.online |= host.online;
                continue;
            }
            let addrs = tail_addrs(host, PORT);
            if !addrs.is_empty() && result.len() < ipc::MAX_SYNC_PEERS {
                result.push(unpaired(
                    "0".repeat(64),
                    &host.host_name,
                    &addrs,
                    host.online,
                ));
            }
        }
        Reply::RoutePeers(result)
    }
}

fn matching_route<'a>(peer: &'a PairedPeer, host: &sync::TailscalePeer) -> Option<&'a PeerRoute> {
    peer.routes
        .iter()
        .find(|r| r.kind == RouteKind::Tailscale && host.tailscale_ips.contains(&r.address.ip()))
}

fn tail_addrs(host: &sync::TailscalePeer, port: u16) -> Vec<SocketAddr> {
    let mut addrs: Vec<_> = host
        .tailscale_ips
        .iter()
        .filter(|ip| sync::is_tailscale_ip(**ip))
        .take(ipc::MAX_SYNC_ROUTES)
        .map(|&ip| SocketAddr::new(ip, port))
        .collect();
    addrs.sort();
    addrs.dedup();
    addrs
}

fn route_dto(route: PeerRoute, active: Option<SocketAddr>) -> ipc::SyncRouteDto {
    use ipc::SyncRouteSourceDto as Source;
    ipc::SyncRouteDto {
        address: route.address.to_string(),
        via_tailscale: route.kind == RouteKind::Tailscale,
        active: Some(route.address) == active,
        source: match route.source {
            RouteSource::Paired => Source::Paired,
            RouteSource::Manual => Source::Manual,
            RouteSource::Learned => Source::Learned,
            RouteSource::Discovered => Source::Discovered,
        },
    }
}

fn unpaired(id: String, name: &str, addrs: &[SocketAddr], online: bool) -> ipc::SyncRoutePeerDto {
    let first = addrs[0];
    let name = if name.trim().is_empty()
        || name.len() > ipc::MAX_NAME_BYTES
        || name.chars().any(char::is_control)
    {
        first.ip().to_string()
    } else {
        name.into()
    };
    ipc::SyncRoutePeerDto {
        peer: ipc::SyncPeerDto {
            device_id_hex: id,
            name,
            address: first.to_string(),
            via_tailscale: sync::is_tailscale_ip(first.ip()),
            online,
            paired: false,
        },
        routes: addrs
            .iter()
            .filter_map(|&addr| PeerRoute::new(addr, RouteSource::Discovered).ok())
            .map(|r| route_dto(r, None))
            .collect(),
    }
}

pub(super) fn probe(node: &SyncNode, peer: DeviceId) -> io::Result<Reply> {
    let report = node.probe_peer(peer).map_err(io::Error::other)?;
    Ok(Reply::ProbeResult {
        device_id_hex: hex(peer),
        selected_address: report.selected.map(|a| a.to_string()),
        selected_via_tailscale: report.selected_kind.map(|k| k == RouteKind::Tailscale),
        routes: report
            .routes
            .into_iter()
            .map(|r| ipc::SyncProbeRouteDto {
                address: r.address.to_string(),
                via_tailscale: r.kind == RouteKind::Tailscale,
                reachable: r.reachable,
                rtt_ms: r.rtt_ms,
                error: r.error,
            })
            .collect(),
    })
}
