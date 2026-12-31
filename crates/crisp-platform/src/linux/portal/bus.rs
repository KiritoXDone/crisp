//! Private desktop portal connections. Each call and its signals share one bus socket.
use super::{INVALID, Socket};
use std::io::{self, Read, Write};

const BUS: &str = "org.freedesktop.DBus";
const DESKTOP: &str = "org.freedesktop.portal.Desktop";
const SCREENSHOT: &str = "org.freedesktop.portal.Screenshot";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const PREFERENCES: &str = "org.gnome.desktop.wm.preferences";
const BUTTON_LAYOUT: &str = "button-layout";
const REQUEST: &str = "org.freedesktop.portal.Request";
const ROOT: &str = "/org/freedesktop/portal/desktop";

fn align(buf: &mut Vec<u8>, n: usize) {
    buf.resize(buf.len().next_multiple_of(n), 0);
}

fn string(buf: &mut Vec<u8>, s: &str) {
    align(buf, 4);
    buf.extend((s.len() as u32).to_le_bytes());
    buf.extend(s.as_bytes());
    buf.push(0);
}

fn signature(buf: &mut Vec<u8>, s: &str) {
    buf.push(s.len() as u8);
    buf.extend(s.as_bytes());
    buf.push(0);
}

fn field(buf: &mut Vec<u8>, code: u8, value: &str) {
    align(buf, 8);
    buf.push(code);
    if code == 8 {
        signature(buf, "g");
        signature(buf, value);
    } else {
        signature(buf, if code == 1 { "o" } else { "s" });
        string(buf, value);
    }
}

pub(in crate::linux) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(in crate::linux) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    #[cfg(target_os = "linux")]
    pub(in crate::linux) fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or(INVALID)?;
        let data = self.data.get(self.pos..end).ok_or(INVALID)?;
        self.pos = end;
        Ok(data)
    }
    pub(in crate::linux) fn u32(&mut self) -> io::Result<u32> {
        self.pos = self.pos.next_multiple_of(4);
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| INVALID)?,
        ))
    }
    pub(in crate::linux) fn string(&mut self, sig: bool) -> io::Result<&'a str> {
        let len = if sig {
            self.take(1)?[0].into()
        } else {
            self.u32()? as usize
        };
        let s = self.take(len)?;
        if self.take(1)? != [0] || s.contains(&0) {
            return Err(INVALID.into());
        }
        std::str::from_utf8(s).map_err(|_| INVALID.into())
    }
}

#[derive(Default)]
struct Message {
    kind: u8,
    reply: u32,
    path: String,
    interface: String,
    member: String,
    sender: String,
    signature: String,
    body: Vec<u8>,
}

impl Message {
    fn read(socket: &mut impl Read) -> io::Result<Self> {
        let mut fixed = [0; 16];
        socket.read_exact(&mut fixed)?;
        if fixed[0] != b'l' || fixed[3] != 1 {
            return Err(INVALID.into());
        }
        let mut header = Reader::new(&fixed[4..]);
        let size = header.u32()? as usize;
        let serial = header.u32()?;
        let fields = header.u32()? as usize;
        if serial == 0 || fields > 8192 || size > 65536 {
            return Err(INVALID.into());
        }
        let mut bytes = vec![0; fields.next_multiple_of(8)];
        socket.read_exact(&mut bytes)?;
        let mut m = Self {
            kind: fixed[1],
            ..Default::default()
        };
        let mut r = Reader::new(&bytes[..fields]);
        while r.pos < fields {
            let code = r.take(1)?[0];
            let sig = r.string(true)?;
            match (code, sig) {
                (1, "o") => m.path = r.string(false)?.into(),
                (2, "s") => m.interface = r.string(false)?.into(),
                (3, "s") => m.member = r.string(false)?.into(),
                (5, "u") => m.reply = r.u32()?,
                (7, "s") => m.sender = r.string(false)?.into(),
                (8, "g") => m.signature = r.string(true)?.into(),
                (4 | 6, "s") => {
                    r.string(false)?;
                }
                (9, "u") if r.u32()? == 0 => (),
                _ => return Err(INVALID.into()),
            }
            r.pos = r.pos.next_multiple_of(8);
        }
        m.body.resize(size, 0);
        socket.read_exact(&mut m.body)?;
        Ok(m)
    }
}

fn call(
    socket: &mut Socket,
    serial: u32,
    interface: &str,
    member: &str,
    sig: &str,
    body: &[u8],
) -> io::Result<()> {
    let bus = interface == BUS;
    Method {
        destination: if bus { BUS } else { DESKTOP },
        path: if bus { "/org/freedesktop/DBus" } else { ROOT },
        interface,
        member,
    }
    .send(socket, serial, 0, sig, body)
}

pub(in crate::linux) struct Method<'a> {
    pub destination: &'a str,
    pub path: &'a str,
    pub interface: &'a str,
    pub member: &'a str,
}

