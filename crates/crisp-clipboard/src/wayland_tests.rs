//! A scripted peer on a real Unix socket. No display or Wayland library is used.
#![forbid(unsafe_code)]

use super::*;
use crate::{linux_transfer::TEXT, privacy::KDE_HINT};
use std::fs::File;

const FIRST: u32 = 0xff00_0000;
const SECOND: u32 = FIRST + 1;
const LARGE: usize = 1024 * 1024 + 123;

struct Peer(Wire);

impl Peer {
    fn pair() -> (Self, thread::JoinHandle<io::Result<WaylandClipboard>>) {
        let (client, server) = UnixStream::pair().unwrap();
        server.set_read_timeout(Some(TIMEOUT)).unwrap();
        server.set_write_timeout(Some(TIMEOUT)).unwrap();
        (
            Self(Wire::new(server)),
            thread::spawn(move || WaylandClipboard::from_stream(client)),
        )
    }

    fn send(&mut self, message: Message) {
        self.0.queue(message).unwrap();
        assert!(!self.0.flush().unwrap());
    }

    fn expect(&mut self, id: u32, opcode: u16) -> Event {
        loop {
            if let Some(e) = self.0.next(|id, op| id >= FIRST && op == 0).unwrap() {
                assert_eq!((e.object, e.opcode), (id, opcode));
                return e;
            }
            self.0.receive().unwrap();
        }
    }

    fn word(&mut self, id: u32, opcode: u16) -> u32 {
        let mut e = self.expect(id, opcode);
        let word = e.uint().unwrap();
        e.finish().unwrap();
        word
    }

    fn sync(&mut self) {
        let callback = self.word(1, 0);
        self.send(Message::new(callback, 0).uint(123));
        self.send(Message::new(1, 1).uint(callback));
    }

    fn globals(&mut self, managers: &[&str]) {
        assert_eq!(self.word(1, 1), 2);
        self.send(Message::new(2, 0).uint(100).string("wl_seat").uint(9));
        for (i, manager) in managers.iter().enumerate() {
            self.send(
                Message::new(2, 0)
                    .uint(101 + i as u32)
                    .string(manager)
                    .uint(if *manager == WLR { 2 } else { 1 }),
            );
        }
        if managers.is_empty() {
            // The client disconnects immediately after discovery fails.
            let callback = self.word(1, 0);
            self.send(Message::new(callback, 0).uint(123));
        } else {
            self.sync();
        }
    }

    fn open(managers: &[&str], expected: &str, formats: &[&str]) -> (Self, WaylandClipboard) {
        let (mut peer, board) = Self::pair();
        peer.globals(managers);
        let global = 101 + managers.iter().position(|&name| name == expected).unwrap() as u32;
        for (name, interface, id) in [(100, "wl_seat", 4), (global, expected, 5)] {
            let mut bind = peer.expect(2, 0);
            assert_eq!(bind.uint().unwrap(), name);
            assert_eq!(bind.string().unwrap(), interface);
            assert_eq!(bind.uint().unwrap(), 1);
            assert_eq!(bind.uint().unwrap(), id);
            bind.finish().unwrap();
        }
        let mut device = peer.expect(5, 1);
        assert_eq!((device.uint().unwrap(), device.uint().unwrap()), (6, 4));
        device.finish().unwrap();
        peer.send(Message::new(4, 0).uint(3));
        if formats.is_empty() {
            peer.send(Message::new(6, 1).uint(0));
        } else {
            peer.offer(FIRST, formats);
        }
        peer.sync();
        let board = board.join().unwrap().unwrap();
        assert_eq!(board.platform(), Platform::Wayland);
        assert_eq!(board.change_count().unwrap(), 1);
        (peer, board)
    }

    fn offer(&mut self, id: u32, formats: &[&str]) {
        self.send(Message::new(6, 0).uint(id));
        for name in formats {
            self.send(Message::new(id, 0).string(name));
        }
        self.send(Message::new(6, 1).uint(id));
    }

    fn receive(&mut self, id: u32, mime: &str) -> OwnedFd {
        let mut e = self.expect(id, 0);
        assert_eq!(e.string().unwrap(), mime);
        e.finish().unwrap();
        self.0.fd().unwrap()
    }

