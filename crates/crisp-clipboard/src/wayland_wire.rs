//! Native-endian Wayland framing. FDs have their own FIFO: rights on one
//! recvmsg can belong to a later frame, even across a partial header.
#![forbid(unsafe_code)]

use bytes::{Buf, Bytes, BytesMut};
use rustix::net::{
    self, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};
use std::{
    collections::VecDeque,
    io::{self, IoSlice, IoSliceMut},
    mem::MaybeUninit,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
};

const INVALID: io::ErrorKind = io::ErrorKind::InvalidData;
const MAX_FDS: usize = 64;

/// Request arguments are known protocol names and local numeric IDs.
pub struct Message {
    data: BytesMut,
    fd: Option<OwnedFd>,
}

impl Message {
    pub fn new(object: u32, opcode: u16) -> Self {
        let mut data = BytesMut::with_capacity(64);
        data.extend_from_slice(&object.to_ne_bytes());
        data.extend_from_slice(&u32::from(opcode).to_ne_bytes());
        Self { data, fd: None }
    }

    pub fn uint(mut self, value: u32) -> Self {
        self.data.extend_from_slice(&value.to_ne_bytes());
        self
    }

    pub fn string(mut self, value: &str) -> Self {
        self = self.uint((value.len() + 1) as u32);
        self.data.extend_from_slice(value.as_bytes());
        self.data
            .resize((self.data.len() + 1).next_multiple_of(4), 0);
        self
    }

    pub fn fd(mut self, fd: OwnedFd) -> Self {
        self.fd = Some(fd);
        self
    }

    fn frame(&mut self) -> io::Result<()> {
        let size = u16::try_from(self.data.len()).map_err(|_| INVALID)?;
        let word = (&self.data[4..]).get_u32_ne() | (u32::from(size) << 16);
        self.data[4..8].copy_from_slice(&word.to_ne_bytes());
        Ok(())
    }

    fn send(&mut self, socket: &UnixStream) -> io::Result<()> {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let fds;
        let mut control = SendAncillaryBuffer::new(&mut space);
        if let Some(fd) = &self.fd {
            fds = [fd.as_fd()];
            if !control.push(SendAncillaryMessage::ScmRights(&fds)) {
                return Err(INVALID.into());
            }
        }
        #[cfg(target_os = "linux")]
        let flags = SendFlags::NOSIGNAL;
        #[cfg(not(target_os = "linux"))]
        let flags = SendFlags::empty();
        let sent = net::sendmsg(socket, &[IoSlice::new(&self.data)], &mut control, flags)?;
        if sent == 0 {
            return Err(io::ErrorKind::WriteZero.into());
        }
        // Even a partial send transfers the descriptor exactly once.
        self.fd = None;
        self.data.advance(sent);
        Ok(())
    }
}

pub struct Event {
    pub object: u32,
    pub opcode: u16,
    body: Bytes,
    pos: usize,
}

impl Event {
    pub fn uint(&mut self) -> io::Result<u32> {
        let word = (&self.body[self.pos..])
            .try_get_u32_ne()
            .map_err(|_| INVALID)?;
        self.pos += 4;
        Ok(word)
    }

    pub fn string(&mut self) -> io::Result<&str> {
        let len = self.uint()? as usize;
        let bytes = &self.body[self.pos..];
        if len == 0 || len > bytes.len() {
            return Err(INVALID.into());
        }
        self.pos += len.next_multiple_of(4);
        let raw = std::ffi::CStr::from_bytes_with_nul(&bytes[..len]).map_err(|_| INVALID)?;
        raw.to_str().map_err(|_| INVALID.into())
    }

    pub fn finish(self) -> io::Result<()> {
        if self.pos == self.body.len() {
            Ok(())
        } else {
            Err(INVALID.into())
        }
    }
}

pub struct Wire {
    pub socket: UnixStream,
    bytes: BytesMut,
    fds: VecDeque<OwnedFd>,
    pending: VecDeque<Message>,
}

impl Wire {
    pub fn new(socket: UnixStream) -> Self {
        Self {
            socket,
            bytes: BytesMut::new(),
            fds: VecDeque::new(),
            pending: VecDeque::new(),
        }
    }

    pub fn queue(&mut self, mut message: Message) -> io::Result<()> {
        if self.pending.len() >= 256 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        message.frame()?;
        self.pending.push_back(message);
        Ok(())
    }

