//! Per-user login registration. The OS entry is the source of truth.
//! Registering never starts an agent in the current session.
use std::{env, io, path::PathBuf};

#[cfg(unix)]
mod desktop;
#[cfg(unix)]
use desktop as backend;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as backend;

fn executable() -> io::Result<PathBuf> {
    let exe = env::current_exe()?;
    #[cfg(target_os = "linux")]
    if let Some(root) = env::var_os("APPDIR").map(PathBuf::from)
        && root.is_absolute()
        && exe == root.join("usr/bin/crisp")
    {
        // The mount disappears at logout. Register the portable file.
        return env::var_os("APPIMAGE")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_file())
            .ok_or(io::ErrorKind::NotFound.into());
    }
    Ok(exe)
}

pub fn enabled() -> io::Result<bool> {
    backend::registration(&executable()?, None)
}

pub fn set_enabled(on: bool) -> io::Result<bool> {
    let after = backend::registration(&executable()?, Some(on))?;
    if after != on {
        return Err(io::Error::other("login item was not updated"));
    }
    Ok(after)
}

/// A console-subsystem executable started by the Run key may own a fresh
/// console. Leave inherited terminals attached for diagnostic CLI sessions.
#[cfg(windows)]
pub fn detach_login_console() {
    use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
    let mut id = 0;
    // SAFETY: One process id fits in the provided DWORD. Only this process
    // is detached, and only when no other process shares its console.
    unsafe {
        if GetConsoleProcessList(&mut id, 1) == 1 && id == std::process::id() {
            FreeConsole();
        }
    }
}
