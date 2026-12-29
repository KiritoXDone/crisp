//! Shared address policy for the IPC boundary and the optional sync worker.
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};

pub const MAX_SYNC_ROUTES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RouteKind {
    Lan,
    Tailscale,
}

pub fn classify_ip(ip: IpAddr) -> Option<RouteKind> {
    match ip {
        IpAddr::V4(v) if matches!(v.octets(), [100, 64..=127, ..]) => Some(RouteKind::Tailscale),
        IpAddr::V6(v) if matches!(v.segments(), [0xfd7a, 0x115c, 0xa1e0, ..]) => {
            Some(RouteKind::Tailscale)
        }
        IpAddr::V4(v) if v.is_private() || v == std::net::Ipv4Addr::LOCALHOST => {
            Some(RouteKind::Lan)
        }
        IpAddr::V6(v) if v.is_unique_local() || v.is_loopback() => Some(RouteKind::Lan),
        _ => None,
    }
}

/// A remote endpoint must have a concrete port and a portable representation.
pub fn classify_endpoint(addr: SocketAddr) -> Option<RouteKind> {
    if addr.port() == 0 || SocketAddr::new(addr.ip(), addr.port()) != addr {
        return None;
    }
    classify_ip(addr.ip())
}
