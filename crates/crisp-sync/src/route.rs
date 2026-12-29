//! Route metadata is never proof of identity. Only pinned authentication can promote a candidate.
use crate::{DeviceId, Result, SyncError};
pub use crisp_core::sync_route::{MAX_SYNC_ROUTES, RouteKind, classify_endpoint, classify_ip};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, SocketAddr};

pub fn is_lan_ip(ip: IpAddr) -> bool {
    classify_ip(ip) == Some(RouteKind::Lan)
}

pub fn is_tailscale_ip(ip: IpAddr) -> bool {
    classify_ip(ip) == Some(RouteKind::Tailscale)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RouteSource {
    Paired,
    Learned,
    Discovered,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerRoute {
    pub address: SocketAddr,
    pub kind: RouteKind,
    pub source: RouteSource,
}

impl PeerRoute {
    pub fn new(address: SocketAddr, source: RouteSource) -> Result<Self> {
        let kind = classify_endpoint(address).ok_or(SyncError::UnsafeBindAddress)?;
        Ok(Self {
            address,
            kind,
            source,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteProbe {
    pub address: SocketAddr,
    pub kind: RouteKind,
    pub reachable: bool,
    pub rtt_ms: Option<u32>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerProbeReport {
    pub device_id: DeviceId,
    pub selected: Option<SocketAddr>,
    pub selected_kind: Option<RouteKind>,
    pub routes: Vec<RouteProbe>,
}
