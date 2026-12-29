//! Clipboard (not primary selection) over ext-data-control-v1 or
//! wlr-data-control-unstable-v1. Both have the same v1 clipboard wire ABI.
//! A single thread owns the connection and services source requests even
//! during a round trip or a read of our own offer.
#![forbid(unsafe_code)]

use crate::{
    Bytes, ClipboardBackend, ClipboardSnapshot, NativeRepresentation, Platform,
    linux_transfer::{Incoming, LIMIT, validate},
    privacy::{KDE_APP_HINT, KDE_HINT},
    wayland_wire::{Event, Message, Wire},
};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    fs::{self, FileType, OFlags},
    io::Errno,
};
use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::{fd::OwnedFd, unix::net::UnixStream},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_OUTGOING: usize = 8;
const INVALID: io::ErrorKind = io::ErrorKind::InvalidData;
const UNSUPPORTED: io::ErrorKind = io::ErrorKind::Unsupported;
const EXT: &str = "ext_data_control_manager_v1";
const WLR: &str = "zwlr_data_control_manager_v1";
const TEXT: &str = "text/plain;charset=utf-8";
const MIME: [&str; 10] = [
    TEXT,
    "text/plain",
    "UTF8_STRING",
    "text/html",
    "text/rtf",
    "image/png",
    "image/bmp", // Screenshot::project supplies both Linux image formats.
    "text/uri-list",
    KDE_HINT,
    KDE_APP_HINT,
];

const DISPLAY: u32 = 1;
const REGISTRY: u32 = 2;
// ID 3 is the registry sync callback. Client IDs must be allocated densely.
const SEAT: u32 = 4;
const MANAGER: u32 = 5;
const DEVICE: u32 = 6;
const SERVER_ID: u32 = 0xff00_0000;

#[derive(Default)]
struct Globals {
    seat: Option<u32>,
    ext: Option<u32>,
    wlr: Option<u32>,
    bound: bool,
}

impl Globals {
    fn advertise(&mut self, name: u32, interface: &str, version: u32) {
        if self.bound || version == 0 {
            return;
        }
        let slot = match interface {
            "wl_seat" => &mut self.seat,
            EXT => &mut self.ext,
            WLR => &mut self.wlr,
            _ => return,
        };
        slot.get_or_insert(name);
    }

    fn remove(&mut self, name: u32) -> io::Result<()> {
        if self.bound && (self.seat == Some(name) || self.ext.or(self.wlr) == Some(name)) {
            return Err(UNSUPPORTED.into());
        }
        for slot in [&mut self.seat, &mut self.ext, &mut self.wlr] {
            if *slot == Some(name) {
                *slot = None;
            }
        }
        Ok(())
    }

    fn bind(&mut self, wire: &mut Wire) -> io::Result<()> {
        let seat = self.seat.ok_or(UNSUPPORTED)?;
        let (manager, interface) = match self.ext {
            Some(name) => (name, EXT),
            None => (self.wlr.ok_or(UNSUPPORTED)?, WLR),
        };
        for (global, name, id) in [(seat, "wl_seat", SEAT), (manager, interface, MANAGER)] {
            wire.queue(
                Message::new(REGISTRY, 0)
                    .uint(global)
                    .string(name)
                    .uint(1)
                    .uint(id),
            )?;
        }
        self.bound = true;
        wire.queue(Message::new(MANAGER, 1).uint(DEVICE).uint(SEAT))
    }
}

#[derive(Clone)]
struct Offer {
    id: u32,
    formats: Vec<&'static str>,
}

// A destroyed object can still have events in flight. Never reuse its ID
// before wl_display.delete_id, even if a round trip has completed.
enum Object {
    Reserved,
    Free,
    Callback,
    Retired,
    Source(ClipboardSnapshot),
    RetiredSource,
}

struct Outgoing {
    fd: OwnedFd,
    data: Bytes,
    offset: usize,
    expires: Instant,
}

impl Outgoing {
    fn start(fd: OwnedFd, data: &Bytes, active: &mut Vec<Self>) -> io::Result<()> {
        let retained: usize = active.iter().map(|t| t.data.len()).sum();
        if data.is_empty() || active.len() >= MAX_OUTGOING || data.len() > LIMIT - retained {
            return Ok(());
        }
        // Only stream endpoints have predictable non-blocking write semantics.
        if !matches!(
            FileType::from_raw_mode(fs::fstat(&fd)?.st_mode),
            FileType::Fifo | FileType::Socket
        ) {
            return Err(INVALID.into());
        }
        fs::fcntl_setfl(&fd, fs::fcntl_getfl(&fd)? | OFlags::NONBLOCK)?;
        active.push(Self {
            fd,
            data: data.clone(),
            offset: 0,
            expires: Instant::now() + TIMEOUT,
        });
        Ok(())
    }

