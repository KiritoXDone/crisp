use std::net::{IpAddr, SocketAddr};

use crisp_sync::{
    SyncError, is_private_or_loopback, is_tailscale_ip, parse_status_json, validate_bind_addr,
};

#[test]
fn parses_self_magic_dns_offline_peers_and_exit_nodes() {
    let json = r#"{
        "Version": "1.80.3", "BackendState": "Running", "TUN": true,
        "TailscaleIPs": ["100.64.0.7", "fd7a:115c:a1e0::7"],
        "Self": {
            "ID": "node123", "HostName": "studio", "DNSName": "studio.tail123.ts.net.",
            "OS": "macOS", "Online": true, "TailscaleIPs": ["100.64.0.7", "fd7a:115c:a1e0::7"]
        },
        "MagicDNSSuffix": "tail123.ts.net",
        "Peer": {
            "nodekey:aaa": {
                "ID": "node456", "HostName": "router", "DNSName": "router.tail123.ts.net.",
                "OS": "linux", "Online": true, "ExitNode": true, "ExitNodeOption": true,
                "TailscaleIPs": ["100.87.1.2"], "AllowedIPs": ["0.0.0.0/0", "::/0"]
            },
            "nodekey:bbb": {
                "ID": "node789", "HostName": "phone", "OS": "iOS", "Online": false,
                "TailscaleIPs": ["100.100.2.3"], "LastSeen": "2026-01-01T12:00:00Z"
            }
        }
    }"#;
    let status = parse_status_json(json).unwrap();
    assert_eq!(status.backend_state, "Running");
    let me = status.self_peer.unwrap();
    assert!(me.is_self && me.online);
    assert_eq!(me.id, "node123");
    assert_eq!(me.host_name, "studio");
    assert_eq!(me.os, "macOS");
    assert_eq!(me.tailscale_ips.len(), 2);
    assert!(me.tailscale_ips.into_iter().all(is_tailscale_ip));
    assert_eq!(status.peers.len(), 2);
    let router = &status.peers[0];
    assert!(!router.is_self && router.online);
    assert_eq!(router.dns_name, "router.tail123.ts.net.");
    assert_eq!(
        router.tailscale_ips,
        ["100.87.1.2".parse::<IpAddr>().unwrap()]
    );
    assert!(!status.peers[1].online);
    assert_eq!(status.peers[1].host_name, "phone");
}

#[test]
fn handles_disconnected_status_and_rejects_malformed_input() {
    let status =
        parse_status_json(r#"{"BackendState":"Stopped","Self":null,"Peer":null}"#).unwrap();
    assert!(status.self_peer.is_none() && status.peers.is_empty());
    for bad in [
        "{",
        "null",
        "{}",
        r#"{"BackendState":"Running"}"#,
        r#"{"BackendState":"Running","Self":{"ID":"a","TailscaleIPs":["invalid"]}}"#,
        r#"{"BackendState":"Running","Self":{"ID":"a"},"Peer":[]}"#,
    ] {
        assert!(matches!(
            parse_status_json(bad),
            Err(SyncError::InvalidTailscaleStatus)
        ));
    }
}

#[test]
fn bind_policy_is_an_explicit_allowlist() {
    for (addresses, tailscale, allowed) in [
        (
            &[
                "100.64.0.0",
                "100.127.255.255",
                "fd7a:115c:a1e0::",
                "fd7a:115c:a1e0:ffff::1",
            ][..],
            true,
            true,
        ),
        (
            &[
                "10.1.2.3",
                "172.16.0.1",
                "172.31.255.255",
                "192.168.1.2",
                "127.0.0.1",
                "::1",
                "fc00::1",
                "fd7a:115c:a1e1::1",
            ][..],
            false,
            true,
        ),
        (
            &[
                "100.63.255.255",
                "100.128.0.0",
                "172.32.0.1",
                "0.0.0.0",
                "::",
                "8.8.8.8",
                "2001:4860:4860::8888",
                "::ffff:8.8.8.8",
                "169.254.1.2",
                "fe80::1",
                "ff02::1",
            ][..],
            false,
            false,
        ),
    ] {
        for addr in addresses {
            let ip = addr.parse().unwrap();
            assert_eq!(is_tailscale_ip(ip), tailscale, "{ip}");
            assert_eq!(is_private_or_loopback(ip), allowed, "{ip}");
            let result = validate_bind_addr(SocketAddr::new(ip, 0));
            if allowed {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(SyncError::UnsafeBindAddress)), "{ip}");
            }
        }
    }
}
