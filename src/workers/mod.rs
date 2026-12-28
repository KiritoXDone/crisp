//! Feature-gated entry points for disposable jobs.
#[cfg(feature = "vision")]
mod vision;
use std::io;

pub fn run(name: &str, options: &[&str]) -> io::Result<()> {
    let _ = options;
    match name {
        #[cfg(feature = "vision")]
        crisp_vision::NAME => vision::run(options),
        #[cfg(feature = "media")]
        crisp_media::NAME => Ok(()),
        #[cfg(feature = "sync")]
        crisp_sync::NAME => Ok(()),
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