    fn advance(&mut self) -> bool {
        // Rust's Unix runtime ignores SIGPIPE. An EPIPE (or any permanent
        // error) drops just this pipe, without changing process signal policy.
        let end = (self.offset + 65536).min(self.data.len());
        match rustix::io::write(&self.fd, &self.data[self.offset..end]) {
            Ok(0) => false,
            Ok(n) => {
                self.offset += n;
                self.offset < self.data.len()
            }
            Err(Errno::AGAIN | Errno::INTR) => true,
            Err(_) => false,
        }
    }
}

fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    #[cfg(target_os = "linux")]
    let (read, write) = {
        use rustix::pipe::{PipeFlags, pipe_with};
        pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK)?
    };
    #[cfg(not(target_os = "linux"))]
    let (read, write) = {
        let (read, write) = rustix::pipe::pipe()?;
        for fd in [&read, &write] {
            rustix::io::fcntl_setfd(fd, rustix::io::FdFlags::CLOEXEC)?;
        }
        fs::fcntl_setfl(&read, OFlags::NONBLOCK)?;
        (read, write)
    };
    // Only our read end should be non-blocking. A provider doing a normal
    // write_all must not see EAGAIN and silently truncate a large image.
    fs::fcntl_setfl(&write, OFlags::empty())?;
    Ok((read, write))
}

struct Display {
    wire: Wire,
    globals: Globals,
    objects: Vec<Object>,
    pending: Option<Offer>,
    selection: Option<Offer>,
    sequence: Arc<AtomicU64>,
    selections: u64,
    outgoing: Vec<Outgoing>,
}

