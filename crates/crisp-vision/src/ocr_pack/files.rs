//! Walk pack-relative paths one component at a time. Never canonicalize a
//! manifest-controlled link or reopen a checked executable by name.
use super::invalid;
use std::{
    fs::File,
    io,
    path::{Component, Path, PathBuf},
};

pub(super) struct PackFiles {
    pub root: PathBuf,
    _directory: File,
    // Deny rename/delete and reparse changes on Windows while using child paths.
    #[cfg(windows)]
    parents: Vec<File>,
}

impl PackFiles {
    pub fn new(root: &Path) -> io::Result<Self> {
        if root.as_os_str().is_empty() {
            return Err(invalid());
        }
        // A trailing slash can bypass O_NOFOLLOW on the last component.
        let root: PathBuf = std::path::absolute(root)?.components().collect();
        #[cfg(unix)]
        let directory = open(rustix::fs::CWD, &root, true)?;
        #[cfg(windows)]
        let directory = open(&root, true)?;
        Ok(Self {
            root,
            _directory: directory,
            #[cfg(windows)]
            parents: Vec::new(),
        })
    }

    pub fn open(&mut self, path: &Path, directory: bool) -> io::Result<File> {
        let mut parts = path.components().peekable();
        #[cfg(unix)]
        let mut parent = None;
        #[cfg(windows)]
        let mut current = self.root.clone();
        while let Some(part) = parts.next() {
            let Component::Normal(name) = part else {
                return Err(invalid());
            };
            let text = name.to_str().ok_or_else(invalid)?;
            if text.contains([':', '\0'])
                || text.ends_with(['.', ' '])
                || cfg!(unix) && text.contains('\\')
            {
                return Err(invalid());
            }
            let last = parts.peek().is_none();
            #[cfg(unix)]
            let file = open(
                parent.as_ref().unwrap_or(&self._directory),
                Path::new(name),
                !last || directory,
            )?;
            #[cfg(windows)]
            let file = {
                current.push(name);
                open(&current, !last || directory)?
            };
            if last {
                #[cfg(windows)]
                if directory {
                    self.parents.push(file.try_clone()?);
                }
                return Ok(file);
            }
            #[cfg(unix)]
            {
                parent = Some(file);
            }
            #[cfg(windows)]
            self.parents.push(file);
        }
        Err(invalid())
    }
}

#[cfg(unix)]
fn open(parent: impl std::os::fd::AsFd, path: &Path, directory: bool) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    let mut flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    if directory {
        flags |= OFlags::DIRECTORY;
    }
    let file = File::from(openat(parent, path, flags, Mode::empty())?);
    if !directory && !file.metadata()?.is_file() {
        return Err(invalid());
    }
    Ok(file)
}

#[cfg(windows)]
fn open(path: &Path, directory: bool) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ,
    };
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (if directory {
            !meta.is_dir()
        } else {
            !meta.is_file()
        })
    {
        return Err(invalid());
    }
    Ok(file)
}