impl Method<'_> {
    fn send(
        &self,
        socket: &mut Socket,
        serial: u32,
        flags: u8,
        sig: &str,
        body: &[u8],
    ) -> io::Result<()> {
        let mut data = vec![b'l', 1, flags, 1];
        data.extend((body.len() as u32).to_le_bytes());
        data.extend(serial.to_le_bytes());
        data.extend([0; 4]);
        field(&mut data, 1, self.path);
        field(&mut data, 2, self.interface);
        field(&mut data, 3, self.member);
        field(&mut data, 6, self.destination);
        if !sig.is_empty() {
            field(&mut data, 8, sig);
        }
        let n = (data.len() - 16) as u32;
        data[12..16].copy_from_slice(&n.to_le_bytes());
        align(&mut data, 8);
        data.extend(body);
        socket.write_all(&data)
    }
}

#[cfg(target_os = "linux")]
pub(in crate::linux) struct PassiveBus {
    socket: Socket,
    serial: u32,
}

#[cfg(target_os = "linux")]
impl PassiveBus {
    pub fn open(mut socket: Socket, deadline: std::time::Instant) -> io::Result<Self> {
        socket.deadline = deadline;
        Portal::hello(&mut socket)?;
        Ok(Self { socket, serial: 1 })
    }

    pub fn query(
        &mut self,
        method: Method<'_>,
        sig: &str,
        body: &[u8],
        expected: &str,
    ) -> io::Result<Vec<u8>> {
        if self.serial >= 128 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.serial += 1;
        // NO_AUTO_START: a passive hover must never launch a desktop service.
        method.send(&mut self.socket, self.serial, 2, sig, body)?;
        let message = reply(&mut self.socket, self.serial, expected)?;
        if method.destination.starts_with(':') && message.sender != method.destination {
            return Err(INVALID.into());
        }
        Ok(message.body)
    }
}

fn reply(socket: &mut Socket, serial: u32, sig: &str) -> io::Result<Message> {
    loop {
        let m = Message::read(socket)?;
        if m.reply == serial {
            if m.kind == 3 {
                return Err(io::ErrorKind::Unsupported.into());
            }
            if m.kind != 2 || m.signature != sig {
                return Err(INVALID.into());
            }
            return Ok(m);
        }
    }
}

pub(super) struct Portal {
    socket: Socket,
    unique: String,
    owner: String,
}

impl Portal {
    fn hello(socket: &mut Socket) -> io::Result<String> {
        let uid = rustix::process::geteuid().as_raw().to_string();
        let mut auth = b"\0AUTH EXTERNAL ".to_vec();
        for b in uid.bytes() {
            write!(auth, "{b:02x}")?;
        }
        auth.extend(b"\r\n");
        socket.write_all(&auth)?;
        let mut line = [0; 37]; // OK <32 hex digits> CRLF
        socket.read_exact(&mut line)?;
        if !line.starts_with(b"OK ")
            || !line.ends_with(b"\r\n")
            || !line[3..35].iter().all(u8::is_ascii_hexdigit)
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        socket.write_all(b"BEGIN\r\n")?;
        call(socket, 1, BUS, "Hello", "", &[])?;
        let hello = reply(socket, 1, "s")?;
        let unique = Reader::new(&hello.body)
            .string(false)?
            .strip_prefix(':')
            .ok_or(INVALID)?
            .replace('.', "_");
        if unique.is_empty()
            || unique.len() > 255
            || !unique
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(INVALID.into());
        }
        Ok(unique)
    }

    pub fn probe(mut socket: Socket) -> io::Result<Self> {
        let unique = Self::hello(&mut socket)?;
        // This checks the actual portal interface without requesting a screenshot.
        let mut args = vec![];
        string(&mut args, SCREENSHOT);
        string(&mut args, "version");
        call(
            &mut socket,
            2,
            "org.freedesktop.DBus.Properties",
            "Get",
            "ss",
            &args,
        )?;
        let m = reply(&mut socket, 2, "v")?;
        let mut v = Reader::new(&m.body);
        if !m.sender.starts_with(':') || v.string(true)? != "u" || v.u32()? == 0 {
            return Err(INVALID.into());
        }
        Ok(Self {
            socket,
            unique,
            owner: m.sender,
        })
    }

    pub fn screenshot_uri(mut self) -> io::Result<String> {
        let token = format!("crisp_{}", crisp_ipc::new_session()?.0);
        let path = format!("{ROOT}/request/{}/{token}", self.unique);
        let mut args = vec![];
        string(
            &mut args,
            &format!(
                "type='signal',sender='{DESKTOP}',interface='{REQUEST}',member='Response',path='{path}'"
            ),
        );
        call(&mut self.socket, 3, BUS, "AddMatch", "s", &args)?;
        reply(&mut self.socket, 3, "")?;
        // Empty parent_window followed by the options a{sv}.
        let mut args = vec![];
        string(&mut args, "");
        align(&mut args, 4);
        args.extend([0; 4]);
        align(&mut args, 8);
        string(&mut args, "handle_token");
        signature(&mut args, "s");
        string(&mut args, &token);
        align(&mut args, 8);
        string(&mut args, "interactive");
        signature(&mut args, "b");
        align(&mut args, 4);
        args.extend(1u32.to_le_bytes());
        let n = (args.len() - 16) as u32;
        args[8..12].copy_from_slice(&n.to_le_bytes());
        call(
            &mut self.socket,
            4,
            SCREENSHOT,
            "Screenshot",
            "sa{sv}",
            &args,
        )?;
        // A fast portal can emit the signal before the method reply. Verify
        // both the unique bus owner and the per-request path before accepting.
        let mut confirmed = false;
        let mut signal = None;
        loop {
            let m = Message::read(&mut self.socket)?;
            if m.reply == 4 {
                if m.kind != 2
                    || m.sender != self.owner
                    || m.signature != "o"
                    || Reader::new(&m.body).string(false)? != path
                {
                    return Err(io::ErrorKind::PermissionDenied.into());
                }
                confirmed = true;
            } else if m.kind == 4
                && m.sender == self.owner
                && m.path == path
                && m.interface == REQUEST
                && m.member == "Response"
                && m.signature == "ua{sv}"
            {
                signal = Some(m.body);
            }
            if confirmed && let Some(body) = signal {
                return response(&body);
            }
        }
    }
}