    fn source(&mut self, formats: &[&str]) -> u32 {
        let source = self.word(5, 0);
        for format in formats {
            let mut offer = self.expect(source, 0);
            assert_eq!(offer.string().unwrap(), *format);
            offer.finish().unwrap();
        }
        assert_eq!(self.word(6, 0), source);
        source
    }

    fn request(&mut self, source: u32, name: &str) -> OwnedFd {
        let (r, w) = pipe().unwrap();
        self.send(Message::new(source, 0).string(name).fd(w));
        r
    }
}

fn collect(fd: OwnedFd) -> Vec<u8> {
    let deadline = Instant::now() + TIMEOUT;
    let mut data = Vec::new();
    let mut chunk = [0; 16384];
    loop {
        let timeout = deadline
            .checked_duration_since(Instant::now())
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(
            poll(&mut [PollFd::new(&fd, PollFlags::IN)], Some(&timeout)).unwrap(),
            1
        );
        match rustix::io::read(&fd, &mut chunk[..]).unwrap() {
            0 => return data,
            n => data.extend_from_slice(&chunk[..n]),
        }
    }
}

fn read(board: &WaylandClipboard) -> thread::JoinHandle<io::Result<ClipboardSnapshot>> {
    let reader = board.clone();
    thread::spawn(move || reader.read())
}

fn clip() -> ClipboardSnapshot {
    ClipboardSnapshot {
        native: vec![
            NativeRepresentation::plain_text(Platform::Wayland, "剪贴板"),
            NativeRepresentation::new(
                Platform::Wayland,
                0,
                "image/png",
                Bytes::from(vec![42; LARGE]),
            ),
            NativeRepresentation::new(
                Platform::Wayland,
                0,
                KDE_HINT,
                Bytes::from_static(b"secret"),
            ),
        ],
    }
}

#[test]
fn ext_preferred_and_wlr_fallback_read_real_pipes_and_conceal_secrets() {
    for (managers, chosen) in [(&[WLR, EXT][..], EXT), (&[WLR][..], WLR)] {
        let (mut peer, board) = Peer::open(
            managers,
            chosen,
            &[TEXT, "ignored", "text/html", "image/png", TEXT, KDE_HINT],
        );
        let png = vec![0xa5; LARGE];
        let formats = [
            (TEXT, "截图".as_bytes()),
            ("text/html", b"<b>shot</b>"),
            ("image/png", png.as_slice()),
            (KDE_HINT, b"secret"),
        ];
        let reader = read(&board);
        for (mime, data) in formats {
            File::from(peer.receive(FIRST, mime))
                .write_all(data)
                .unwrap();
        }
        peer.sync();
        let snapshot = reader.join().unwrap().unwrap();
        assert_eq!(snapshot.native.len(), formats.len());
        for (rep, (mime, data)) in snapshot.native.iter().zip(formats) {
            assert_eq!(rep.platform, Platform::Wayland);
            assert_eq!(rep.format, mime);
            assert_eq!(rep.bytes, data);
        }
        assert!(snapshot.exclusion_flags().concealed);
        drop(board);
        assert_eq!(peer.0.socket.read(&mut [0]).unwrap(), 0);
    }
}

