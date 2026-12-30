//! Feature-gated entry points for disposable jobs.
mod live;
#[cfg(feature = "media")]
mod media;
#[cfg(any(
    feature = "hardware-mp4",
    all(target_os = "linux", feature = "linux-ffmpeg")
))]
pub(crate) use media::mp4_available;
#[cfg(feature = "sync")]
mod sync;
#[cfg(feature = "vision")]
mod vision;
use std::io;

pub fn run(name: &str, options: &[&str]) -> io::Result<()> {
    let _ = options;
    match name {
        "scroll" if options.is_empty() => live::run(),
        #[cfg(feature = "vision")]
        crisp_vision::NAME => vision::run(options),
        #[cfg(feature = "media")]
        crisp_media::NAME => media::run(options),
        #[cfg(feature = "sync")]
        crisp_sync::NAME => match options {
            [] => sync::run(),
            ["--device-id"] => {
                // Identify an existing pairing public key, never pair or listen implicitly.
                use std::io::{Read, Write};
                let mut key = [0; 32];
                io::stdin().read_exact(&mut key)?;
                io::stdout().write_all(&crisp_sync::DeviceId::from_public_key(&key).0)
            }
            _ => Err(io::Error::other("expected --device-id")),
        },
        #[cfg(not(feature = "vision"))]
        "vision" => Err(disabled(name)),
        #[cfg(not(feature = "media"))]
        "media" => Err(disabled(name)),
        #[cfg(not(feature = "sync"))]
        "sync" => Err(disabled(name)),
        _ => Err(io::Error::other("expected vision, media or sync")),
    }
}

#[cfg(not(all(feature = "vision", feature = "media", feature = "sync")))]
fn disabled(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("{name} worker disabled. Rebuild with --features {name}"),
    )
}

fn negotiate() -> io::Result<Option<(crisp_ipc::Channel, crisp_core::SessionId, u32)>> {
    use crisp_core::SessionId;
    use crisp_ipc::{self as ipc, Frame, Message};
    use std::{process, time::Duration};
    let mut channel = match ipc::inherited() {
        Ok(channel) => channel,
        Err(_) if std::env::var_os("CRISP_AGENT_PID").is_none() => return Ok(None),
        Err(e) => return Err(e),
    };
    ipc::set_timeout(&channel, Some(Duration::from_secs(5)))?;
    Frame {
        request_id: 0,
        session_id: SessionId(0),
        message: Message::Hello(process::id()),
    }
    .write(&mut channel)?;
    let Frame {
        request_id: 0,
        session_id,
        message: Message::Negotiated(ms),
    } = Frame::read(&mut channel)?
    else {
        return Err(io::Error::other("expected negotiation"));
    };
    if session_id.0 == 0 || ms == 0 {
        return Err(io::Error::other("invalid negotiation"));
    }

    Ok(Some((channel, session_id, ms)))
}
