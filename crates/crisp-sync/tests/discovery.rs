use crisp_sync::{
    DeviceId, LanAnnouncement, LanDiscovery, Result, RouteKind, SyncError, classify_ip,
    discover_local_ips,
};
use std::{
    net::UdpSocket,
    time::{Duration, Instant},
};

fn announcement(id: u8) -> LanAnnouncement {
    LanAnnouncement {
        version: 1,
        device_id: DeviceId([id; 32]),
        name: "工作站".into(),
        lan_addrs: vec!["127.0.0.1:41738".parse().unwrap()],
    }
}

#[test]
fn bounded_beacons_expire_and_never_redirect_to_other_interfaces() -> Result<()> {
    let sender = UdpSocket::bind("127.0.0.1:0")?;
    // Discovery uses a fixed destination port. An ephemeral port returned by
    // a dropped probe socket can already belong to another process. Re-select
    // only on a bind collision, before the first packet is sent.
    let mut attempts = 0;
    let (dest, mut receiver) = loop {
        let dest = UdpSocket::bind("127.0.0.1:0")?.local_addr()?;
        match LanDiscovery::bind(dest.ip(), dest, announcement(1)) {
            Err(SyncError::Io(err))
                if err.kind() == std::io::ErrorKind::AddrInUse && attempts < 4 =>
            {
                attempts += 1;
            }
            result => break (dest, result?),
        }
    };
    let mut packet = announcement(2);
    sender.send_to(&packet.encode()?, dest)?;
    let now = Instant::now();
    let encoded = packet.encode()?;
    assert_eq!(LanAnnouncement::decode(&encoded, dest.ip())?, packet);
    loop {
        let fresh = receiver.poll(now)?;
        if !fresh.is_empty() {
            assert_eq!(fresh, [packet.clone()]);
            break;
        }
        assert!(now.elapsed() < Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(receiver.peers().count(), 1);
    receiver.poll(now + Duration::from_secs(31))?;
    assert_eq!(receiver.peers().count(), 0);
    assert!(LanAnnouncement::decode(&packet.encode()?, "10.0.0.1".parse().unwrap()).is_err());
    for addr in [
        "8.8.8.8:1",
        "10.0.0.1:0",
        "[fe80::1]:2",
        "100.80.0.1:1",
        "[::ffff:10.0.0.1]:9",
    ] {
        packet.lan_addrs = vec![addr.parse().unwrap()];
        assert!(packet.encode().is_err());
    }
    packet = announcement(2);
    packet.name = "name\n".into();
    assert!(packet.encode().is_err());
    assert!(LanAnnouncement::decode(&[0; 513], dest.ip()).is_err());
    Ok(())
}

#[test]
fn route_priority_is_exclusive_and_local_interfaces_are_filtered() {
    for (ip, kind) in [
        ("127.0.0.1", Some(RouteKind::Lan)),
        ("::1", Some(RouteKind::Lan)),
        ("fd7a:115c:a1e0::1", Some(RouteKind::Tailscale)),
        ("100.64.0.1", Some(RouteKind::Tailscale)),
        ("fd7a:115c:a1e1::1", Some(RouteKind::Lan)),
        ("127.0.0.2", None),
        ("::ffff:127.0.0.1", None),
        ("169.254.1.1", None),
        ("fe80::1", None),
        ("239.255.73.83", None),
        ("8.8.8.8", None),
    ] {
        assert_eq!(classify_ip(ip.parse().unwrap()), kind);
    }
    let ips = discover_local_ips();
    eprintln!("local sync interfaces {ips:?}");
    assert!(
        ips.iter()
            .all(|&ip| !ip.is_loopback() && classify_ip(ip).is_some())
    );
    assert!(
        ips.windows(2)
            .all(|p| p[0] != p[1] && classify_ip(p[0]) <= classify_ip(p[1]))
    );
}
