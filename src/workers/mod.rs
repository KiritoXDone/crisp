//! Feature-gated entry points for disposable jobs.
#[cfg(feature = "media")]
mod media;
#[cfg(feature = "vision")]
mod vision;
use std::io;

pub fn run(name: &str, options: &[&str]) -> io::Result<()> {
    let _ = options;
    match name {
        #[cfg(feature = "vision")]
        crisp_vision::NAME => vision::run(options),
        #[cfg(feature = "media")]
        crisp_media::NAME => media::run(options),
        #[cfg(feature = "sync")]
        crisp_sync::NAME => match options {
            [] => Ok(()),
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