impl Display {
    fn open(socket: UnixStream, sequence: Arc<AtomicU64>) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        let mut display = Self {
            wire: Wire::new(socket),
            globals: Globals::default(),
            objects: vec![Object::Reserved, Object::Reserved, Object::Reserved],
            pending: None,
            selection: None,
            sequence,
            selections: 0,
            outgoing: Vec::new(),
        };
        let deadline = Instant::now() + TIMEOUT;
        display
            .wire
            .queue(Message::new(DISPLAY, 1).uint(REGISTRY))?;
        display.roundtrip(deadline)?;
        display.globals.bind(&mut display.wire)?;
        display
            .objects
            .resize_with(DEVICE as usize + 1, || Object::Reserved);
        display.roundtrip(deadline)?;
        Ok(display)
    }

    fn allocate(&mut self, object: Object) -> io::Result<u32> {
        if let Some(i) = self.objects.iter().position(|o| matches!(o, Object::Free)) {
            self.objects[i] = object;
            return Ok(i as u32);
        }
        if self.objects.len() >= 1024 {
            return Err(INVALID.into());
        }
        self.objects.push(object);
        Ok(self.objects.len() as u32 - 1)
    }

    fn count(&self) -> u64 {
        self.sequence.load(Ordering::Acquire)
    }

    fn event(&mut self, mut ev: Event) -> io::Result<()> {
        let id = ev.object;
        match (id, ev.opcode) {
            (DISPLAY, 0) => {
                let _object = ev.uint()?;
                let _code = ev.uint()?;
                let _message = ev.string()?;
                return Err(INVALID.into());
            }
            (DISPLAY, 1) => {
                let slot = self.objects.get_mut(ev.uint()? as usize).ok_or(INVALID)?;
                if !matches!(slot, Object::Retired | Object::RetiredSource) {
                    return Err(INVALID.into());
                }
                *slot = Object::Free;
            }
            (REGISTRY, 0) => {
                let name = ev.uint()?;
                let interface = ev.string()?.to_owned();
                self.globals.advertise(name, &interface, ev.uint()?);
            }
            (REGISTRY, 1) => self.globals.remove(ev.uint()?)?,
            (SEAT, 0) => {
                ev.uint()?;
            } // capabilities
            (SEAT, 1) => {
                ev.string()?;
            } // name (since v2)
            (DEVICE, 0) => {
                let id = ev.uint()?;
                if id < SERVER_ID
                    || self.pending.is_some()
                    || self.selection.as_ref().is_some_and(|s| s.id == id)
                {
                    return Err(INVALID.into());
                }
                self.pending = Some(Offer {
                    id,
                    formats: Vec::new(),
                });
            }
            (DEVICE, op @ (1 | 3)) => {
                let id = ev.uint()?;
                let offer = self.pending.take();
                if offer.as_ref().map_or(0, |o| o.id) != id {
                    return Err(INVALID.into());
                }
                // We do not monitor primary selection. Release its offer now.
                let discard = if op == 3 {
                    offer
                } else {
                    self.selections += 1;
                    self.sequence.fetch_add(1, Ordering::Release);
                    std::mem::replace(&mut self.selection, offer)
                };
                if let Some(old) = discard {
                    self.wire.queue(Message::new(old.id, 1))?;
                }
            }
            (DEVICE, 2) => return Err(UNSUPPORTED.into()),
            (SERVER_ID.., 0) => {
                let offer = self
                    .pending
                    .as_mut()
                    .filter(|o| o.id == id)
                    .ok_or(INVALID)?;
                let name = ev.string()?;
                if let Some(&mime) = MIME.iter().find(|&&m| m == name)
                    && !offer.formats.contains(&mime)
                {
                    offer.formats.push(mime);
                }
            }
            _ => {
                let slot = self.objects.get_mut(id as usize).ok_or(INVALID)?;
                match (slot, ev.opcode) {
                    (obj @ Object::Callback, 0) => {
                        ev.uint()?; // wl_callback.done
                        *obj = Object::Retired;
                    }
                    (obj @ (Object::Source(_) | Object::RetiredSource), 0) => {
                        let fd = self.wire.fd()?;
                        let mime = ev.string()?;
                        if let Object::Source(snapshot) = obj
                            && let Some(rep) = snapshot.native.iter().find(|r| r.format == mime)
                        {
                            // The requestor may have already closed the pipe.
                            let _ = Outgoing::start(fd, &rep.bytes, &mut self.outgoing);
                        }
                    }
                    (obj @ (Object::Source(_) | Object::RetiredSource), 1) => {
                        if matches!(obj, Object::Source(_)) {
                            self.wire.queue(Message::new(id, 1))?;
                        }
                        *obj = Object::RetiredSource;
                        self.sequence.fetch_add(1, Ordering::Release);
                    }
                    _ => return Err(INVALID.into()),
                }
            }
        }
        ev.finish()
    }

    /// Bound a turn to one recvmsg and one chunk per writable pipe. A wake
    /// can preempt a blocked read so a new copy never waits for its provider.
    fn pump(
        &mut self,
        wake: Option<&UnixStream>,
        input: Option<&OwnedFd>,
        deadline: Option<Instant>,
    ) -> io::Result<bool> {
        let now = Instant::now();
        self.outgoing.retain(|t| t.expires > now);
        if deadline.is_some_and(|end| end <= now) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let timeout: Option<Timespec> = self
            .outgoing
            .iter()
            .map(|t| t.expires)
            .chain(deadline)
            .min()
            .map(|end| (end - now).try_into())
            .transpose()
            .map_err(io::Error::other)?;
        let mut flags = PollFlags::IN;
        if self.wire.flush()? {
            flags |= PollFlags::OUT;
        }
        let mut fds = Vec::with_capacity(3 + self.outgoing.len());
        fds.push(PollFd::new(&self.wire.socket, flags));
        if let Some(fd) = wake {
            fds.push(PollFd::new(fd, PollFlags::IN));
        }
        if let Some(fd) = input {
            fds.push(PollFd::new(fd, PollFlags::IN));
        }
        let first = fds.len();
        fds.extend(
            self.outgoing
                .iter()
                .map(|t| PollFd::new(&t.fd, PollFlags::OUT)),
        );
        match poll(&mut fds, timeout.as_ref()) {
            Err(Errno::INTR) => return Ok(false),
            result => result?,
        };
        let socket_ready = fds[0]
            .revents()
            .intersects(PollFlags::IN | PollFlags::ERR | PollFlags::HUP);
        let woken = wake.is_some() && !fds[1].revents().is_empty();
        let mut ready = [false; MAX_OUTGOING];
        for (slot, fd) in ready.iter_mut().zip(&fds[first..]) {
            *slot = !fd.revents().is_empty();
        }
        drop(fds);
        for i in (0..self.outgoing.len()).rev() {
            let t = &mut self.outgoing[i];
            if t.expires <= Instant::now() || (ready[i] && !t.advance()) {
                self.outgoing.swap_remove(i);
            }
        }
        if socket_ready {
            match self.wire.receive() {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) => {}
                result => result?,
            }
            while let Some(event) = self.wire.next(|id, op| {
                op == 0
                    && matches!(
                        self.objects.get(id as usize),
                        Some(Object::Source(_) | Object::RetiredSource)
                    )
            })? {
                self.event(event)?;
            }
        }
        Ok(woken)
    }

    fn roundtrip(&mut self, deadline: Instant) -> io::Result<()> {
        let id = self.allocate(Object::Callback)?;
        self.wire.queue(Message::new(DISPLAY, 0).uint(id))?;
        while matches!(self.objects[id as usize], Object::Callback) {
            self.pump(None, None, Some(deadline))?;
        }
        Ok(())
    }

    fn read(&mut self, wake: &UnixStream, deadline: Instant) -> io::Result<ClipboardSnapshot> {
        let mut snapshot = ClipboardSnapshot::default();
        let before = self.count();
        let mut remaining = LIMIT;
        if let Some(offer) = self.selection.clone() {
            for mime in offer.formats {
                let (reader, writer) = pipe()?;
                let mut incoming = Incoming::new(0, remaining)?;
                self.wire
                    .queue(Message::new(offer.id, 0).string(mime).fd(writer))?;
                let mut chunk = [0; 65536];
                loop {
                    if self.pump(Some(wake), Some(&reader), Some(deadline))?
                        || self.count() != before
                    {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    match rustix::io::read(&reader, &mut chunk[..]) {
                        Ok(0) => break,
                        Ok(n) => incoming
                            .append(&chunk[..n])
                            .map_err(|_| io::ErrorKind::FileTooLarge)?,
                        Err(Errno::AGAIN | Errno::INTR) => continue,
                        Err(e) => return Err(e.into()),
                    }
                }
                let bytes = incoming.finish()?;
                remaining -= bytes.len();
                snapshot
                    .native
                    .push(NativeRepresentation::new(Platform::Wayland, 0, mime, bytes));
            }
        }
        // Order selection notifications against EOF, which was delivered
        // over another descriptor and can race the display socket.
        self.roundtrip(deadline)?;
        if before != self.count() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(snapshot)
    }

    fn claim(
        &mut self,
        snapshot: ClipboardSnapshot,
        expected: Option<u64>,
        deadline: Instant,
    ) -> io::Result<Option<u64>> {
        // There is no server-side compare-and-swap request. Fence queued
        // changes before the last check, then require exactly one selection
        // and a still-live source through the acknowledgement barrier.
        if let Some(expected) = expected {
            if self.count() != expected {
                return Ok(None);
            }
            self.roundtrip(deadline)?;
            if self.count() != expected {
                return Ok(None);
            }
        }
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let before = self.selections;
        let old = self
            .objects
            .iter()
            .position(|obj| matches!(obj, Object::Source(_)));
        let source = if snapshot.native.is_empty() {
            0
        } else {
            let id = self.allocate(Object::Source(snapshot))?;
            self.wire.queue(Message::new(MANAGER, 0).uint(id))?;
            if let Object::Source(data) = &self.objects[id as usize] {
                for rep in &data.native {
                    self.wire.queue(Message::new(id, 0).string(&rep.format))?;
                }
            }
            id
        };
        self.wire.queue(Message::new(DEVICE, 0).uint(source))?;
        self.roundtrip(deadline)?;
        if let Some(i) = old
            && matches!(self.objects[i], Object::Source(_))
        {
            self.wire.queue(Message::new(i as u32, 1))?;
            self.objects[i] = Object::RetiredSource;
        }
        let live = match (&self.selection, &self.objects[source as usize]) {
            (None, _) => source == 0,
            (Some(offer), Object::Source(data)) => data
                .native
                .iter()
                .all(|rep| offer.formats.contains(&rep.format.as_str())),
            _ => false,
        };
        Ok((live && self.selections == before + 1).then(|| self.count()))
    }

    fn run(mut self, mut wake: UnixStream, commands: mpsc::Receiver<Command>) -> io::Result<()> {
        loop {
            if !self.pump(Some(&wake), None, None)? {
                continue;
            }
            wake.read_exact(&mut [0])?;
            let Ok(command) = commands.try_recv() else {
                return Ok(());
            };
            match command {
                Command::Read(deadline, reply) => {
                    let result = self.read(&wake, deadline);
                    // Provider failures are local to one read. A protocol
                    // error or a finished device invalidates the connection.
                    let fatal = result.as_ref().is_err_and(|e| {
                        !matches!(
                            e.kind(),
                            io::ErrorKind::TimedOut
                                | io::ErrorKind::Interrupted
                                | io::ErrorKind::FileTooLarge
                        )
                    });
                    let _ = reply.send(result);
                    if fatal {
                        return Ok(());
                    }
                }
                Command::Write(deadline, data, expected, reply) => {
                    let result = self.claim(data, expected, deadline);
                    let failed = result.is_err();
                    let _ = reply.send(result);
                    if failed {
                        // A failed acknowledgement leaves ownership indeterminate.
                        return Ok(());
                    }
                }
            }
        }
    }
}

