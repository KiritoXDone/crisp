use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crisp_core::{EventId, PrivacyPolicy};
use crisp_sync::{
    BlobRef, BlobSink, ClipboardSyncItem, Origin, PortableFormat, Representation, Result,
    SyncError, SyncNode, SyncStateDir, SyncTransferPolicy, prepare_sync_item,
};

const TIMEOUT: Duration = Duration::from_secs(5);

fn local() -> SocketAddr {
    ([127, 0, 0, 1], 0).into()
}

fn bind(path: &Path, address: SocketAddr) -> Result<SyncNode> {
    SyncNode::bind(
        address,
        SyncStateDir::open(path)?,
        SyncTransferPolicy {
            io_timeout: TIMEOUT,
            lan_connect_timeout: TIMEOUT,
            ..Default::default()
        },
    )
}

// A released ephemeral port can be claimed by another parallel test. Reopen
// the node on a kernel-assigned port and update only the route to that peer.
fn follow_restart(node: &SyncNode, peer: &SyncNode, previous: SocketAddr) -> Result<()> {
    let current = peer.local_addr()?;
    if current != previous {
        node.add_peer_route(peer.id(), current)?;
        node.remove_peer_route(peer.id(), previous)?;
    }
    Ok(())
}

fn pair(a: &mut SyncNode, b: &mut SyncNode) -> Result<()> {
    let (a_id, b_id) = (a.id(), b.id());
    let address = b.local_addr()?;
    // Simulate comparing the displays over an independent channel.
    let (tx_a, rx_a) = mpsc::channel();
    let (tx_b, rx_b) = mpsc::channel();
    thread::scope(|scope| {
        let client = scope.spawn(move || {
            a.pair_with(address, "Desktop", |id, sas| {
                assert_eq!(id, b_id);
                assert_eq!(sas.len(), 6);
                assert!(sas.bytes().all(|byte| byte.is_ascii_digit()));
                tx_a.send(sas.to_owned()).unwrap();
                rx_b.recv_timeout(TIMEOUT).unwrap() == sas
            })
        });
        let server = b.accept_pair("Laptop", |id, sas| {
            assert_eq!(id, a_id);
            tx_b.send(sas.to_owned()).unwrap();
            rx_a.recv_timeout(TIMEOUT).unwrap() == sas
        });
        assert_eq!(client.join().unwrap()?, b_id);
        assert_eq!(server?, a_id);
        Ok(())
    })
}

fn text(bytes: &[u8]) -> ClipboardSyncItem {
    ClipboardSyncItem {
        event_id: EventId(5),
        timestamp_ms: 1700000000000,
        origin: Origin::Clipboard,
        provenance_parent_id: None,
        policy: PrivacyPolicy {
            allow_sync: true,
            allow_history: true,
        },
        flags: Default::default(),
        representations: vec![Representation {
            item_order: 0,
            format: PortableFormat::PlainTextUtf8,
            blob: BlobRef::for_bytes(bytes),
        }],
    }
}

#[derive(Default)]
struct Sink {
    received: Vec<u8>,
    policy: Option<PrivacyPolicy>,
}

impl BlobSink for Sink {
    type Pending = Vec<u8>;

    fn contains(&self, _: BlobRef) -> io::Result<bool> {
        Ok(false)
    }

    fn begin(&mut self, _: BlobRef, policy: PrivacyPolicy) -> io::Result<Self::Pending> {
        self.policy = Some(policy);
        Ok(Vec::new())
    }

    fn commit(&mut self, blob: BlobRef, data: Self::Pending) -> io::Result<()> {
        assert_eq!(blob, BlobRef::for_bytes(&data));
        self.received = data;
        Ok(())
    }
}

fn transfer(
    a: &SyncNode,
    b: &SyncNode,
    item: &ClipboardSyncItem,
    bytes: &[u8],
) -> Result<ClipboardSyncItem> {
    let mut sink = Sink::default();
    let target = b.id();
    thread::scope(|scope| {
        let sender = scope.spawn(|| a.push(target, item, |_| Ok(bytes)));
        let (source, received) = b.receive(&mut sink)?;
        let stats = sender.join().unwrap()?;
        assert_eq!(stats.bytes, bytes.len() as u64);
        assert_eq!(stats.blobs, 1);
        assert_eq!(source, a.id());
        assert_eq!(received, prepare_sync_item(item)?);
        assert_eq!(sink.received, bytes);
        assert_eq!(sink.policy, Some(received.policy));
        Ok(received)
    })
}