    /// Return whether a partial write needs POLLOUT.
    pub fn flush(&mut self) -> io::Result<bool> {
        while let Some(message) = self.pending.front_mut() {
            match message.send(&self.socket) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(true),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            }
            if message.data.is_empty() {
                self.pending.pop_front();
            }
        }
        Ok(false)
    }

    pub fn receive(&mut self) -> io::Result<()> {
        let mut data = [0; 4096];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        #[cfg(target_os = "linux")]
        let flags = RecvFlags::CMSG_CLOEXEC;
        #[cfg(not(target_os = "linux"))]
        let flags = RecvFlags::empty();
        let result = net::recvmsg(
            &self.socket,
            &mut [IoSliceMut::new(&mut data)],
            &mut control,
            flags,
        )?;
        if result.bytes == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if result.flags.contains(net::ReturnFlags::CTRUNC)
            || self.bytes.len() + result.bytes > 128 << 10
        {
            return Err(INVALID.into());
        }
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                for fd in fds {
                    if self.fds.len() >= MAX_FDS {
                        return Err(INVALID.into());
                    }
                    #[cfg(not(target_os = "linux"))]
                    rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
                    self.fds.push_back(fd);
                }
            }
        }
        self.bytes.extend_from_slice(&data[..result.bytes]);
        Ok(())
    }

    pub fn next(&mut self, needs_fd: impl FnOnce(u32, u16) -> bool) -> io::Result<Option<Event>> {
        let mut header = &self.bytes[..];
        if header.len() < 8 {
            return Ok(None);
        }
        let object = header.get_u32_ne();
        let word = header.get_u32_ne();
        let len = (word >> 16) as usize;
        let opcode = word as u16;
        if object == 0 || len < 8 || len % 4 != 0 {
            return Err(INVALID.into());
        }
        if self.bytes.len() < len || (needs_fd(object, opcode) && self.fds.is_empty()) {
            return Ok(None);
        }
        self.bytes.advance(8);
        let body = self.bytes.split_to(len - 8).freeze();
        Ok(Some(Event {
            object,
            opcode,
            body,
            pos: 0,
        }))
    }

    pub fn fd(&mut self) -> io::Result<OwnedFd> {
        self.fds.pop_front().ok_or_else(|| INVALID.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn framing_is_native_endian_and_accepts_fragmentation_and_nonzero_padding() {
        let mut message = Message::new(9, 2).string("abcde").uint(77);
        message.frame().unwrap();
        let mut expected: Vec<u8> = [9, (24u32 << 16) | 2, 6]
            .into_iter()
            .flat_map(u32::to_ne_bytes)
            .collect();
        expected.extend_from_slice(b"abcde\0\0\0");
        expected.extend_from_slice(&77u32.to_ne_bytes());
        assert_eq!(message.data, expected);
        expected[18] = 0xa5;
        let (mut server, client) = UnixStream::pair().unwrap();
        let mut wire = Wire::new(client);
        for part in [&expected[..3], &expected[3..14]] {
            server.write_all(part).unwrap();
            wire.receive().unwrap();
            assert!(wire.next(|_, _| false).unwrap().is_none());
        }
        server.write_all(&expected[14..]).unwrap();
        wire.receive().unwrap();
        let mut event = wire.next(|_, _| false).unwrap().unwrap();
        assert_eq!((event.object, event.opcode), (9, 2));
        assert_eq!(event.string().unwrap(), "abcde");
        assert_eq!(event.uint().unwrap(), 77);
        event.finish().unwrap();
    }

    #[test]
    fn rights_follow_message_order_even_when_sent_with_another_frame() {
        let (server, client) = UnixStream::pair().unwrap();
        let mut peer = Wire::new(server);
        let mut wire = Wire::new(client);
        let (a, b) = UnixStream::pair().unwrap();
        // The first FD arrives before the frame needing it. The second one
        // arrives after the complete frame, on an unrelated message.
        peer.queue(Message::new(1, 1).uint(3).fd(a.into())).unwrap();
        peer.queue(Message::new(7, 0).string("one")).unwrap();
        peer.queue(Message::new(7, 0).string("two")).unwrap();
        peer.flush().unwrap();
        let next = |wire: &mut Wire| loop {
            if let Some(e) = wire.next(|id, _| id == 7).unwrap() {
                return e;
            }
            wire.receive().unwrap();
        };
        assert_eq!(next(&mut wire).object, 1);
        assert_eq!(next(&mut wire).string().unwrap(), "one");
        let first = wire.fd().unwrap();
        assert!(wire.next(|id, _| id == 7).unwrap().is_none());
        peer.queue(Message::new(1, 1).uint(4).fd(b.into())).unwrap();
        peer.flush().unwrap();
        assert_eq!(next(&mut wire).string().unwrap(), "two");
        let second = wire.fd().unwrap();
        assert!(
            rustix::io::fcntl_getfd(&second)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );
        rustix::io::write(&first, b"x").unwrap();
        let mut byte = [0];
        rustix::io::read(&second, &mut byte[..]).unwrap();
        assert_eq!(byte, [b'x']);
    }

    #[test]
    fn malformed_headers_lengths_and_strings_are_rejected() {
        let (_, client) = UnixStream::pair().unwrap();
        let mut wire = Wire::new(client);
        for (id, len) in [(0u32, 8u32), (1, 4), (2, 11)] {
            wire.bytes.clear();
            wire.bytes.extend_from_slice(&id.to_ne_bytes());
            wire.bytes.extend_from_slice(&(len << 16).to_ne_bytes());
            assert!(wire.next(|_, _| false).is_err());
        }
        for (len, raw) in [
            (0u32, *b"abcd"),
            (u32::MAX, *b"abc\0"),
            (4, *b"abcd"),
            (4, *b"a\0b\0"),
            (2, *b"\xff\0\0\0"),
        ] {
            let mut body = len.to_ne_bytes().to_vec();
            body.extend_from_slice(&raw);
            let mut e = Event {
                object: 1,
                opcode: 0,
                body: body.into(),
                pos: 0,
            };
            assert!(e.string().is_err());
        }
    }
}