type Reply<T> = mpsc::Sender<io::Result<T>>;
enum Command {
    Read(Instant, Reply<ClipboardSnapshot>),
    Write(Instant, ClipboardSnapshot, Option<u64>, Reply<Option<u64>>),
}

struct Session {
    sequence: Arc<AtomicU64>,
    wake: UnixStream,
    commands: mpsc::SyncSender<Command>,
    worker: Option<thread::JoinHandle<io::Result<()>>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.wake.shutdown(Shutdown::Both);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Clones observe one seat, one generation counter and one source owner.
#[derive(Clone)]
pub struct WaylandClipboard(Arc<Session>);

impl WaylandClipboard {
    #[cfg(target_os = "linux")]
    pub fn new() -> io::Result<Self> {
        use rustix::net::{self, AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
        use std::{env, path::PathBuf};
        let mut path = PathBuf::from(
            env::var_os("WAYLAND_DISPLAY")
                .filter(|s| !s.is_empty())
                .ok_or(UNSUPPORTED)?,
        );
        if !path.is_absolute() {
            let runtime = PathBuf::from(env::var_os("XDG_RUNTIME_DIR").ok_or(UNSUPPORTED)?);
            if !runtime.is_absolute() {
                return Err(UNSUPPORTED.into());
            }
            path = runtime.join(path);
        }
        let socket = net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            None,
        )?;
        net::connect(&socket, &SocketAddrUnix::new(&path)?).map_err(|_| UNSUPPORTED)?;
        Self::from_stream(socket.into())
    }

