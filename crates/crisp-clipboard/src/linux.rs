//! Prefer Wayland data control, falling back to X11/XWayland when unavailable.
//! On X11 the agent owns CLIPBOARD on one XFixes connection. A separate
//! requestor keeps stalled or late INCR replies out of the owner event loop.
#![forbid(unsafe_code)]

pub use crate::wayland::WaylandClipboard;
use crate::{
    Bytes, ClipboardBackend, ClipboardSnapshot, NativeRepresentation, Platform,
    linux_transfer::{Incoming, LIMIT, MIME, stage},
    x11_transfer::{CHUNK, Outgoing, TIMEOUT, compatible_type, converted_target, targets},
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    CURRENT_TIME, NONE,
    connection::Connection as _,
    errors::ReplyError,
    protocol::{
        Event,
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::*,
    },
    rust_connection::RustConnection,
    wrapper::{ConnectionExt as _, GrabServer},
};

/// Choose once, so clones always share the same clipboard and sequence domain.
#[derive(Clone)]
pub enum LinuxClipboard {
    Wayland(WaylandClipboard),
    X11(X11Clipboard),
}

impl LinuxClipboard {
    pub fn new() -> io::Result<Self> {
        if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty())
            && let Ok(board) = WaylandClipboard::new()
        {
            return Ok(Self::Wayland(board));
        }
        X11Clipboard::new().map(Self::X11)
    }

    fn backend(&self) -> &dyn ClipboardBackend {
        match self {
            Self::Wayland(board) => board,
            Self::X11(board) => board,
        }
    }
}

impl ClipboardBackend for LinuxClipboard {
    fn platform(&self) -> Platform {
        self.backend().platform()
    }

    fn change_count(&self) -> io::Result<u64> {
        self.backend().change_count()
    }

    fn read(&self) -> io::Result<ClipboardSnapshot> {
        self.backend().read()
    }

    fn write(
        &mut self,
        snapshot: &ClipboardSnapshot,
        expected: Option<u64>,
    ) -> io::Result<Option<u64>> {
        match self {
            Self::Wayland(board) => board.write(snapshot, expected),
            Self::X11(board) => board.write(snapshot, expected),
        }
    }
}

x11rb::atom_manager! {
    Atoms: Cookies { CLIPBOARD, TARGETS, TIMESTAMP, INCR, CRISP_SELECTION, }
}

struct Display {
    conn: RustConnection,
    window: Window,
    atoms: Atoms,
    mime: [Atom; MIME.len()],
}

impl Display {
    fn open() -> io::Result<Self> {
        if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let (conn, screen) =
            RustConnection::connect(None).map_err(|_| io::ErrorKind::Unsupported)?;
        let window = conn.generate_id().map_err(io::Error::other)?;
        Self::setup(conn, screen, window).map_err(|_| io::ErrorKind::Unsupported.into())
    }

