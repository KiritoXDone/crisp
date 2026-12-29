//! Read-only discovery through the system CLI. Neither a discovered device nor
//! membership in a private network grants a Crisp pairing pin.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::net::{IpAddr, SocketAddr};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use crisp_core::Availability;
use serde::Deserialize;

use crate::{Result, SyncError};

pub use crate::route::is_tailscale_ip;

pub fn is_private_or_loopback(ip: IpAddr) -> bool {
    crate::classify_ip(ip).is_some()
}

pub fn validate_bind_addr(addr: SocketAddr) -> Result<()> {
    if !is_private_or_loopback(addr.ip()) || SocketAddr::new(addr.ip(), addr.port()) != addr {
        return Err(SyncError::UnsafeBindAddress);
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct TailscalePeer {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(default)]
    pub host_name: String,
    #[serde(default, rename = "DNSName")]
    pub dns_name: String,
    #[serde(default, rename = "TailscaleIPs", deserialize_with = "ips")]
    pub tailscale_ips: Vec<IpAddr>,
    #[serde(default, rename = "OS")]
    pub os: String,
    #[serde(default)]
    pub online: bool,
    #[serde(skip)]
    pub is_self: bool,
}

// The daemon can encode a nil Go slice as null.
fn ips<'de, D: serde::Deserializer<'de>>(de: D) -> std::result::Result<Vec<IpAddr>, D::Error> {
    Ok(Option::deserialize(de)?.unwrap_or_default())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleStatus {
    pub backend_state: String,
    pub self_peer: Option<TailscalePeer>,
    pub peers: Vec<TailscalePeer>,
}

#[derive(Debug, Default)]
pub struct TailscaleDiscovery {
    pub availability: Availability,
    pub status: Option<TailscaleStatus>,
}

pub fn parse_status_json(json: &str) -> Result<TailscaleStatus> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Status {
        backend_state: String,
        #[serde(rename = "Self")]
        self_peer: Option<TailscalePeer>,
        peer: Option<BTreeMap<String, TailscalePeer>>,
    }

    let mut status: Status =
        serde_json::from_str(json).map_err(|_| SyncError::InvalidTailscaleStatus)?;
    if status.backend_state.is_empty()
        || (status.backend_state == "Running"
            && status.self_peer.as_ref().is_none_or(|me| me.id.is_empty()))
    {
        return Err(SyncError::InvalidTailscaleStatus);
    }
    if let Some(me) = &mut status.self_peer {
        me.is_self = true;
    }
    Ok(TailscaleStatus {
        backend_state: status.backend_state,
        self_peer: status.self_peer,
        peers: status.peer.unwrap_or_default().into_values().collect(),
    })
}

fn cli_path() -> Option<std::path::PathBuf> {
    let binary = if cfg!(windows) {
        "tailscale.exe"
    } else {
        "tailscale"
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let search = std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(binary));
    #[cfg(target_os = "macos")]
    let search = search.chain(
        [
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
            "/usr/local/bin/tailscale",
            "/opt/homebrew/bin/tailscale",
        ]
        .map(std::path::PathBuf::from),
    );
    #[cfg(windows)]
    let search = search.chain(
        std::env::var_os("ProgramFiles")
            .map(|dir| std::path::PathBuf::from(dir).join("Tailscale").join(binary)),
    );
    let mut candidates = search;
    candidates.find(|p| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        p.is_file()
    })
}

pub fn discover_tailscale_peers() -> TailscaleDiscovery {
    let Some(path) = cli_path() else {
        return TailscaleDiscovery::default();
    };
    let mut command = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command.args(["status", "--json"]);
    discover(&mut command, Duration::from_secs(3))
}