    fn from_stream(socket: UnixStream) -> io::Result<Self> {
        let sequence = Arc::new(AtomicU64::new(0));
        let display = Display::open(socket, sequence.clone())?;
        let (wake, signal) = UnixStream::pair()?;
        let (commands, input) = mpsc::sync_channel(8);
        let worker = thread::Builder::new()
            .name("clipboard-wayland".into())
            .spawn(move || display.run(signal, input))?;
        Ok(Self(Arc::new(Session {
            sequence,
            wake,
            commands,
            worker: Some(worker),
        })))
    }

    fn request<T>(&self, make: impl FnOnce(Instant, Reply<T>) -> Command) -> io::Result<T> {
        let (reply, rx) = mpsc::channel();
        let deadline = Instant::now() + TIMEOUT;
        self.0
            .commands
            .try_send(make(deadline, reply))
            .map_err(|e| match e {
                mpsc::TrySendError::Full(_) => io::ErrorKind::WouldBlock,
                mpsc::TrySendError::Disconnected(_) => io::ErrorKind::BrokenPipe,
            })?;
        (&self.0.wake).write_all(&[1])?;
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|e| match e {
                mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
                mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
            })?
    }
}

impl ClipboardBackend for WaylandClipboard {
    fn platform(&self) -> Platform {
        Platform::Wayland
    }

    fn change_count(&self) -> io::Result<u64> {
        if self
            .0
            .worker
            .as_ref()
            .is_none_or(thread::JoinHandle::is_finished)
        {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(self.0.sequence.load(Ordering::Acquire))
    }

    fn read(&self) -> io::Result<ClipboardSnapshot> {
        self.request(Command::Read)
    }

    fn write(
        &mut self,
        snapshot: &ClipboardSnapshot,
        expected: Option<u64>,
    ) -> io::Result<Option<u64>> {
        validate(snapshot, Platform::Wayland, &MIME)?;
        let mut staged = snapshot.clone();
        if let Some(text) = snapshot.native.iter().find(|r| r.format == TEXT) {
            for alias in ["text/plain", "UTF8_STRING"] {
                if !snapshot.native.iter().any(|r| r.format == alias) {
                    staged.native.push(NativeRepresentation::new(
                        Platform::Wayland,
                        0,
                        alias,
                        text.bytes.clone(),
                    ));
                }
            }
        }
        self.request(|deadline, reply| Command::Write(deadline, staged, expected, reply))
    }
}

#[cfg(test)]
#[path = "wayland_tests.rs"]
mod tests;
