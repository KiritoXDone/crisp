use super::{INVALID, Socket};
use rustix::{
    event::PollFlags,
    net::{self, SendAncillaryBuffer, SendAncillaryMessage, SendFlags},
};
use std::{
    ffi::CStr,
    fs::File,
    io::{self, BufReader, IoSlice, Read, Write},
    mem::MaybeUninit,
    os::fd::AsFd,
};

pub(super) struct Wire {
    pub input: BufReader<Socket>,
    // IDs are allocated densely and only recycled on wl_display.delete_id.
    next: u32,
    free: Vec<u32>,
}

impl Wire {
    pub fn new(socket: Socket) -> Self {
        Self {
            input: BufReader::new(socket),
            next: 3,
            free: Vec::new(),
        }
    }

    pub fn id(&mut self) -> io::Result<u32> {
        if let Some(id) = self.free.pop() {
            return Ok(id);
        }
        if self.next >= 1024 {
            return Err(INVALID.into());
        }
        self.next += 1;
        Ok(self.next - 1)
    }

    pub fn request(&mut self, object: u32, op: u16, args: &[u32]) -> io::Result<()> {
        self.send(object, op, args, None)
    }

    pub fn send(
        &mut self,
        object: u32,
        op: u16,
        args: &[u32],
        fd: Option<&File>,
    ) -> io::Result<()> {
        let len = 8 + args.len() * 4;
        let mut data = Vec::with_capacity(len);
        for n in [object, (len as u32) << 16 | u32::from(op)]
            .iter()
            .chain(args)
        {
            data.extend_from_slice(&n.to_ne_bytes());
        }
        let socket = self.input.get_mut();
        let mut bytes = &data[..];
        if let Some(file) = fd {
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
            let rights = [file.as_fd()];
            let mut control = SendAncillaryBuffer::new(&mut space);
            if !control.push(SendAncillaryMessage::ScmRights(&rights)) {
                return Err(INVALID.into());
            }
            #[cfg(target_os = "linux")]
            let flags = SendFlags::NOSIGNAL;
            #[cfg(not(target_os = "linux"))]
            let flags = SendFlags::empty();
            let sent = socket.transfer(PollFlags::OUT, |s| {
                Ok(net::sendmsg(
                    s,
                    &[IoSlice::new(bytes)],
                    &mut control,
                    flags,
                )?)
            })?;
            if sent == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            // A short write already transferred the descriptor.
            bytes = &bytes[sent..];
        }
        socket.write_all(bytes)
    }

    pub fn bind(&mut self, name: u32, interface: &str, version: u32) -> io::Result<u32> {
        let id = self.id()?;
        let mut args = vec![name, interface.len() as u32 + 1];
        let mut s = interface.as_bytes().to_vec();
        s.resize((s.len() + 1).next_multiple_of(4), 0);
        args.extend(s.as_chunks::<4>().0.iter().copied().map(u32::from_ne_bytes));
        args.extend([version, id]);
        self.request(2, 0, &args)?;
        Ok(id)
    }

    pub fn event(&mut self) -> io::Result<Event> {
        loop {
            self.input.get_ref().check()?;
            let mut word = [0; 4];
            self.input.read_exact(&mut word)?;
            let id = u32::from_ne_bytes(word);
            self.input.read_exact(&mut word)?;
            let tag = u32::from_ne_bytes(word);
            let len = (tag >> 16) as usize;
            if id == 0 || !(8..=16384).contains(&len) || len % 4 != 0 {
                return Err(INVALID.into());
            }
            let mut body = vec![0; len - 8];
            self.input.read_exact(&mut body)?;
            let ev = Event {
                id,
                op: tag as u16,
                body,
            };
            if id != 1 {
                return Ok(ev);
            }
            if ev.op != 1 {
                // wl_display.error
                return Err(io::Error::other("Wayland protocol error"));
            }
            let retired = ev.word(0)?;
            if !(3..self.next).contains(&retired) || self.free.contains(&retired) {
                return Err(INVALID.into());
            }
            self.free.push(retired);
        }
    }
}

pub(super) struct Event {
    pub id: u32,
    pub op: u16,
    pub body: Vec<u8>,
}

impl Event {
    pub fn word(&self, index: usize) -> io::Result<u32> {
        Ok(u32::from_ne_bytes(
            *self.body.as_chunks::<4>().0.get(index).ok_or(INVALID)?,
        ))
    }

    pub fn string(&self, index: usize) -> io::Result<&str> {
        let len = self.word(index)? as usize;
        let raw = self.body[(index + 1) * 4..].get(..len).ok_or(INVALID)?;
        CStr::from_bytes_with_nul(raw)
            .map_err(|_| INVALID)?
            .to_str()
            .map_err(|_| INVALID.into())
    }
}
