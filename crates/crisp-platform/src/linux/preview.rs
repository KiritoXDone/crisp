//! Reverse direction of the private capture channel. The normal Snapshot
//! sender requires a Child, which a media worker never owns.
use rustix::{
    fs::{self, MemfdFlags, Mode, OFlags, SealFlags},
    net::{self, SendAncillaryBuffer, SendAncillaryMessage, SendFlags},
};
use std::{
    io::{self, IoSlice, Write},
    mem::MaybeUninit,
    os::fd::{AsFd, AsRawFd, OwnedFd},
};

pub struct PreviewSnapshot(OwnedFd);

impl PreviewSnapshot {
    pub fn new(pixels: &[u8]) -> io::Result<Self> {
        let fd = fs::memfd_create(
            c"crisp-preview",
            MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
        )?;
        let mut file = std::fs::File::from(fd);
        file.write_all(pixels)?;
        fs::fcntl_add_seals(
            &file,
            SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
        )?;
        Ok(Self(fs::open(
            format!("/proc/self/fd/{}", file.as_raw_fd()),
            OFlags::RDONLY | OFlags::CLOEXEC,
            Mode::empty(),
        )?))
    }

    pub fn send(&self, channel: &crisp_ipc::Channel) -> io::Result<()> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        let fds = [self.0.as_fd()];
        if !control.push(SendAncillaryMessage::ScmRights(&fds))
            || net::sendmsg(
                channel,
                &[IoSlice::new(&[1])],
                &mut control,
                SendFlags::NOSIGNAL,
            )? != 1
        {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }
}
