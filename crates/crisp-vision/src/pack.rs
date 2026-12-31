//! Private staging shared by offline helpers. Never execute the source path.
#![cfg_attr(not(windows), forbid(unsafe_code))]

#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) mod windows;

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

pub(crate) struct StagedHelper {
    _temp: tempfile::TempDir,
    path: PathBuf,
}

impl StagedHelper {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn binary(&self) -> PathBuf {
        self.path.join(if cfg!(windows) {
            "helper.exe"
        } else {
            "helper"
        })
    }

    pub fn create_file(&self, path: &Path) -> io::Result<File> {
        let mut options = File::options();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let file = options.open(path)?;
        #[cfg(unix)]
        {
            let meta = file.metadata()?;
            if meta.mode() & 0o777 != 0o600
                || meta.nlink() != 1
                || meta.uid() != rustix::process::geteuid().as_raw()
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        Ok(file)
    }

    pub fn new(prefix: &str, source: File, expected: Option<blake3::Hash>) -> io::Result<Self> {
        #[cfg(unix)]
        if source.metadata()?.mode() & 0o111 == 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Self::stage(prefix, source, expected)
    }

    // HTTP and offline caches may not preserve Unix mode bits. Only the
    // release artifact bound to the executable's own pin may bypass this check.
    pub fn release(source: File, pin: blake3::Hash) -> io::Result<Self> {
        Self::stage("crisp-models-", source, Some(pin))
    }

    fn stage(prefix: &str, mut source: File, expected: Option<blake3::Hash>) -> io::Result<Self> {
        let mut builder = tempfile::Builder::new();
        builder.prefix(prefix).rand_bytes(24);
        #[cfg(unix)]
        {
            builder.permissions(std::fs::Permissions::from_mode(0o700));
        }
        let temp = builder.tempdir()?;
        let path = std::path::absolute(temp.path())?;
        #[cfg(unix)]
        {
            let dir = std::fs::symlink_metadata(&path)?;
            if !dir.is_dir()
                || dir.mode() & 0o777 != 0o700
                || dir.uid() != rustix::process::geteuid().as_raw()
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        #[cfg(windows)]
        let path = windows::private_directory(&path)?;
        let staged = Self { _temp: temp, path };
        let mut copy = staged.create_file(&staged.binary())?;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = [0; 32 * 1024];
        loop {
            let n = source.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
            copy.write_all(&buffer[..n])?;
        }
        if expected.is_some_and(|hash| hash != hasher.finalize()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pack binary checksum mismatch",
            ));
        }
        #[cfg(unix)]
        {
            copy.set_permissions(std::fs::Permissions::from_mode(0o500))?;
            let meta = copy.metadata()?;
            if meta.mode() & 0o777 != 0o500
                || meta.nlink() != 1
                || meta.uid() != rustix::process::geteuid().as_raw()
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        // Close the writer before exec. TempDir also removes partial copies.
        drop(copy);
        Ok(staged)
    }
}