    fn setup(conn: RustConnection, screen: usize, window: Window) -> Result<Self, ReplyError> {
        let root = conn.setup().roots[screen].root;
        conn.xfixes_query_version(2, 0)?.reply()?;
        conn.create_window(
            0,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            0,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let mut mime = [NONE; MIME.len()];
        for (slot, name) in mime.iter_mut().zip(MIME) {
            *slot = conn.intern_atom(false, name.as_bytes())?.reply()?.atom;
        }
        conn.xfixes_select_selection_input(
            window,
            atoms.CLIPBOARD,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )?
        .check()?;
        Ok(Self {
            conn,
            window,
            atoms,
            mime,
        })
    }

    fn read(&self) -> io::Result<ClipboardSnapshot> {
        let deadline = Instant::now() + TIMEOUT;
        let offered = self.convert(self.atoms.TARGETS, CHUNK, deadline)?;
        let mut snapshot = ClipboardSnapshot::default();
        let mut remaining = LIMIT;
        for (atom, name) in targets(&self.mime, &offered)? {
            let Some(bytes) = converted_target(name, self.convert(atom, remaining, deadline))?
            else {
                continue;
            };
            remaining -= bytes.len();
            snapshot
                .native
                .push(NativeRepresentation::new(Platform::X11, 0, name, bytes));
        }
        // A final round trip queues all owner changes through the last chunk.
        self.conn.sync().map_err(io::Error::other)?;
        while let Some(event) = self.conn.poll_for_event().map_err(io::Error::other)? {
            if matches!(event, Event::XfixesSelectionNotify(_)) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            check_deadline(deadline)?;
        }
        Ok(snapshot)
    }

    fn convert(&self, target: Atom, limit: usize, deadline: Instant) -> io::Result<Bytes> {
        let c = &self.conn;
        let a = &self.atoms;
        c.convert_selection(
            self.window,
            a.CLIPBOARD,
            target,
            a.CRISP_SELECTION,
            CURRENT_TIME,
        )
        .map_err(io::Error::other)?;
        c.flush().map_err(io::Error::other)?;
        let mut incoming: Option<Incoming> = None;
        loop {
            let timeout = check_deadline(deadline)?;
            match c.poll_for_event().map_err(io::Error::other)? {
                None => {
                    poll(
                        &mut [PollFd::new(c.stream(), PollFlags::IN)],
                        Some(&timeout),
                    )?;
                    continue;
                }
                Some(Event::XfixesSelectionNotify(_)) => {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Some(Event::SelectionNotify(e))
                    if incoming.is_none()
                        && e.requestor == self.window
                        && e.selection == a.CLIPBOARD
                        && e.target == target =>
                {
                    if e.property != a.CRISP_SELECTION {
                        return Err(io::ErrorKind::Unsupported.into());
                    }
                }
                Some(Event::PropertyNotify(e))
                    if incoming.is_some()
                        && e.window == self.window
                        && e.atom == a.CRISP_SELECTION
                        && e.state == Property::NEW_VALUE => {}
                _ => continue,
            }
            // Read a direct reply or one INCR chunk in bounded pages. Delete
            // only on the final page so the owner can then send the next one.
            let incremental = incoming.is_some();
            let mut offset = 0;
            loop {
                check_deadline(deadline)?;
                let reply = c
                    .get_property(
                        true,
                        self.window,
                        a.CRISP_SELECTION,
                        AtomEnum::ANY,
                        offset,
                        (CHUNK / 4) as u32,
                    )
                    .map_err(io::Error::other)?
                    .reply()
                    .map_err(io::Error::other)?;
                if reply.type_ == a.INCR && !incremental && offset == 0 {
                    let hint = match reply.value.as_slice() {
                        [] => 0, // Some owners cannot predict the total.
                        bytes if bytes.len() == 4 && reply.format == 32 => {
                            u32::from_ne_bytes(bytes.try_into().unwrap()) as usize
                        }
                        _ => return Err(io::ErrorKind::InvalidData.into()),
                    };
                    incoming = Some(Incoming::new(hint, limit)?);
                    break;
                }
                let valid = if target == a.TARGETS {
                    reply.format == 32 && reply.type_ == Atom::from(AtomEnum::ATOM)
                } else {
                    reply.format == 8 && compatible_type(&self.mime, target, reply.type_)
                };
                if !valid || reply.bytes_after as usize > limit {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if !incremental && offset == 0 {
                    if reply.bytes_after == 0 && reply.value.len() <= limit {
                        return Ok(reply.value.into());
                    }
                    incoming = Some(Incoming::new(
                        reply.value.len() + reply.bytes_after as usize,
                        limit,
                    )?);
                }
                let data = incoming.as_mut().ok_or(io::ErrorKind::InvalidData)?;
                data.append(&reply.value)?;
                if reply.bytes_after == 0 {
                    if !incremental || (offset == 0 && reply.value.is_empty()) {
                        return incoming.unwrap().finish();
                    }
                    break;
                }
                if reply.value.is_empty() || reply.value.len() % 4 != 0 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                offset += (reply.value.len() / 4) as u32;
            }
        }
    }
}

fn check_deadline(deadline: Instant) -> io::Result<Timespec> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or(io::ErrorKind::TimedOut)?
        .try_into()
        .map_err(io::Error::other)
}

struct Owner {
    display: Display,
    sequence: Arc<AtomicU64>,
    timestamp: Timestamp,
    snapshot: ClipboardSnapshot,
    outgoing: Vec<Outgoing>,
}

impl Owner {
    fn data(&self, target: Atom) -> Option<&Bytes> {
        let mime = &self.display.mime;
        let i = mime.iter().position(|&atom| atom == target)?;
        self.snapshot
            .native
            .iter()
            .find(|rep| rep.format == MIME[i])
            .map(|r| &r.bytes)
    }

    fn serve(&mut self, req: SelectionRequestEvent) -> Result<(), ReplyError> {
        let c = &self.display.conn;
        let a = &self.display.atoms;
        let win = req.requestor;
        let prop = if req.property == NONE {
            req.target
        } else {
            req.property
        };
        let mut notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: req.time,
            requestor: win,
            selection: req.selection,
            target: req.target,
            property: NONE,
        };
        if req.selection == a.CLIPBOARD
            && !self.snapshot.native.is_empty()
            && !self
                .outgoing
                .iter()
                .any(|t| t.requestor == win && t.property == prop)
        {
            if req.target == a.TARGETS {
                let mut offered = vec![a.TARGETS, a.TIMESTAMP];
                offered.extend(
                    self.display
                        .mime
                        .into_iter()
                        .filter(|&t| self.data(t).is_some()),
                );
                c.change_property32(PropMode::REPLACE, win, prop, AtomEnum::ATOM, &offered)?;
                notify.property = prop;
            } else if req.target == a.TIMESTAMP {
                c.change_property32(
                    PropMode::REPLACE,
                    win,
                    prop,
                    AtomEnum::INTEGER,
                    &[self.timestamp],
                )?;
                notify.property = prop;
            } else if let Some(data) = self.data(req.target) {
                if data.len() <= CHUNK {
                    c.change_property8(PropMode::REPLACE, win, prop, req.target, data)?;
                    notify.property = prop;
                } else if let Some(transfer) =
                    Outgoing::accept(&self.outgoing, win, prop, req.target, data)
                {
                    c.change_window_attributes(
                        win,
                        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
                    )?;
                    c.change_property32(
                        PropMode::REPLACE,
                        win,
                        prop,
                        a.INCR,
                        &[data.len() as u32],
                    )?;
                    self.outgoing.push(transfer);
                    notify.property = prop;
                }
            }
        }
        c.send_event(false, win, EventMask::NO_EVENT, notify)?;
        Ok(())
    }

    fn finish(&mut self, i: usize) -> Result<(), ReplyError> {
        let win = self.outgoing.swap_remove(i).requestor;
        if !self.outgoing.iter().any(|t| t.requestor == win) {
            self.display.conn.change_window_attributes(
                win,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
            )?;
        }
        Ok(())
    }

    fn send_chunk(&mut self, e: PropertyNotifyEvent) -> Result<(), ReplyError> {
        let Some(i) = self
            .outgoing
            .iter()
            .position(|t| t.requestor == e.window && t.property == e.atom)
        else {
            return Ok(());
        };
        let t = &mut self.outgoing[i];
        if t.expires <= Instant::now() {
            return self.finish(i);
        }
        let (requestor, property, target) = (t.requestor, t.property, t.target);
        let chunk = t.next_chunk();
        self.display.conn.change_property8(
            PropMode::REPLACE,
            requestor,
            property,
            target,
            chunk,
        )?;
        if chunk.is_empty() {
            self.finish(i)?;
        }
        Ok(())
    }

    fn handle(&mut self, event: Event) -> Result<(), ReplyError> {
        match event {
            Event::XfixesSelectionNotify(e)
                if e.selection == self.display.atoms.CLIPBOARD && e.response_type & 0x80 == 0 =>
            {
                self.timestamp = e.selection_timestamp;
                if e.owner != self.display.window {
                    self.snapshot.native.clear();
                }
                self.sequence.fetch_add(1, Ordering::Release);
            }
            Event::SelectionRequest(req)
                if req.response_type == SELECTION_REQUEST_EVENT
                    && req.owner == self.display.window
                    && req.requestor != self.display.window =>
            {
                self.serve(req)?
            }
            Event::PropertyNotify(e) if e.state == Property::DELETE => self.send_chunk(e)?,
            _ => {} // A requestor can disappear at any point.
        }
        Ok(())
    }

    // Bound a turn so busy requestors cannot starve a write or shutdown.
    fn drain(&mut self) -> Result<bool, ReplyError> {
        let mut more = true;
        for _ in 0..64 {
            let Some(event) = self.display.conn.poll_for_event()? else {
                more = false;
                break;
            };
            self.handle(event)?;
        }
        for i in (0..self.outgoing.len()).rev() {
            if self.outgoing[i].expires <= Instant::now() {
                self.finish(i)?;
            }
        }
        self.display.conn.flush()?;
        Ok(more)
    }

    fn claim(
        &mut self,
        snapshot: ClipboardSnapshot,
        expected: Option<u64>,
    ) -> Result<Option<u64>, ReplyError> {
        // Serialize the last XFixes barrier and SetSelectionOwner. Do not
        // wait for other clients or transfer payloads while the server is grabbed.
        let selection = self.display.atoms.CLIPBOARD;
        let deadline = Instant::now() + Duration::from_millis(100);
        let before = loop {
            let before = self.sequence.load(Ordering::Acquire);
            if expected.is_some_and(|n| n != before) {
                return Ok(None);
            }
            let c = &self.display.conn;
            let grab = GrabServer::grab(c)?;
            c.sync()?;
            if let Some(event) = c.poll_for_event()? {
                // Process pending requests outside the grab. A concurrent
                // clipboard update invalidates expected on the next pass.
                drop(grab);
                c.flush()?;
                self.handle(event)?;
                self.drain()?;
                check_deadline(deadline)?;
                continue;
            }
            c.set_selection_owner(self.display.window, selection, CURRENT_TIME)?;
            drop(grab);
            break before;
        };
        let actual = self
            .display
            .conn
            .get_selection_owner(selection)?
            .reply()?
            .owner;
        // Accepted INCR requests keep their own immutable generation.
        self.snapshot = snapshot;
        self.drain()?;
        let after = self.sequence.load(Ordering::Acquire);
        Ok((actual == self.display.window && after == before + 1).then_some(after))
    }
}

type Claim = (ClipboardSnapshot, Option<u64>);
type Response = io::Result<Option<u64>>;

struct Writer {
    wake: UnixStream,
    requests: mpsc::Sender<Claim>,
    replies: mpsc::Receiver<Response>,
}

struct Session {
    sequence: Arc<AtomicU64>,
    writer: Mutex<Writer>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        let writer = self.writer.get_mut().unwrap_or_else(|e| e.into_inner());
        let _ = writer.wake.shutdown(Shutdown::Both);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Clones share the same selection, generation and owner thread. The last
/// client wakes and joins that thread, dropping the connection and its window.
#[derive(Clone)]
pub struct X11Clipboard(Arc<Session>);

impl X11Clipboard {
    pub fn new() -> io::Result<Self> {
        let (wake, mut signal) = UnixStream::pair()?;
        let (requests, input) = mpsc::channel::<Claim>();
        let (output, replies) = mpsc::channel::<Response>();
        let sequence = Arc::new(AtomicU64::new(0));
        let count = sequence.clone();
        let worker = thread::Builder::new()
            .name("clipboard-x11".into())
            .spawn(move || {
                let Ok(display) = Display::open() else { return };
                let mut owner = Owner {
                    display,
                    sequence: count,
                    timestamp: CURRENT_TIME,
                    snapshot: ClipboardSnapshot::default(),
                    outgoing: Vec::new(),
                };
                if output.send(Ok(None)).is_err() {
                    return;
                }
                while let Ok(more) = owner.drain() {
                    let mut fds = [
                        PollFd::new(owner.display.conn.stream(), PollFlags::IN),
                        PollFd::new(&signal, PollFlags::IN),
                    ];
                    let timeout = if more {
                        Some(Timespec::default())
                    } else if !owner.outgoing.is_empty() {
                        Some(Timespec {
                            tv_sec: 1,
                            tv_nsec: 0,
                        })
                    } else {
                        None
                    };
                    match poll(&mut fds, timeout.as_ref()) {
                        Err(rustix::io::Errno::INTR) => continue,
                        Err(_) => break,
                        Ok(_) => {}
                    }
                    if !fds[1].revents().is_empty() {
                        if signal.read_exact(&mut [0]).is_err() {
                            break;
                        }
                        let Ok((snapshot, expected)) = input.recv() else {
                            break;
                        };
                        let result = owner.claim(snapshot, expected).map_err(io::Error::other);
                        if output.send(result).is_err() {
                            break;
                        }
                    }
                }
            })?;
        replies
            .recv_timeout(TIMEOUT)
            .map_err(|_| io::ErrorKind::Unsupported)??;
        Ok(Self(Arc::new(Session {
            sequence,
            writer: Mutex::new(Writer {
                wake,
                requests,
                replies,
            }),
            worker: Some(worker),
        })))
    }
}

impl ClipboardBackend for X11Clipboard {
    fn platform(&self) -> Platform {
        Platform::X11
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
        let before = self.change_count()?;
        let snapshot = Display::open()?.read()?;
        if self.change_count()? != before {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(snapshot)
    }

    fn write(
        &mut self,
        snapshot: &ClipboardSnapshot,
        expected: Option<u64>,
    ) -> io::Result<Option<u64>> {
        let staged = stage(snapshot, self.platform())?;
        let mut writer = self
            .0
            .writer
            .lock()
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        writer
            .requests
            .send((staged, expected))
            .map_err(|_| io::ErrorKind::BrokenPipe)?;
        writer.wake.write_all(&[1])?;
        writer
            .replies
            .recv()
            .map_err(|_| io::ErrorKind::BrokenPipe)?
    }
}

#[test]
fn no_display_is_unsupported() {
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        assert!(matches!(X11Clipboard::new(), Err(e) if e.kind() == io::ErrorKind::Unsupported));
        if std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty()) {
            assert!(
                matches!(LinuxClipboard::new(), Err(e) if e.kind() == io::ErrorKind::Unsupported)
            );
        }
    }
}

#[test]
#[ignore = "requires an isolated X server (e.g. xvfb-run) because it replaces CLIPBOARD"]
fn roundtrip_x11_direct_incr_and_foreign_ownership() -> io::Result<()> {
    let mut owner = X11Clipboard::new()?;
    if std::env::var_os("WAYLAND_DISPLAY").is_none_or(|v| v.is_empty()) {
        assert_eq!(LinuxClipboard::new()?.platform(), Platform::X11);
    }
    let mut peer = X11Clipboard::new()?;
    let initial = peer.change_count()?;
    let snapshot = ClipboardSnapshot {
        native: vec![
            NativeRepresentation::new(
                Platform::X11,
                0,
                "text/html",
                Bytes::from_static(b"<b>hello</b>"),
            ),
            NativeRepresentation::new(
                Platform::X11,
                0,
                "image/png",
                Bytes::from_owner(memmap2::MmapMut::map_anon(CHUNK * 19 + 3)?.make_read_only()?),
            ),
            NativeRepresentation::new(
                Platform::X11,
                0,
                crate::privacy::KDE_HINT,
                Bytes::from_static(b"secret"),
            ),
        ],
    };
    let first = owner
        .write(&snapshot, Some(owner.change_count()?))?
        .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while peer.change_count()? == initial {
        check_deadline(deadline)?;
        thread::sleep(Duration::from_millis(2));
    }
    let read = peer.read()?;
    assert!(read.exclusion_flags().concealed);
    assert_eq!(read, snapshot);
    let after_bitmap = {
        let shot = ClipboardSnapshot {
            native: vec![NativeRepresentation::new(
                Platform::X11,
                0,
                "image/bmp",
                crate::x11_transfer::bmp_5k()?,
            )],
        };
        let generation = owner.write(&shot, Some(first))?.unwrap();
        assert!(
            owner.read()? == shot,
            "5K BMP did not round-trip through X11 INCR"
        );
        generation
    };
    let text = ClipboardSnapshot {
        native: vec![NativeRepresentation::new(
            Platform::X11,
            0,
            "text/plain",
            Bytes::from_static("剪贴板📷".as_bytes()),
        )],
    };
    let next = owner.write(&text, Some(after_bitmap))?.unwrap();
    assert!(next > after_bitmap);
    let projected = owner.read()?;
    assert_eq!(projected.plain_text(&[])?.as_deref(), Some("剪贴板📷"));
    for alias in ["UTF8_STRING", "text/plain", crate::linux_transfer::TEXT] {
        assert!(projected.native.iter().any(|r| r.format == alias));
    }
    let stale = peer.change_count()?;
    assert!(peer.write(&snapshot, Some(stale))?.is_some());
    assert_eq!(owner.write(&text, Some(next))?, None);
    assert_eq!(peer.read()?, snapshot);
    drop(peer);
    let deadline = Instant::now() + TIMEOUT;
    while owner.change_count()? < next + 2 {
        check_deadline(deadline)?;
        thread::sleep(Duration::from_millis(2));
    }

    // A foreign owner that never answers must not keep the reader blocked.
    let silent = Display::open()?;
    silent
        .conn
        .set_selection_owner(silent.window, silent.atoms.CLIPBOARD, CURRENT_TIME)
        .map_err(io::Error::other)?
        .check()
        .map_err(io::Error::other)?;
    let reader = Display::open()?;
    let timeout = Instant::now() + Duration::from_millis(30);
    let result = reader.convert(reader.atoms.TARGETS, CHUNK, timeout);
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    Ok(())
}