#[test]
fn unfulfilled_password_hint_rejects_one_read_but_keeps_monitor_alive() {
    for hint in [KDE_HINT, crate::privacy::KDE_APP_HINT] {
        let (mut peer, board) = Peer::open(&[EXT], EXT, &[TEXT, hint]);
        let reader = read(&board);
        File::from(peer.receive(FIRST, TEXT))
            .write_all(b"private")
            .unwrap();
        drop(peer.receive(FIRST, hint));
        peer.sync();
        assert_eq!(
            reader.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(board.change_count().unwrap(), 1);

        let reader = read(&board);
        drop(peer.receive(FIRST, TEXT));
        File::from(peer.receive(FIRST, hint))
            .write_all(b"secret")
            .unwrap();
        peer.sync();
        let snapshot = reader.join().unwrap().unwrap();
        assert!(snapshot.native[0].bytes.is_empty());
        assert!(snapshot.exclusion_flags().concealed);
    }
}

#[test]
fn unsupported_without_a_control_manager() {
    let (mut peer, board) = Peer::pair();
    peer.globals(&[]);
    assert!(matches!(board.join().unwrap(), Err(e) if e.kind() == UNSUPPORTED));
}

const PUBLISHED: [&str; 5] = [TEXT, "image/png", KDE_HINT, "text/plain", "UTF8_STRING"];

fn publish(peer: &mut Peer, board: &WaylandClipboard) -> u32 {
    let mut owner = board.clone();
    let writer = thread::spawn(move || owner.write(&clip(), Some(1)));
    peer.sync();
    let source = peer.source(&PUBLISHED);
    peer.offer(FIRST, &PUBLISHED);
    peer.sync();
    assert_eq!(writer.join().unwrap().unwrap(), Some(2));
    source
}

#[test]
fn publish_serve_aliases_and_large_image_then_lose_ownership_during_cas() {
    let (mut peer, mut board) = Peer::open(&[EXT], EXT, &[]);
    let source = publish(&mut peer, &board);
    let stalled = peer.request(source, "image/png");
    drop(peer.request(source, "image/png")); // EPIPE must not kill the owner.
    for name in ["UTF8_STRING", "text/plain", TEXT] {
        assert_eq!(collect(peer.request(source, name)), "剪贴板".as_bytes());
    }
    assert_eq!(collect(peer.request(source, KDE_HINT)), b"secret");
    assert_eq!(collect(peer.request(source, "image/png")), vec![42; LARGE]);
    assert!(collect(peer.request(source, "unknown")).is_empty());

    // A competing client changes the selection just before our sync reply.
    let mut owner = board.clone();
    let writer = thread::spawn(move || owner.write(&clip(), Some(2)));
    let callback = peer.word(1, 0);
    peer.send(Message::new(source, 1));
    peer.offer(SECOND, &[TEXT]);
    peer.send(Message::new(callback, 0).uint(0));
    peer.send(Message::new(1, 1).uint(callback));
    assert_eq!(writer.join().unwrap().unwrap(), None);
    peer.expect(source, 1).finish().unwrap();
    peer.expect(FIRST, 1).finish().unwrap();
    assert_eq!(board.change_count().unwrap(), 4);
    assert_eq!(board.write(&clip(), Some(2)).unwrap(), None);
    assert!(collect(peer.request(source, TEXT)).is_empty());
    peer.send(Message::new(1, 1).uint(source));
    let start = Instant::now();
    drop(board);
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(collect(stalled).len() < LARGE);
}

#[test]
fn primary_is_discarded_and_selection_change_interrupts_a_blocked_read() {
    let (mut peer, board) = Peer::open(&[EXT], EXT, &[TEXT]);
    peer.send(Message::new(6, 0).uint(SECOND));
    peer.send(Message::new(SECOND, 0).string(KDE_HINT));
    peer.send(Message::new(6, 3).uint(SECOND));
    peer.expect(SECOND, 1).finish().unwrap();
    assert_eq!(board.change_count().unwrap(), 1);
    let reader = read(&board);
    let writer = peer.receive(FIRST, TEXT);
    peer.send(Message::new(6, 1).uint(0));
    assert_eq!(
        reader.join().unwrap().unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    peer.expect(FIRST, 1).finish().unwrap();
    assert_eq!(rustix::io::write(writer, b"late"), Err(Errno::PIPE));
    assert_eq!(board.change_count().unwrap(), 2);
}

#[test]
fn stalled_provider_times_out_closes_pipe_and_keeps_monitor_alive() {
    let (mut peer, board) = Peer::open(&[WLR], WLR, &[TEXT, "text/html"]);
    let start = Instant::now();
    let reader = read(&board);
    let writer = peer.receive(FIRST, TEXT);
    assert_eq!(
        reader.join().unwrap().unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
    assert!(start.elapsed() < TIMEOUT + Duration::from_secs(1));
    // Wait for the worker to consume the next event even if recv_timeout
    // beat the worker's own deadline by a scheduling quantum.
    peer.send(Message::new(6, 1).uint(0));
    peer.expect(FIRST, 1).finish().unwrap();
    assert_eq!(rustix::io::write(writer, b"late"), Err(Errno::PIPE));
    let reader = read(&board);
    peer.sync();
    assert!(reader.join().unwrap().unwrap().native.is_empty());
}

#[test]
fn read_our_own_offer_via_compositor_then_clear_and_retire_source() {
    let (mut peer, board) = Peer::open(&[WLR], WLR, &[]);
    let source = publish(&mut peer, &board);
    let reader = read(&board);
    for mime in PUBLISHED {
        let fd = peer.receive(FIRST, mime);
        peer.send(Message::new(source, 0).string(mime).fd(fd));
    }
    peer.sync();
    let snapshot = reader.join().unwrap().unwrap();
    assert_eq!(snapshot.native[..3], clip().native);
    assert!(snapshot.exclusion_flags().concealed);
    let mut owner = board.clone();
    let clear = thread::spawn(move || owner.write(&ClipboardSnapshot::default(), Some(2)));
    peer.sync();
    assert_eq!(peer.word(6, 0), 0);
    peer.send(Message::new(source, 1));
    peer.send(Message::new(6, 1).uint(0));
    peer.sync();
    assert_eq!(clear.join().unwrap().unwrap(), Some(4));
    peer.expect(source, 1).finish().unwrap();
    peer.expect(FIRST, 1).finish().unwrap();
}

#[test]
fn concurrent_replacement_before_write_ack_is_never_adopted() {
    let (mut peer, board) = Peer::open(&[EXT], EXT, &[]);
    let mut owner = board.clone();
    let writer = thread::spawn(move || owner.write(&clip(), None));
    let source = peer.source(&PUBLISHED);
    peer.offer(FIRST, &PUBLISHED);
    peer.send(Message::new(source, 1));
    peer.offer(SECOND, &[TEXT]);
    peer.sync();
    assert_eq!(writer.join().unwrap().unwrap(), None);
}

#[test]
fn a_slow_requestor_expires_without_blocking_other_readers() {
    let (mut peer, board) = Peer::open(&[EXT], EXT, &[]);
    let source = publish(&mut peer, &board);
    let stalled = peer.request(source, "image/png");
    assert_eq!(collect(peer.request(source, TEXT)), "剪贴板".as_bytes());
    thread::sleep(TIMEOUT + Duration::from_millis(100));
    assert_eq!(collect(peer.request(source, TEXT)), "剪贴板".as_bytes());
    let prefix = collect(stalled);
    assert!(!prefix.is_empty() && prefix.len() < LARGE);
}

#[test]
fn a_local_copy_preempts_a_stalled_reader_and_serves_both_screenshot_formats() {
    let (mut peer, board) = Peer::open(&[EXT], EXT, &[TEXT]);
    let reader = read(&board);
    let blocked = peer.receive(FIRST, TEXT);
    let mut owner = board.clone();
    let writer = thread::spawn(move || {
        let mut data = clip();
        data.native.retain(|r| r.format == "image/png");
        data.native.push(NativeRepresentation::new(
            Platform::Wayland,
            0,
            "image/bmp",
            Bytes::from_static(b"BMP"),
        ));
        owner.write(&data, Some(1))
    });
    assert_eq!(
        reader.join().unwrap().unwrap_err().kind(),
        io::ErrorKind::Interrupted
    );
    assert_eq!(rustix::io::write(blocked, b"late"), Err(Errno::PIPE));
    peer.sync();
    let formats = ["image/png", "image/bmp"];
    let source = peer.source(&formats);
    peer.offer(SECOND, &formats);
    peer.sync();
    assert_eq!(writer.join().unwrap().unwrap(), Some(2));
    assert_eq!(collect(peer.request(source, "image/bmp")), b"BMP");
    assert!(collect(peer.request(source, TEXT)).is_empty());
}

#[test]
fn device_finished_during_receive_stops_the_monitor() {
    let (mut peer, board) = Peer::open(&[EXT], EXT, &[TEXT]);
    let reader = read(&board);
    let _writer = peer.receive(FIRST, TEXT);
    peer.send(Message::new(6, 2));
    assert_eq!(reader.join().unwrap().unwrap_err().kind(), UNSUPPORTED);
    assert_eq!(peer.0.socket.read(&mut [0]).unwrap(), 0);
    assert_eq!(board.read().unwrap_err().kind(), io::ErrorKind::BrokenPipe);
}
