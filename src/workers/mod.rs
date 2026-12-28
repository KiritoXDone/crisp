//! Phase 0 entry points only. No inference or encoder runtime is initialized.
use std::io;

pub fn run(name: &str) -> io::Result<()> {
    match name {
        #[cfg(feature = "vision")]
        crisp_vision::NAME => {
            std::thread::sleep(crate::config(None)?.warm_idle);
            Ok(())
        }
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
