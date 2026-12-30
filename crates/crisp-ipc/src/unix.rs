//! The control socket and the inherited UI socket are distinct trust boundaries.
use crate::{SnapshotDesc, invalid};
use memmap2::{Mmap, MmapOptions};
use rustix::{
    fs::{self, OFlags},
    net::{
        self, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
        SendAncillaryMessage, SendFlags,
    },
    process::geteuid,
};
use std::{
    fs::{DirBuilder, File},
    io::{self, IoSlice, IoSliceMut},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::{
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::Duration,
};

pub type Channel = UnixStream;

fn endpoint_dir() -> io::Result<PathBuf> {
    let uid = geteuid().as_raw();
    let dir = std::env::var_os("CRISP_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/crisp-{uid}")));
    match DirBuilder::new().mode(0o700).create(&dir) {
        Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err),
        _ => {}
    }
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe runtime directory",
        ));
    }
    Ok(dir)
}

fn check_peer(stream: &UnixStream) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let uid = {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: The connected socket and both output addresses live for this call.
        if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } != 0 {
            return Err(io::Error::last_os_error());
        }
        uid
    };
    #[cfg(target_os = "linux")]
    let uid = net::sockopt::socket_peercred(stream)?.uid.as_raw();
    if uid != geteuid().as_raw() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unexpected peer uid",
        ));
    }
    Ok(())
}

pub struct ControlListener {
    listener: UnixListener,
    path: PathBuf,
    _lock: File,
}