fn never_open(_: BlobRef) -> io::Result<io::Empty> {
    panic!("rejected transfer opened a blob")
}

#[test]
fn paired_nodes_restart_exchange_blobs_and_block_echoes_and_exclusions_before_tcp() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (left, right) = (root.path().join("a"), root.path().join("b"));
    let (mut a, mut b) = (bind(&left, local())?, bind(&right, local())?);
    let (a_id, b_id) = (a.id(), b.id());
    let (a_addr, b_addr) = (a.local_addr()?, b.local_addr()?);
    pair(&mut a, &mut b)?;
    drop((a, b));

    let (a, b) = (bind(&left, local())?, bind(&right, local())?);
    assert_eq!((a.id(), b.id()), (a_id, b_id));
    assert_eq!(a.peers()[0].last_address, b_addr);
    assert_eq!(b.peers()[0].last_address, a_addr);
    assert_eq!(b.peers()[0].name, "Laptop");
    assert!(!a.peers()[0].via_tailscale);
    follow_restart(&a, &b, b_addr)?;
    follow_restart(&b, &a, a_addr)?;
    let mut item = text(b"hello");
    item.flags.exclude_history = true;
    let mut local_copy = transfer(&a, &b, &item, b"hello")?;
    assert!(!local_copy.policy.allow_history);
    local_copy.event_id = EventId(42);
    local_copy.timestamp_ms += 500;
    local_copy.flags = Default::default();

    // Keep the real listener bound. No receive loop is running, so even a
    // handshake-only connection would remain in its accept queue.
    let routes = b.candidate_routes(a_id)?;
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].address, a.local_addr()?);
    a.set_nonblocking(true)?;
    assert!(matches!(
        b.push(a_id, &local_copy, never_open),
        Err(SyncError::EchoSuppressed)
    ));
    let mut excluded = text(b"secret");
    excluded.policy.allow_sync = false;
    assert!(matches!(
        b.push(a_id, &excluded, never_open),
        Err(SyncError::SyncExcluded)
    ));
    excluded.policy.allow_sync = true;
    excluded.flags.exclude_sync = true;
    excluded.representations.clear();
    assert!(matches!(
        b.push(a_id, &excluded, never_open),
        Err(SyncError::SyncExcluded)
    ));
    let mut huge = text(b"image");
    huge.representations[0].blob.byte_len = 50 * 1024 * 1024;
    assert!(matches!(
        b.push(a_id, &huge, never_open),
        Err(SyncError::TransferTooLarge)
    ));
    assert!(matches!(
        a.accept_incoming(),
        Err(SyncError::Io(err)) if err.kind() == io::ErrorKind::WouldBlock
    ));
    a.set_nonblocking(false)?;
    transfer(&b, &a, &text(b"local edit"), b"local edit")?;
    Ok(())
}

#[test]
fn accepts_multiple_pins_on_one_ip_and_remembers_revocations() -> Result<()> {
    let root = tempfile::tempdir()?;
    let hub = root.path().join("hub");
    let mut a = bind(&hub, local())?;
    let mut b = bind(&root.path().join("b"), local())?;
    let mut c = bind(&root.path().join("c"), local())?;
    pair(&mut b, &mut a)?;
    pair(&mut c, &mut a)?;
    assert_eq!(a.peers().len(), 2);
    transfer(&b, &a, &text(b"B"), b"B")?;
    transfer(&c, &a, &text(b"C"), b"C")?;
    let (id, addr) = (a.id(), a.local_addr()?);
    assert!(a.forget(b.id())?);
    assert!(!a.forget(b.id())?);
    drop(a);
    let a = bind(&hub, local())?;
    assert_eq!(a.peers().len(), 1);
    follow_restart(&b, &a, addr)?;
    follow_restart(&c, &a, addr)?;
    assert!(matches!(
        a.push(b.id(), &text(b"new"), never_open),
        Err(SyncError::UntrustedPeer)
    ));
    thread::scope(|scope| {
        let revoked = scope.spawn(|| b.push(id, &text(b"again"), never_open));
        let mut sink = Sink::default();
        assert!(matches!(
            a.receive(&mut sink),
            Err(SyncError::UntrustedPeer)
        ));
        assert!(revoked.join().unwrap().is_err());
        assert!(sink.policy.is_none());
    });
    transfer(&c, &a, &text(b"still trusted"), b"still trusted")?;
    Ok(())
}

