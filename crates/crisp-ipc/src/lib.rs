//! Control frames and immutable, process-scoped snapshot transfers.
//!
//! A [`Message::RecordPreviewSeek`] reply uses [`Message::SnapshotReady`] and
//! a read-only handle on the same private channel. [`RecordPreviewDto`] carries
//! only recording metadata and frame timestamps.
mod dto;
mod lease;
pub mod local_file;
pub mod probe;
mod protocol;
#[cfg(unix)]
mod unix;
mod validation;
#[cfg(windows)]
mod windows;

/// Bound the complete frame, including every short read of a slow peer.
pub fn read_until(channel: &Channel, deadline: std::time::Instant) -> std::io::Result<Frame> {
    use std::{
        io::{self, Read},
        time::Instant,
    };
    struct Reader<'a>(&'a Channel, Instant);
    impl Read for Reader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let remaining = self
                .1
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or(io::ErrorKind::TimedOut)?;
            #[cfg(windows)]
            let n = {
                set_timeout(self.0, Some(remaining))?;
                self.0.read(buf)?
            };
            #[cfg(unix)]
            let n = unix::read_ready(self.0, buf, remaining)?;
            if Instant::now() >= self.1 {
                return Err(io::ErrorKind::TimedOut.into());
            }
            Ok(n)
        }
    }
    Frame::read(Reader(channel, deadline))
}

pub use dto::*;
pub use lease::*;
pub use protocol::*;
#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

/// Start a worker on the same private channel as a managed UI. The caller
/// selects the worker arguments. The child retrieves its end via [`inherited`].
pub fn spawn_worker(
    command: &mut std::process::Command,
) -> std::io::Result<(std::process::Child, Channel)> {
    spawn_ui(command)
}

fn invalid(reason: &'static str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, reason)
}

fn nonce() -> std::io::Result<u64> {
    getrandom::u64().map_err(|_| std::io::Error::other("OS randomness unavailable"))
}

pub fn new_session() -> std::io::Result<crisp_core::SessionId> {
    Ok(crisp_core::SessionId(nonce()?.max(1)))
}

#[cfg(test)]
mod tests;
