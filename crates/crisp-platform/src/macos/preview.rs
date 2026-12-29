//! Private reverse transfer for a child that cannot use Snapshot::send(&Child).
use std::{
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
};

unsafe extern "C" {
    fn crisp_preview_create(pixels: *const u8, len: usize) -> i32;
    fn crisp_preview_send(socket: i32, reader: i32) -> i32;
}

pub struct PreviewSnapshot(OwnedFd);
impl PreviewSnapshot {
    pub fn new(pixels: &[u8]) -> io::Result<Self> {
        // SAFETY: The creator copies the borrowed slice synchronously and
        // returns a fresh read-only descriptor after closing the writer.
        let fd = unsafe { crisp_preview_create(pixels.as_ptr(), pixels.len()) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The successful call transfers ownership of this descriptor.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    pub fn send(&self, channel: &crisp_ipc::Channel) -> io::Result<()> {
        // SAFETY: Both descriptors stay live throughout the synchronous sendmsg.
        if unsafe { crisp_preview_send(channel.as_raw_fd(), self.0.as_raw_fd()) } != 1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