#[test]
fn declined_sas_never_persists_a_pin() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (a_dir, b_dir) = (root.path().join("a"), root.path().join("b"));
    let a = bind(&a_dir, local())?;
    let b = bind(&b_dir, local())?;
    let addr = b.local_addr()?;
    thread::scope(|scope| {
        let client = scope.spawn(|| a.pair_with(addr, "b", |_, _| true));
        assert!(matches!(
            b.accept_pair("a", |_, _| false),
            Err(SyncError::PairingRejected)
        ));
        assert!(client.join().unwrap().is_err());
    });
    drop((a, b));
    for path in [a_dir, b_dir] {
        assert!(SyncStateDir::open(&path)?.peers().is_empty());
    }
    Ok(())
}

#[test]
fn policy_counts_each_offered_blob_once_and_bounds_handshake_io() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut a = SyncNode::bind(
        local(),
        SyncStateDir::open(&root.path().join("a"))?,
        SyncTransferPolicy {
            max_auto_blob_bytes: 5,
            io_timeout: Duration::from_secs(1),
            ..Default::default()
        },
    )?;
    let mut b = bind(&root.path().join("b"), local())?;
    pair(&mut a, &mut b)?;
    let mut item = text(b"12345");
    item.representations.push(Representation {
        item_order: 1,
        ..item.representations[0]
    });
    transfer(&a, &b, &item, b"12345")?;
    item.representations[1].blob = BlobRef::for_bytes(b"6");
    assert!(matches!(
        a.push(b.id(), &item, never_open),
        Err(SyncError::TransferTooLarge)
    ));

    let _silent = TcpStream::connect(a.local_addr()?)?;
    assert!(
        matches!(a.receive(&mut Sink::default()), Err(SyncError::Io(e))
        if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut))
    );
    Ok(())
}

#[test]
fn wildcard_and_public_node_binds_fail_before_opening_a_socket() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("sync");
    for addr in ["0.0.0.0:0", "[::]:0", "8.8.8.8:0"] {
        assert!(matches!(
            bind(&dir, addr.parse().unwrap()),
            Err(SyncError::UnsafeBindAddress)
        ));
    }
    Ok(())
}

#[test]
fn slow_drip_cannot_extend_inbound_handshake() -> Result<()> {
    use std::{io::Write, time::Instant};
    let root = tempfile::tempdir()?;
    let node = SyncNode::bind(
        local(),
        SyncStateDir::open(&root.path().join("state"))?,
        SyncTransferPolicy {
            connect_timeout: Duration::from_millis(120),
            io_timeout: Duration::from_secs(2),
            ..Default::default()
        },
    )?;
    let mut client = TcpStream::connect(node.local_addr()?)?;
    let incoming = node.accept_incoming()?;
    let start = Instant::now();
    let writer = thread::spawn(move || {
        for b in 32u32.to_le_bytes().into_iter().chain([0; 32]) {
            if client.write_all(&[b]).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(30));
        }
    });
    assert!(
        matches!(incoming.receive(&mut Sink::default()),Err(SyncError::Io(e)) if matches!(e.kind(),io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock))
    );
    assert!(start.elapsed() < Duration::from_millis(800));
    writer.join().unwrap();
    Ok(())
}

