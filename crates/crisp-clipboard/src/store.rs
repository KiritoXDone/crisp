#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

pub const PNG_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// The parent must be a trusted absolute directory. On Windows use a private
/// per-user parent (e.g. LocalAppData) whose ACL is inherited by children.
pub struct TempPngStore {
    directory: PathBuf,
}

impl TempPngStore {
    /// Sweep leftovers from previous runs, but don't create anything for image-only copies.
    pub fn new(parent: impl AsRef<Path>) -> io::Result<Self> {
        let parent = parent.as_ref();
        if !parent.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "absolute temp parent required",
            ));
        }
        #[cfg(unix)]
        let name = format!("crisp-paste-{}", rustix::process::geteuid().as_raw());
        #[cfg(not(unix))]
        let name = "crisp-paste";
        let store = Self {
            directory: parent.join(name),
        };
        store.prune_expired(SystemTime::now())?;
        Ok(store)
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    fn check_directory(&self) -> io::Result<()> {
        let meta = fs::symlink_metadata(&self.directory)?;
        let mut private = meta.is_dir();
        #[cfg(unix)]
        {
            private &=
                meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o777 == 0o700;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            private &= meta.file_attributes() & 0x400 == 0; // FILE_ATTRIBUTE_REPARSE_POINT
        }
        if !private {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "insecure PNG directory",
            ));
        }
        Ok(())
    }

    /// Also callable from the resident agent's maintenance timer. Modification
    /// times carry the renewable lease across restarts.
    pub fn prune_expired(&self, now: SystemTime) -> io::Result<usize> {
        match self.check_directory() {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            result => result?,
        }
        let mut removed = 0;
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let id = name
                .to_str()
                .and_then(|s| s.strip_prefix("crisp-"))
                .and_then(|s| s.strip_suffix(".png"));
            if !id.is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())) {
                continue;
            }
            let meta = entry.metadata()?;
            if meta.is_file()
                && now
                    .duration_since(meta.modified()?)
                    .is_ok_and(|age| age >= PNG_TTL)
            {
                fs::remove_file(entry.path())?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    pub(crate) fn materialize(&self, png: &[u8], previous: Option<&Path>) -> io::Result<PathBuf> {
        #[cfg(unix)]
        let created = DirBuilder::new().mode(0o700).create(&self.directory);
        #[cfg(not(unix))]
        let created = DirBuilder::new().create(&self.directory);
        if let Err(e) = created
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        let now = SystemTime::now();
        self.check_directory()?;
        self.prune_expired(now)?;
        if let Some(path) = previous
            && let Some(file) = open_existing(path, png.len())?
        {
            file.set_modified(now)?;
            return Ok(path.to_owned());
        }

        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| io::Error::other("OS randomness unavailable"))?;
        let path = self
            .directory
            .join(format!("crisp-{:032x}.png", u128::from_le_bytes(random)));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&path)?;
        if let Err(e) = file.write_all(png).and_then(|_| file.flush()) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        Ok(path)
    }
}

fn open_existing(path: &Path, size: usize) -> io::Result<Option<File>> {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    options
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() != size as u64 {
        return Ok(None);
    }
    #[cfg(unix)]
    if meta.nlink() != 1
        || meta.mode() & 0o777 != 0o600
        || meta.uid() != rustix::process::geteuid().as_raw()
    {
        return Ok(None);
    }
    Ok(Some(file))
}
