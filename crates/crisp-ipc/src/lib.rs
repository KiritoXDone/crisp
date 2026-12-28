//! Control frames and immutable, process-scoped snapshot transfers.
mod dto;
mod lease;
pub mod probe;
mod protocol;
#[cfg(unix)]
mod unix;
mod validation;
#[cfg(windows)]
mod windows;

pub use dto::*;
pub use lease::*;
pub use protocol::*;
#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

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