#[test]
fn multi_listener_pairing_probes_and_refreshes_authenticated_return_addresses() -> Result<()> {
    use crisp_sync::RouteKind;
    let dir = tempfile::tempdir()?;
    let endpoints = [local(), "[::1]:0".parse().unwrap(), local()];
    let bind_many = |name: &str| {
        SyncNode::bind_many(
            &endpoints,
            SyncStateDir::open(&dir.path().join(name))?,
            Default::default(),
        )
    };
    let (mut a, mut b) = (bind_many("a")?, bind_many("b")?);
    pair(&mut a, &mut b)?;
    for (node, peer) in [(&a, &b), (&b, &a)] {
        let addrs = peer.listen_addrs();
        assert_eq!(addrs.len(), 2);
        assert_eq!(peer.local_addr()?, addrs[0]);
        assert_eq!(
            node.peers()[0]
                .routes
                .iter()
                .map(|r| r.address)
                .collect::<Vec<_>>(),
            addrs
        );
    }
    thread::scope(|scope| -> Result<()> {
        let probe = scope.spawn(|| a.probe_peer(b.id()));
        for _ in 0..2 {
            assert!(matches!(
                b.receive(&mut Sink::default()),
                Err(SyncError::Closed)
            ));
        }
        let report = probe.join().unwrap()?;
        assert_eq!(report.selected, Some(b.local_addr()?));
        assert_eq!(report.selected_kind, Some(RouteKind::Lan));
        assert_eq!(report.routes.len(), 2);
        assert!(
            report
                .routes
                .iter()
                .all(|r| r.reachable && r.rtt_ms.is_some() && r.error.is_none())
        );
        Ok(())
    })?;
    let old = b.listen_addrs();
    drop(b);
    let b = bind(&dir.path().join("b"), local())?;
    transfer(&b, &a, &text(b"changed port"), b"changed port")?;
    assert_eq!(a.active_route(b.id()), Some(b.local_addr()?));
    assert!(a.peers()[0].routes.iter().any(|r| r.address == old[1]));
    transfer(&a, &b, &text(b"reply"), b"reply")?;
    Ok(())
}

#[test]
fn no_retry_after_authenticated_offer_or_open_and_no_tcp_for_private_items() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut a, mut b) = (
        bind(&dir.path().join("a"), local())?,
        bind(&dir.path().join("b"), local())?,
    );
    pair(&mut a, &mut b)?;
    let backup = TcpListener::bind(local())?;
    backup.set_nonblocking(true)?;
    a.add_peer_route(b.id(), backup.local_addr()?)?;
    b.set_nonblocking(true)?;
    for marker in 0..5 {
        let mut item = text(b"private");
        match marker {
            0 => item.flags.concealed = true,
            1 => item.flags.transient = true,
            2 => item.flags.auto_generated = true,
            3 => item.flags.exclude_sync = true,
            _ => item.policy.allow_sync = false,
        }
        assert!(matches!(
            a.push(b.id(), &item, never_open),
            Err(SyncError::SyncExcluded)
        ));
    }
    assert!(
        matches!(b.accept_incoming(),Err(SyncError::Io(e)) if e.kind()==io::ErrorKind::WouldBlock)
    );
    b.set_nonblocking(false)?;
    thread::scope(|scope| {
        let sender = scope.spawn(|| {
            a.push(b.id(), &text(b"broken"), |_| -> io::Result<io::Empty> {
                Err(io::ErrorKind::UnexpectedEof.into())
            })
        });
        assert!(b.receive(&mut Sink::default()).is_err());
        assert!(sender.join().unwrap().is_err());
    });
    assert_eq!(
        backup.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    Ok(())
}

#[test]
fn reject_unsafe_batch_before_binding_and_allow_only_automatic_port_fallback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let state = || SyncStateDir::open(&dir.path().join("state"));
    let occupied = TcpListener::bind(local())?;
    let addr = occupied.local_addr()?;
    for addrs in [vec![], vec![addr, "[::]:0".parse().unwrap()]] {
        assert!(matches!(
            SyncNode::bind_many(&addrs, state()?, Default::default()),
            Err(SyncError::UnsafeBindAddress)
        ));
    }
    assert!(SyncNode::bind_many(&[addr], state()?, Default::default()).is_err());
    let node =
        SyncNode::bind_preferred_port(&[addr.ip()], addr.port(), state()?, Default::default())?;
    assert_ne!(node.local_addr()?, addr);
    Ok(())
}

fn local_interfaces() -> Option<(SocketAddr, SocketAddr)> {
    let ips = crisp_sync::discover_local_ips();
    let find = |kind| {
        ips.iter()
            .find(|ip| ip.is_ipv4() && crisp_sync::classify_ip(**ip) == Some(kind))
            .map(|ip| SocketAddr::new(*ip, 0))
    };
    Some((
        find(crisp_sync::RouteKind::Lan)?,
        find(crisp_sync::RouteKind::Tailscale)?,
    ))
}