impl ControlListener {
    pub fn bind() -> io::Result<Self> {
        let dir = endpoint_dir()?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(dir.join("agent.lock"))?;
        lock.try_lock().map_err(|err| match err {
            std::fs::TryLockError::WouldBlock => io::ErrorKind::AddrInUse.into(),
            std::fs::TryLockError::Error(e) => e,
        })?;
        let path = dir.join("agent.sock");
        if let Ok(meta) = path.symlink_metadata() {
            if !meta.file_type().is_socket() {
                return Err(invalid("control path is not a socket"));
            }
            std::fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        Ok(Self {
            listener,
            path,
            _lock: lock,
        })
    }

    pub fn accept(&self) -> io::Result<Channel> {
        let (stream, _) = self.listener.accept()?;
        check_peer(&stream)?;
        Ok(stream)
    }
}

impl Drop for ControlListener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

pub fn connect() -> io::Result<Channel> {
    let stream = UnixStream::connect(endpoint_dir()?.join("agent.sock"))?;
    check_peer(&stream)?;
    Ok(stream)
}

pub fn spawn_ui(command: &mut Command) -> io::Result<(Child, Channel)> {
    let (parent, child) = UnixStream::pair()?;
    // Command duplicates only the child endpoint onto stdin, preserving CLOEXEC
    // on the parent and all unrelated descriptors. No post-fork Rust callbacks.
    check_peer(&parent)?;
    let process = command.stdin(Stdio::from(OwnedFd::from(child))).spawn();
    // Command retains its Stdio for reuse. Keeping that copy open would hide
    // EOF if the caller kept the builder alive longer than the UI.
    command.stdin(Stdio::null());
    Ok((process?, parent))
}

pub fn inherited() -> io::Result<Channel> {
    let stream = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    check_peer(&stream)?;
    Ok(stream)
}

/// A reply reader may wait through the entire warm period. The coordinator
/// must still be able to abandon a stalled write and evict the child.
pub fn reply_reader(channel: &Channel) -> io::Result<Channel> {
    channel.set_read_timeout(None)?;
    channel.set_write_timeout(Some(Duration::from_millis(250)))?;
    channel.try_clone()
}

// On Darwin setsockopt may fail once a one-shot writer has closed,
// even with the complete response still buffered. Poll before each recv.
pub(super) fn read_ready(
    channel: &Channel,
    buf: &mut [u8],
    remaining: Duration,
) -> io::Result<usize> {
    let mut fd = libc::pollfd {
        fd: channel.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let millis = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
    // SAFETY: fd is a single initialized pollfd. The borrowed socket and
    // writable result remain valid for the duration of poll.
    match unsafe { libc::poll(&mut fd, 1, millis) } {
        -1 => Err(io::Error::last_os_error()),
        0 => Err(io::ErrorKind::TimedOut.into()),
        _ => Ok(net::recv(channel, buf, RecvFlags::DONTWAIT)?.0),
    }
}

pub fn set_timeout(channel: &Channel, timeout: Option<Duration>) -> io::Result<()> {
    let result = channel
        .set_read_timeout(timeout)
        .and_then(|_| channel.set_write_timeout(timeout));
    // Darwin can reject setsockopt with EINVAL when the agent has already
    // closed its end. Translate only a confirmed EOF, not an invalid timeout.
    #[cfg(target_os = "macos")]
    if result.is_err()
        && matches!(
            net::recv(
                channel,
                &mut [0u8; 1],
                RecvFlags::PEEK | RecvFlags::DONTWAIT
            ),
            Ok((0, _))
        )
    {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    result
}

#[cfg(target_os = "macos")]
fn allocate(len: usize) -> io::Result<(OwnedFd, OwnedFd)> {
    use rustix::{fs::Mode, shm};
    let name = format!("/crisp-{:016x}", crate::nonce()?);
    let writer = shm::open(
        &name,
        shm::OFlags::CREATE | shm::OFlags::EXCL | shm::OFlags::RDWR,
        Mode::RUSR | Mode::WUSR,
    )?;
    let reader = shm::open(&name, shm::OFlags::RDONLY, Mode::empty());
    shm::unlink(&name)?;
    let reader = reader?;
    fs::ftruncate(&writer, len as u64)?;
    Ok((writer, reader))
}

#[cfg(target_os = "linux")]
fn allocate(len: usize) -> io::Result<(OwnedFd, OwnedFd)> {
    let writer = fs::memfd_create(
        c"crisp",
        fs::MemfdFlags::CLOEXEC | fs::MemfdFlags::ALLOW_SEALING,
    )?;
    fs::ftruncate(&writer, len as u64)?;
    let reader = fs::open(
        format!("/proc/self/fd/{}", writer.as_raw_fd()),
        OFlags::RDONLY | OFlags::CLOEXEC,
        fs::Mode::empty(),
    )?;
    Ok((writer, reader))
}

#[cfg(target_os = "linux")]
const SEALS: fs::SealFlags = fs::SealFlags::WRITE
    .union(fs::SealFlags::GROW)
    .union(fs::SealFlags::SHRINK)
    .union(fs::SealFlags::SEAL);

pub struct Snapshot {
    desc: SnapshotDesc,
    reader: OwnedFd,
}

impl Snapshot {
    /// Publish only after the writer has returned and relinquished its mutable view.
    pub fn create(desc: SnapshotDesc, write: impl FnOnce(&mut [u8])) -> io::Result<Self> {
        let len = desc.validate()?;
        let (writer, reader) = allocate(len)?;
        {
            // SAFETY: Fresh private object of exactly len bytes. No aliases or
            // exported handles until this exclusive mapping is dropped.
            let mut view = unsafe { MmapOptions::new().len(len).map_mut(&writer)? };
            write(&mut view);
        }
        #[cfg(target_os = "linux")]
        fs::fcntl_add_seals(&writer, SEALS)?;
        Ok(Self { desc, reader })
    }

    pub(crate) fn duplicate(&self, generation: crisp_core::Generation) -> io::Result<Self> {
        Ok(Self {
            desc: SnapshotDesc {
                generation,
                ..self.desc
            },
            reader: self.reader.try_clone()?,
        })
    }

    pub(crate) fn read_only(&self) -> io::Result<ReadOnlySnapshot> {
        ReadOnlySnapshot::map(&self.reader, self.desc.validate()?)
    }

    pub fn desc(&self) -> SnapshotDesc {
        self.desc
    }

    pub fn send(&self, channel: &Channel, _child: &Child) -> io::Result<()> {
        send_fd(channel, &self.reader)
    }
}

// Attach rights to one dedicated marker byte after the frame. read_exact on
// the header and payload must never consume the marker (and drop its rights).
fn send_fd(channel: &Channel, reader: &OwnedFd) -> io::Result<()> {
    let fds = [reader.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !control.push(SendAncillaryMessage::ScmRights(&fds)) {
        return Err(invalid("ancillary buffer too small"));
    }
    let sent = net::sendmsg(
        channel,
        &[IoSlice::new(&[1])],
        &mut control,
        SendFlags::empty(),
    )?;
    if sent != 1 {
        return Err(invalid("missing fd marker"));
    }
    Ok(())
}

fn recv_fd(channel: &Channel) -> io::Result<OwnedFd> {
    let mut marker = [0];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    #[cfg(target_os = "linux")]
    let flags = RecvFlags::CMSG_CLOEXEC;
    #[cfg(target_os = "macos")]
    let flags = RecvFlags::empty();
    let result = net::recvmsg(
        channel,
        &mut [IoSliceMut::new(&mut marker)],
        &mut control,
        flags,
    )?;
    if result.bytes == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if result.bytes != 1 || marker != [1] || result.flags.contains(net::ReturnFlags::CTRUNC) {
        return Err(invalid("truncated handle transfer"));
    }
    let mut received = None;
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(fds) = message {
            for fd in fds {
                if received.replace(fd).is_some() {
                    return Err(invalid("multiple handles for one snapshot"));
                }
            }
        }
    }
    let fd = received.ok_or_else(|| invalid("missing handle"))?;
    #[cfg(target_os = "macos")]
    rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
    Ok(fd)
}

// Darwin has no memfd seals. Only the private socketpair created by our
// own parent executable can rely on Snapshot::create's writer-drop contract.
// A public caller can supply any UnixStream, including a same-uid socket.
#[cfg(target_os = "macos")]
fn trusted_parent(channel: &Channel) -> bool {
    let mut pid: libc::pid_t = 0;
    let mut len = size_of_val(&pid) as libc::socklen_t;
    let mut path = [0u8; 4096];
    // SAFETY: Both kernel queries use live, correctly sized output buffers.
    let n = unsafe {
        if libc::getsockopt(
            channel.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &mut len,
        ) != 0
            || pid <= 1
            || pid != libc::getppid()
        {
            return false;
        }
        libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32)
    };
    n > 0
        && std::env::current_exe()
            .is_ok_and(|exe| exe.as_os_str().as_encoded_bytes() == &path[..n as usize])
}

#[cfg(target_os = "macos")]
fn private_copy(reader: &OwnedFd, len: usize) -> io::Result<Mmap> {
    // MAP_PRIVATE is unsupported for Darwin POSIX shm. Never borrow bytes
    // from an untrusted producer, even when its descriptor is read-only.
    let source = MmapOptions::new().len(len).map_raw_read_only(reader)?;
    let mut dest = memmap2::MmapMut::map_anon(len)?;
    unsafe extern "C" {
        static mach_task_self_: libc::mach_port_t;
        fn mach_vm_read_overwrite(
            task: libc::mach_port_t,
            address: u64,
            size: u64,
            data: u64,
            out_size: *mut u64,
        ) -> libc::c_int;
    }
    let mut copied = 0;
    // SAFETY: Both mappings remain live for len bytes. The kernel copies
    // from the raw view into exclusive anonymous storage owned by dest.
    let result = unsafe {
        mach_vm_read_overwrite(
            mach_task_self_,
            source.as_ptr() as u64,
            len as u64,
            dest.as_mut_ptr() as u64,
            &mut copied,
        )
    };
    if result != 0 || copied != len as u64 {
        return Err(invalid("snapshot copy failed"));
    }
    dest.make_read_only()
}

pub struct ReadOnlySnapshot(Mmap);

impl ReadOnlySnapshot {
    pub fn receive(channel: &Channel, desc: &SnapshotDesc) -> io::Result<Self> {
        let len = desc.validate()?;
        let reader = recv_fd(channel)?;
        if fs::fcntl_getfl(&reader)?.intersection(OFlags::ACCMODE) != OFlags::RDONLY {
            return Err(invalid("snapshot descriptor is writable"));
        }
        #[cfg(target_os = "linux")]
        if !fs::fcntl_get_seals(&reader)?.contains(SEALS) {
            return Err(invalid("unsealed snapshot"));
        }
        let stat = fs::fstat(&reader)?;
        // Darwin pshm_stat reports permission bits only, zero links, no
        // device/inode. In particular S_IFREG must never enter mmap here.
        #[cfg(target_os = "macos")]
        if stat.st_mode & (libc::S_IFMT | 0o077) != 0
            || stat.st_nlink != 0
            || stat.st_uid != geteuid().as_raw()
            || stat.st_dev != 0
            || stat.st_ino != 0
        {
            return Err(invalid("expected private POSIX shared memory"));
        }
        let size = stat.st_size;
        // Darwin reports the page-rounded object size even for a short final row.
        #[cfg(target_os = "macos")]
        let backing = len
            .checked_next_multiple_of(rustix::param::page_size())
            .ok_or_else(|| invalid("page rounding overflow"))?;
        #[cfg(target_os = "linux")]
        let backing = len;
        if size != backing as i64 {
            return Err(invalid("backing size mismatch"));
        }
        #[cfg(target_os = "macos")]
        if !trusted_parent(channel) {
            return private_copy(&reader, len).map(Self);
        }
        Self::map(&reader, len)
    }

    fn map(reader: &OwnedFd, len: usize) -> io::Result<Self> {
        // SAFETY: This is an immutable publication by the private agent. Linux
        // seals prevent mutation/truncation; Darwin shm is sized once and the
        // only writable descriptor has already been closed. Mmap owns munmap.
        Ok(Self(unsafe { MmapOptions::new().len(len).map(reader)? }))
    }

    pub fn pixels(&self) -> &[u8] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe;
    use crisp_core::Generation;

    #[cfg(target_os = "macos")]
    #[test]
    fn reject_regular_file_and_isolate_untrusted_shm() -> io::Result<()> {
        let (a, b) = Channel::pair()?;
        let mut desc = probe::descriptor(Generation(1));
        desc.height = 1;
        desc.byte_len = desc.stride.into();
        let len = desc.byte_len as usize;
        let path = std::env::temp_dir().join(format!("crisp-{:016x}", crate::nonce()?));
        let file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let read = File::open(&path)?;
        std::fs::remove_file(path)?;
        file.set_len(len.next_multiple_of(rustix::param::page_size()) as u64)?;
        send_fd(&a, &read.into())?;
        assert!(ReadOnlySnapshot::receive(&b, &desc).is_err());

        let (writer, reader) = allocate(len)?;
        // SAFETY: Fresh object of len bytes and a single mutable view.
        let mut external = unsafe { MmapOptions::new().len(len).map_mut(&writer)? };
        external.fill(17);
        send_fd(&a, &reader)?;
        let mapped = ReadOnlySnapshot::receive(&b, &desc)?;
        external.fill(90);
        assert!(mapped.pixels().iter().all(|&v| v == 17));
        Ok(())
    }

    #[test]
    fn rights_are_read_only_and_backing_is_checked() -> io::Result<()> {
        let (a, b) = Channel::pair()?;
        check_peer(&a)?;
        let mut desc = probe::descriptor(Generation(1));
        desc.height = 1;
        desc.byte_len = desc.stride.into();
        let snapshot = Snapshot::create(desc, |pixels| pixels.fill(42))?;
        send_fd(&a, &snapshot.reader)?;
        let mapped = ReadOnlySnapshot::receive(&b, &desc)?;
        assert!(mapped.pixels().iter().all(|v| *v == 42));
        send_fd(&a, &snapshot.reader)?;
        desc.height = 4;
        desc.byte_len *= 4;
        assert!(ReadOnlySnapshot::receive(&b, &desc).is_err());
        let (writer, _) = allocate(desc.byte_len as usize)?;
        send_fd(&a, &writer)?;
        assert!(ReadOnlySnapshot::receive(&b, &desc).is_err());
        Ok(())
    }
}

#[test]
fn frame_deadline_survives_partial_reads() -> io::Result<()> {
    use std::{io::Write, thread, time::Instant};
    let (mut tx, rx) = Channel::pair()?;
    let writer = thread::spawn(move || {
        for _ in 0..20 {
            if tx.write_all(&[1]).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    });
    let start = Instant::now();
    let result = crate::read_until(&rx, start + Duration::from_millis(80));
    assert!(result.is_err());
    assert!(start.elapsed() < Duration::from_millis(350));
    drop(rx);
    writer.join().unwrap();
    Ok(())
}