fn layout_value(mut r: Reader<'_>) -> io::Result<&str> {
    // ReadOne and SettingChanged return v(s). Legacy Read wraps it in v(v(s)).
    let mut sig = r.string(true)?;
    if sig == "v" {
        sig = r.string(true)?;
    }
    if sig != "s" {
        return Err(INVALID.into());
    }
    let layout = r.string(false)?;
    if r.pos != r.data.len() {
        return Err(INVALID.into());
    }
    Ok(layout)
}

pub(super) fn watch_layout(mut socket: Socket, changed: &mut dyn FnMut(&str)) -> io::Result<()> {
    use rustix::event::{PollFd, PollFlags, poll};
    use std::time::{Duration, Instant};

    Portal::hello(&mut socket)?;
    // Subscribe before the snapshot so a change after the read cannot be lost.
    let mut args = vec![];
    string(
        &mut args,
        &format!(
            "type='signal',sender='{DESKTOP}',path='{ROOT}',interface='{SETTINGS}',member='SettingChanged',arg0='{PREFERENCES}',arg1='{BUTTON_LAYOUT}'"
        ),
    );
    call(&mut socket, 2, BUS, "AddMatch", "s", &args)?;
    let subscribed = match reply(&mut socket, 2, "") {
        Ok(_) => true,
        Err(e) if e.kind() == io::ErrorKind::Unsupported => false,
        Err(e) => return Err(e),
    };
    args.clear();
    string(&mut args, PREFERENCES);
    string(&mut args, BUTTON_LAYOUT);
    call(&mut socket, 3, SETTINGS, "ReadOne", "ss", &args)?;
    let initial = match reply(&mut socket, 3, "v") {
        Err(e) if e.kind() == io::ErrorKind::Unsupported => {
            call(&mut socket, 4, SETTINGS, "Read", "ss", &args)?;
            reply(&mut socket, 4, "v")?
        }
        other => other?,
    };
    if !initial.sender.starts_with(':') {
        return Err(INVALID.into());
    }
    changed(layout_value(Reader::new(&initial.body))?);
    if !subscribed {
        return Ok(());
    }
    let owner = initial.sender;
    loop {
        // Idle subscriptions sleep indefinitely. Once bytes arrive the complete
        // message must fit the same size and time bounds as a short portal call.
        match poll(&mut [PollFd::new(&socket.stream, PollFlags::IN)], None) {
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
            Ok(_) => (),
        }
        socket.deadline = Instant::now() + Duration::from_secs(1);
        let m = Message::read(&mut socket)?;
        if m.kind == 4
            && m.sender == owner
            && m.path == ROOT
            && m.interface == SETTINGS
            && m.member == "SettingChanged"
            && m.signature == "ssv"
        {
            let mut args = Reader::new(&m.body);
            if args.string(false)? == PREFERENCES && args.string(false)? == BUTTON_LAYOUT {
                changed(layout_value(args)?);
            }
        }
    }
}

fn response(bytes: &[u8]) -> io::Result<String> {
    let mut r = Reader::new(bytes);
    match r.u32()? {
        0 => (),
        1 => return Err(io::ErrorKind::Interrupted.into()),
        _ => return Err(io::ErrorKind::PermissionDenied.into()),
    }
    if r.u32()? as usize != bytes.len() - 8 || r.string(false)? != "uri" || r.string(true)? != "s" {
        return Err(INVALID.into());
    }
    let uri = r.string(false)?;
    if r.pos != bytes.len() || uri.len() > 12288 {
        return Err(INVALID.into());
    }
    Ok(uri.into())
}

#[cfg(test)]
mod tests;