fn deliver(a: &SyncNode, b: &SyncNode, data: &[u8], addr: SocketAddr) -> Result<()> {
    thread::scope(|scope| {
        let sender = scope.spawn(|| a.push(b.id(), &text(data), |_| Ok(data)));
        let mut sink = Sink::default();
        let (source, _) = b.receive(&mut sink)?;
        let stats = sender.join().unwrap()?;
        assert_eq!(source, a.id());
        assert_eq!(sink.received, data);
        assert_eq!(stats.route, Some(addr));
        assert_eq!(stats.route_kind, crisp_sync::classify_ip(addr.ip()));
        assert_eq!(a.active_route(b.id()), Some(addr));
        Ok(())
    })
}

#[test]
fn real_lan_failover_stickiness_recovery_and_remote_loopback_filtering() -> Result<()> {
    let Some((lan, tail)) = local_interfaces() else {
        eprintln!("SKIP LAN/Tailscale test requires both local IPv4 interfaces");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let policy = SyncTransferPolicy {
        lan_recovery_interval: Duration::from_millis(500),
        ..Default::default()
    };
    let create = |name: &str, addrs: &[SocketAddr]| {
        SyncNode::bind_many(addrs, SyncStateDir::open(&dir.path().join(name))?, policy)
    };
    let mut a = create("a", &[tail, lan, local()])?;
    let mut b = create("b", &[tail, lan, local()])?;
    pair(&mut a, &mut b)?;
    for (node, peer) in [(&a, &b), (&b, &a)] {
        let routes = &node.peers()[0].routes;
        assert_eq!(routes.len(), 2);
        assert_eq!(routes[0].address, peer.local_addr()?);
        assert_eq!(routes[1].address, peer.listen_addrs()[2]);
    }
    let (primary, backup) = (b.local_addr()?, b.listen_addrs()[2]);
    deliver(&a, &b, b"direct", primary)?;
    b.set_nonblocking(true)?;
    assert!(
        matches!(b.accept_incoming(),Err(SyncError::Io(e)) if e.kind()==io::ErrorKind::WouldBlock)
    );
    b.set_nonblocking(false)?;
    thread::scope(|scope| -> Result<()> {
        let job = scope.spawn(|| a.probe_peer(b.id()));
        for _ in 0..2 {
            assert!(matches!(
                b.receive(&mut Sink::default()),
                Err(SyncError::Closed)
            ));
        }
        let report = job.join().unwrap()?;
        assert_eq!(report.selected, Some(primary));
        assert_eq!(report.routes.len(), 2);
        assert!(
            report
                .routes
                .iter()
                .all(|r| r.reachable && r.rtt_ms.is_some())
        );
        Ok(())
    })?;
    deliver(&b, &a, b"echo from LAN", a.local_addr()?)?;
    drop(b);
    let b = create("b", &[backup])?;
    let start = std::time::Instant::now();
    deliver(&a, &b, b"failover", backup)?;
    assert!(start.elapsed() < policy.lan_connect_timeout);
    assert!(matches!(
        a.push(b.id(), &text(b"echo from LAN"), never_open),
        Err(SyncError::EchoSuppressed)
    ));
    let observer = TcpListener::bind(primary)?;
    observer.set_nonblocking(true)?;
    deliver(&a, &b, b"sticky", backup)?;
    assert_eq!(
        observer.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    drop(observer);
    // Exercise the reverse direction over Tailscale too.
    b.remove_peer_route(a.id(), a.local_addr()?)?;
    deliver(&b, &a, b"echo from tail", a.listen_addrs()[2])?;
    drop(b);
    let b = create("b", &[primary, backup])?;
    thread::sleep(policy.lan_recovery_interval);
    deliver(&a, &b, b"recovered", primary)?;
    assert!(matches!(
        a.push(b.id(), &text(b"echo from tail"), never_open),
        Err(SyncError::EchoSuppressed)
    ));
    eprintln!("verified direct {primary} -> fallback {backup} -> sticky -> recovered {primary}");

    // A newly received LAN announcement can cut the cooldown short.
    drop(b);
    let b = create("b", &[backup])?;
    deliver(&a, &b, b"away again", backup)?;
    drop(b);
    let b = create("b", &[primary, backup])?;
    a.inject_lan_hint(b.id(), primary)?;
    assert_eq!(a.active_route(b.id()), Some(backup));
    deliver(&a, &b, b"fresh hint", primary)?;

    // Even inside the cooldown, losing Tailscale must leave LAN as a backup.
    drop(b);
    let b = create("b", &[backup])?;
    deliver(&a, &b, b"sticky again", backup)?;
    drop(b);
    let b = create("b", &[primary])?;
    deliver(&a, &b, b"tail down", primary)?;
    Ok(())
}

#[test]
fn rogue_beacon_cannot_see_an_offer_or_replace_a_pin_and_falls_back() -> Result<()> {
    let Some((lan, tail)) = local_interfaces() else {
        eprintln!("SKIP spoof failover requires both local IPv4 interfaces");
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let mut a = bind(&dir.path().join("a"), tail)?;
    let mut b = bind(&dir.path().join("b"), tail)?;
    let rogue = bind(&dir.path().join("rogue"), lan)?;
    pair(&mut a, &mut b)?;
    let original = a.peers()[0].clone();
    let hint = rogue.local_addr()?;
    a.inject_lan_hint(b.id(), hint)?;
    assert_eq!(a.candidate_routes(b.id())?[0].address, hint);
    assert_eq!(a.peers(), std::slice::from_ref(&original));
    thread::scope(|scope| -> Result<()> {
        let fake = scope.spawn(|| {
            let mut sink = Sink::default();
            assert!(matches!(
                rogue.receive(&mut sink),
                Err(SyncError::UntrustedPeer)
            ));
            assert!(sink.policy.is_none() && sink.received.is_empty());
        });
        deliver(&a, &b, b"only for B", b.local_addr()?)?;
        fake.join().unwrap();
        Ok(())
    })?;
    assert_eq!(a.peers(), [original]);
    assert!(rogue.peers().is_empty());
    Ok(())
}

#[test]
fn failed_probes_clear_selection_and_a_fresh_hint_requires_pinned_authentication() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (mut a, mut b) = (
        bind(&dir.path().join("a"), local())?,
        bind(&dir.path().join("b"), local())?,
    );
    pair(&mut a, &mut b)?;
    let peer = b.id();
    let old = b.local_addr()?;
    drop(b);
    let report = a.probe_peer(peer)?;
    assert!(report.selected.is_none() && report.selected_kind.is_none());
    assert!(report.routes[0].error.is_some() && report.routes[0].rtt_ms.is_none());
    assert_eq!(a.active_route(peer), None);
    let rogue = bind(&dir.path().join("rogue"), local())?;
    a.inject_lan_hint(peer, rogue.local_addr()?)?;
    thread::scope(|scope| -> Result<()> {
        let job = scope.spawn(|| a.probe_peer(peer));
        assert!(matches!(
            rogue.receive(&mut Sink::default()),
            Err(SyncError::UntrustedPeer)
        ));
        let report = job.join().unwrap()?;
        assert_eq!(report.selected, None);
        assert_eq!(
            report.routes[1].error,
            Some(SyncError::UntrustedPeer.to_string())
        );
        Ok(())
    })?;
    assert_eq!(a.peers()[0].last_address, old);
    assert_eq!(a.peers()[0].routes.len(), 1);
    a.remove_peer_route(peer, old).unwrap_err();
    drop(rogue);
    let b = bind(&dir.path().join("b"), local())?;
    let addr = b.local_addr()?;
    a.inject_lan_hint(peer, addr)?;
    assert_eq!(a.active_route(peer), None);
    deliver(&a, &b, b"fresh address", addr)?;
    drop(a);
    let stored = SyncStateDir::open(&dir.path().join("a"))?;
    assert_eq!(stored.peers()[0].active_route, Some(addr));
    assert!(
        stored.peers()[0]
            .routes
            .iter()
            .any(|r| r.address == addr && r.source == crisp_sync::RouteSource::Learned)
    );
    Ok(())
}