fn discover(command: &mut Command, timeout: Duration) -> TailscaleDiscovery {
    let permission = TailscaleDiscovery {
        availability: Availability::NeedsPermission,
        status: None,
    };
    let (success, stdout, stderr) = match probe(command, timeout) {
        Ok(output) => output,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return permission,
        Err(_) => return TailscaleDiscovery::default(),
    };
    if !success {
        let stderr = stderr.to_ascii_lowercase();
        if ["permission denied", "access denied", "access is denied"]
            .iter()
            .any(|reason| stderr.contains(reason))
        {
            return permission;
        }
    }
    let Ok(status) = parse_status_json(&stdout) else {
        return TailscaleDiscovery::default();
    };
    let connected = status
        .self_peer
        .as_ref()
        .is_some_and(|me| me.online && me.tailscale_ips.iter().copied().any(is_tailscale_ip));
    let availability = match status.backend_state.as_str() {
        "Running" if success && connected => Availability::Available,
        "NeedsLogin" | "NeedsMachineAuth" => Availability::NeedsPermission,
        _ => Availability::Unsupported,
    };
    TailscaleDiscovery {
        availability,
        status: Some(status),
    }
}

// Drain both pipes while the command runs. Bound memory, and never join a
// reader indefinitely if a CLI wrapper's descendant inherited an open pipe.
fn drain(pipe: impl Read + Send + 'static, limit: u64) -> io::Result<Receiver<io::Result<String>>> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new().spawn(move || {
        let mut text = String::new();
        let result = pipe
            .take(limit + 1)
            .read_to_string(&mut text)
            .and_then(|n| {
                if n as u64 > limit {
                    Err(io::ErrorKind::InvalidData.into())
                } else {
                    Ok(text)
                }
            });
        let _ = tx.send(result);
    })?;
    Ok(rx)
}

fn probe(command: &mut Command, timeout: Duration) -> io::Result<(bool, String, String)> {
    let deadline = Instant::now() + timeout;
    let remaining = || deadline.saturating_duration_since(Instant::now());
    // The macOS CLI may be a shell wrapper. Give this probe its own group so
    // cancellation also stops the command holding the other end of the pipes.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let result = (|| {
        let stdout = drain(
            child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?,
            4 << 20,
        )?;
        let stderr = drain(
            child.stderr.take().ok_or(io::ErrorKind::BrokenPipe)?,
            64 << 10,
        )?;
        // Drain before reaping. The child PID cannot be reused for another
        // process group while either reader can still time out.
        let read = |rx: Receiver<io::Result<String>>| {
            rx.recv_timeout(remaining())
                .map_err(|_| io::ErrorKind::TimedOut)?
        };
        let (stdout, stderr) = (read(stdout)?, read(stderr)?);
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok((status.success(), stdout, stderr));
            }
            if remaining().is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(remaining().min(Duration::from_millis(10)));
        }
    })();
    if result.is_err() {
        #[cfg(unix)]
        {
            use rustix::process::{Pid, Signal, kill_process_group};
            let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn cli_probe_handles_exit_status_offline_and_permissions() {
        let check = |script: &str| {
            discover(
                Command::new("sh").args(["-c", script]),
                Duration::from_secs(2),
            )
            .availability
        };
        assert_eq!(
            check(
                r#"echo '{"BackendState":"Running","Self":{"ID":"a","Online":true,"TailscaleIPs":["100.64.0.1"]}}'"#
            ),
            Availability::Available
        );
        assert_eq!(
            check(r#"echo '{"BackendState":"Stopped"}'"#),
            Availability::Unsupported
        );
        assert_eq!(
            check(r#"echo '{"BackendState":"NeedsLogin"}'; exit 1"#),
            Availability::NeedsPermission
        );
        assert_eq!(
            check("echo 'Access denied' >&2; exit 1"),
            Availability::NeedsPermission
        );
        assert_eq!(check("echo not-json"), Availability::Unsupported);
        assert_eq!(
            discover(
                &mut Command::new("crisp-no-such-cli"),
                Duration::from_secs(1)
            )
            .availability,
            Availability::Unsupported
        );
    }

    #[test]
    fn timeout_cancels_a_wrapper_and_its_pipe_holding_child() {
        let start = Instant::now();
        let result = probe(
            Command::new("sh").args(["-c", "sleep 10 & wait"]),
            Duration::from_millis(100),
        );
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
