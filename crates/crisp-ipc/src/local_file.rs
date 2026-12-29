//! OS handle checks for local file references crossing the control channel.
use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
};

fn denied() -> io::Error {
    io::ErrorKind::PermissionDenied.into()
}

pub fn open_input(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(denied());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(denied());
        }
    }
    Ok(file)
}

pub fn open_directory(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_dir() {
        return Err(denied());
    }
    #[cfg(windows)]
    if info(&file)?.dwFileAttributes
        & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
        != 0
    {
        return Err(denied());
    }
    Ok(file)
}

#[cfg(unix)]
pub fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn info(
    file: &File,
) -> io::Result<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
    let mut result = Default::default();
    // SAFETY: The file handle and correctly sized output live through the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut result) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

#[cfg(windows)]
pub fn identity(file: &File) -> io::Result<(u64, u64)> {
    let meta = info(file)?;
    Ok((
        meta.dwVolumeSerialNumber.into(),
        (u64::from(meta.nFileIndexHigh) << 32) | u64::from(meta.nFileIndexLow),
    ))
}

/// Resolve the opened object, never a second lookup of an untrusted input name.
pub fn verified_input_path(file: &File) -> io::Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != rustix::process::geteuid().as_raw()
            || meta.mode() & 0o022 != 0
        {
            return Err(denied());
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::ffi::OsStringExt;
            Ok(std::ffi::OsString::from_vec(rustix::fs::getpath(file)?.into_bytes()).into())
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::fd::AsRawFd;
            std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
        if info(file)?.nNumberOfLinks != 1 {
            return Err(denied());
        }
        let mut buf = vec![0; 32768];
        // SAFETY: The handle stays live and the length is in writable UTF-16 units.
        let n = unsafe {
            GetFinalPathNameByHandleW(file.as_raw_handle(), buf.as_mut_ptr(), buf.len() as u32, 0)
        } as usize;
        if n == 0 || n >= buf.len() {
            return Err(denied());
        }
        let path = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]));
        if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::VerbatimDisk(_)))
        {
            return Err(denied());
        }
        Ok(path)
    }
}

#[cfg(unix)]
pub fn create_private_at(dir: &File, name: &str) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    if Path::new(name).file_name() != Some(name.as_ref()) {
        return Err(denied());
    }
    Ok(openat(
        dir,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?
    .into())
}

#[cfg(unix)]
pub fn publish_at(stage: &File, root: &File, name: &str) -> io::Result<()> {
    use rustix::fs::{AtFlags, linkat};
    if Path::new(name).file_name() != Some(name.as_ref()) {
        return Err(denied());
    }
    Ok(linkat(stage, name, root, name, AtFlags::empty())?)
}
