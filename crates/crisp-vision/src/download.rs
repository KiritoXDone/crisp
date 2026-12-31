//! Used only by the user-invoked installer, never by an inference request.
use std::{
    io,
    path::Path,
    process::{Command, Stdio},
};

pub fn https(url: &str, target: &Path, limit: u64) -> io::Result<()> {
    #[cfg(windows)]
    let exe =
        std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or(io::ErrorKind::NotFound)?)
            .join(r"System32\curl.exe");
    #[cfg(unix)]
    let exe = "/usr/bin/curl";
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let status = cmd
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "300",
            "--max-filesize",
            &limit.to_string(),
            "--output",
        ])
        .arg(target)
        .arg("--")
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() || target.metadata()?.len() > limit {
        return Err(io::Error::other("model download failed"));
    }
    Ok(())
}
