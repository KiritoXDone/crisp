//! Desktop settings and the explicit, interactive Screenshot fallback use
//! independent connections. Reading settings never probes or opens Screenshot.
#![forbid(unsafe_code)]
pub(super) mod bus;

use super::socket::Socket;
#[cfg(target_os = "linux")]
use bus::Portal;
use std::{fs::File, io, os::unix::fs::FileExt, path::Path, time::Duration};

const INVALID: io::ErrorKind = io::ErrorKind::InvalidData;
const MAX_PNG: u64 = 128 << 20;

fn decode(s: &str) -> io::Result<String> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let mut digit = || {
                bytes
                    .next()
                    .and_then(|v| char::from(v).to_digit(16))
                    .ok_or(INVALID)
            };
            out.push((digit()? * 16 + digit()?) as u8);
        } else {
            out.push(b);
        }
    }
    let text = String::from_utf8(out).map_err(|_| INVALID)?;
    if text.chars().any(char::is_control) {
        return Err(INVALID.into());
    }
    Ok(text)
}

fn session_bus(address: Option<&str>, runtime: Option<&Path>) -> io::Result<(bool, String)> {
    if let Some(addr) = address.filter(|s| !s.is_empty()) {
        if addr.len() > 4096 {
            return Err(INVALID.into());
        }
        for endpoint in addr.split(';').filter_map(|s| s.strip_prefix("unix:")) {
            for part in endpoint.split(',') {
                if let Some(path) = part.strip_prefix("path=") {
                    let path = decode(path)?;
                    if path.starts_with('/') {
                        return Ok((false, path));
                    }
                } else if let Some(name) = part.strip_prefix("abstract=")
                    && !name.is_empty()
                {
                    return Ok((true, decode(name)?));
                }
            }
        }
        return Err(io::ErrorKind::Unsupported.into());
    }
    let path = runtime
        .filter(|p| p.is_absolute())
        .ok_or(INVALID)?
        .join("bus");
    Ok((false, path.to_str().ok_or(INVALID)?.to_owned()))
}

#[cfg(target_os = "linux")]
pub(super) fn connect(timeout: Duration) -> io::Result<Socket> {
    let address = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    let runtime = std::env::var_os("XDG_RUNTIME_DIR");
    connect_address(
        address.as_deref(),
        runtime.as_deref().map(Path::new),
        timeout,
    )
}

#[cfg(target_os = "linux")]
pub(super) fn connect_address(
    address: Option<&str>,
    runtime: Option<&Path>,
    timeout: Duration,
) -> io::Result<Socket> {
    let (abstract_name, path) = session_bus(address, runtime)?;
    use rustix::net::SocketAddrUnix;
    let address = if abstract_name {
        SocketAddrUnix::new_abstract_name(path.as_bytes())?
    } else {
        SocketAddrUnix::new(path)?
    };
    Socket::new(super::socket::connect(address)?, timeout)
}

/// Report the raw GNOME button layout, then block for changes on this thread.
/// A missing settings backend or session bus leaves the caller's default intact.
#[cfg(target_os = "linux")]
pub fn watch_window_button_layout(mut changed: impl FnMut(&str)) -> io::Result<()> {
    bus::watch_layout(connect(Duration::from_millis(750))?, &mut changed)
}

#[cfg(target_os = "linux")]
pub(super) fn available() -> bool {
    connect(Duration::from_millis(500))
        .and_then(Portal::probe)
        .is_ok()
}

/// Ask the desktop portal for an interactive screenshot and return an open,
/// size-checked local PNG at offset zero. This can show a dialog and waits up
/// to 60 seconds. The caller owns PNG decoding. Cancellation is Interrupted.
#[cfg(target_os = "linux")]
pub fn portal_screenshot() -> io::Result<File> {
    open_png(&Portal::probe(connect(Duration::from_secs(60))?)?.screenshot_uri()?)
}

fn open_png(uri: &str) -> io::Result<File> {
    let raw = uri
        .strip_prefix("file://")
        .filter(|s| s.starts_with('/') && !s.contains(['?', '#']))
        .ok_or(INVALID)?;
    let path = decode(raw)?;
    if path.len() > 4096
        || path[1..].split('/').any(|s| matches!(s, "" | "." | ".."))
        || !path.ends_with(".png")
    {
        return Err(INVALID.into());
    }
    let file = crisp_ipc::local_file::open_input(Path::new(&path))?;
    if !(33..=MAX_PNG).contains(&file.metadata()?.len()) {
        return Err(INVALID.into());
    }
    let mut header = [0; 24];
    file.read_exact_at(&mut header, 0)?;
    if &header[..16] != b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR" {
        return Err(INVALID.into());
    }
    let dimension =
        |offset: usize| u32::from_be_bytes(header[offset..offset + 4].try_into().unwrap());
    let (w, h) = (dimension(16), dimension(20));
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 128 << 20 {
        return Err(INVALID.into());
    }
    Ok(file)
}
