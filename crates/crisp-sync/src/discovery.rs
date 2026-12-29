//! Local interface discovery and bounded, untrusted LAN hints. No trust store access.
use crate::{
    DeviceId, Result, SyncError, TailscaleDiscovery, classify_ip, discover_tailscale_peers,
    is_lan_ip, is_tailscale_ip, storage::validate_name,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, SocketAddr, UdpSocket},
    process::Command,
    time::{Duration, Instant},
};

pub const DEFAULT_DISCOVERY_ADDR: &str = "239.255.73.83:41739";
const MAX_PACKET: usize = 512;
const TTL: Duration = Duration::from_secs(30);

/// std has no interface iterator. Seed route probes with explicit local addresses
/// so even a short-lived probe never binds a wildcard. No datagram is sent.
fn interface_ips() -> Vec<IpAddr> {
    #[cfg(target_os = "macos")]
    let mut command = Command::new("/sbin/ifconfig");
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let mut cmd = Command::new(
            std::path::PathBuf::from(root)
                .join("System32")
                .join("ipconfig.exe"),
        );
        cmd.creation_flags(0x0800_0000);
        cmd
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut command = {
        let mut cmd = Command::new("ip");
        cmd.args(["-o", "addr", "show", "up"]);
        cmd
    };
    let mut ips = Vec::new();
    if let Ok(out) = command.output() {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let mut fields = line.split_whitespace();
            #[cfg(windows)]
            let next = fields.next_back();
            #[cfg(not(windows))]
            let next = fields
                .find(|s| matches!(*s, "inet" | "inet6"))
                .and_then(|_| fields.next());
            if let Some(ip) =
                next.and_then(|s| s.split(['/', '%', '(']).next()?.parse::<IpAddr>().ok())
            {
                ips.push(ip);
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        // Minimal containers may lack iproute2.
        if let Ok(routes) = std::fs::read_to_string("/proc/net/fib_trie") {
            let mut previous = "";
            for line in routes.lines() {
                if line.contains("/32 host LOCAL")
                    && let Some(ip) = previous
                        .split_whitespace()
                        .last()
                        .and_then(|s| s.parse::<IpAddr>().ok())
                {
                    ips.push(ip);
                }
                previous = line;
            }
        }
        if let Ok(addrs) = std::fs::read_to_string("/proc/net/if_inet6") {
            for line in addrs.lines() {
                if let Some(ip) = line
                    .split_whitespace()
                    .next()
                    .and_then(|s| u128::from_str_radix(s, 16).ok())
                {
                    ips.push(IpAddr::V6(ip.into()));
                }
            }
        }
    }
    ips
}

pub fn discover_local_ips() -> Vec<IpAddr> {
    local_ips(&discover_tailscale_peers())
}

pub fn local_ips(tail: &TailscaleDiscovery) -> Vec<IpAddr> {
    let mut ips = interface_ips();
    if let Some(me) = tail
        .status
        .as_ref()
        .and_then(|status| status.self_peer.as_ref())
    {
        ips.extend(
            me.tailscale_ips
                .iter()
                .copied()
                .filter(|ip| is_tailscale_ip(*ip)),
        );
    }
    ips.sort_by_key(|&ip| (classify_ip(ip), ip));
    ips.dedup();
    ips.retain(|&ip| {
        if ip.is_loopback() || classify_ip(ip).is_none() {
            return false;
        }
        let Ok(socket) = UdpSocket::bind((ip, 0)) else {
            return false;
        };
        [
            "192.0.2.1:9",
            "10.255.255.1:9",
            "172.16.0.1:9",
            "192.168.255.1:9",
            "[fc00::1]:9",
            "100.100.100.100:9",
            "[fd7a:115c:a1e0::1]:9",
        ]
        .iter()
        .any(|endpoint| {
            let target = endpoint.parse::<SocketAddr>().unwrap();
            target.is_ipv4() == ip.is_ipv4()
                && socket.connect(target).is_ok()
                && socket.local_addr().is_ok_and(|a| a.ip() == ip)
        })
    });
    ips
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanAnnouncement {
    pub version: u8,
    pub device_id: DeviceId,
    pub name: String,
    pub lan_addrs: Vec<SocketAddr>,
}

impl LanAnnouncement {
    fn validate(&self) -> Result<()> {
        validate_name(&self.name)?;
        if self.version != 1
            || self.device_id.0 == [0; 32]
            || !(1..=8).contains(&self.lan_addrs.len())
            || self.lan_addrs.iter().enumerate().any(|(i, a)| {
                !is_lan_ip(a.ip())
                    || a.port() == 0
                    || self.lan_addrs[..i].contains(a)
                    || SocketAddr::new(a.ip(), a.port()) != *a
            })
        {
            return Err(SyncError::Protocol);
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let bytes = serde_json::to_vec(self).map_err(|_| SyncError::Protocol)?;
        if bytes.len() > MAX_PACKET {
            return Err(SyncError::FrameSize);
        }
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8], sender: IpAddr) -> Result<Self> {
        if bytes.len() > MAX_PACKET || !is_lan_ip(sender) {
            return Err(SyncError::Protocol);
        }
        let mut packet: Self = serde_json::from_slice(bytes).map_err(|_| SyncError::Protocol)?;
        packet.validate()?;
        // A beacon cannot cause a connection to a third party or a remote loopback.
        packet.lan_addrs.retain(|a| a.ip() == sender);
        packet.validate()?;
        Ok(packet)
    }
}

/// Polled by an enabled worker only. The multicast group is a destination,
/// never a bind address. The caller may use a loopback destination in tests.
pub struct LanDiscovery {
    socket: UdpSocket,
    target: SocketAddr,
    announcement: LanAnnouncement,
    next: Instant,
    entries: HashMap<DeviceId, (LanAnnouncement, Instant)>,
}

impl LanDiscovery {
    pub fn bind(ip: IpAddr, target: SocketAddr, announcement: LanAnnouncement) -> Result<Self> {
        if !is_lan_ip(ip)
            || target.port() == 0
            || !announcement.lan_addrs.iter().any(|a| a.ip() == ip)
            || !(target.ip() == ip && ip.is_loopback()
                || matches!(target.ip(),IpAddr::V4(v) if v.octets()[0]==239)
                    && ip.is_ipv4()
                    && !ip.is_loopback())
        {
            return Err(SyncError::UnsafeBindAddress);
        }
        announcement.encode()?;
        let socket = UdpSocket::bind((ip, target.port()))?;
        socket.set_nonblocking(true)?;
        if let (IpAddr::V4(group), IpAddr::V4(local)) = (target.ip(), ip)
            && group.is_multicast()
        {
            socket.set_multicast_ttl_v4(1)?;
            socket.join_multicast_v4(&group, &local)?;
        }
        Ok(Self {
            socket,
            target,
            announcement,
            next: Instant::now(),
            entries: HashMap::new(),
        })
    }

    /// Return only newly received hints so a cached entry cannot continually reset recovery.
    pub fn poll(&mut self, now: Instant) -> io::Result<Vec<LanAnnouncement>> {
        self.entries
            .retain(|_, (_, seen)| now.saturating_duration_since(*seen) < TTL);
        if now >= self.next {
            self.next = now + Duration::from_secs(5);
            let bytes = self.announcement.encode().map_err(io::Error::other)?;
            self.socket.send_to(&bytes, self.target)?;
        }
        let mut fresh = Vec::new();
        let mut buf = [0; MAX_PACKET + 1];
        for _ in 0..32 {
            let (len, sender) = match self.socket.recv_from(&mut buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                result => result?,
            };
            let Ok(msg) = LanAnnouncement::decode(&buf[..len], sender.ip()) else {
                continue;
            };
            if msg.device_id == self.announcement.device_id
                || (self.entries.len() >= 256 && !self.entries.contains_key(&msg.device_id))
            {
                continue;
            }
            self.entries.insert(msg.device_id, (msg.clone(), now));
            fresh.push(msg);
        }
        Ok(fresh)
    }

    pub fn peers(&self) -> impl Iterator<Item = &LanAnnouncement> {
        self.entries.values().map(|(msg, _)| msg)
    }
}
