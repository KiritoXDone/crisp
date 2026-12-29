use super::*;
use rustix::net::{self, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags};
use std::{
    fs::File,
    io::{IoSliceMut, Read, Write},
    mem::MaybeUninit,
    os::unix::fs::FileExt,
    thread,
};

const ABGR: u32 = 0x34324241;
const XBGR: u32 = 0x34324258;

fn string(s: &str) -> Vec<u32> {
    let mut bytes = s.as_bytes().to_owned();
    bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
    let mut args = vec![s.len() as u32 + 1];
    args.extend(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_ne_bytes),
    );
    args
}

// Independent, blocking compositor. Read exactly one request at a time so
// ordinary reads never consume the rights attached to wl_shm.create_pool.
struct Peer {
    stream: UnixStream,
    output: u32,
    second_xdg: u32,
    shm: u32,
    wlr: u32,
    ext: u32,
    source: u32,
}

impl Peer {
    fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            output: 0,
            second_xdg: 0,
            shm: 0,
            wlr: 0,
            ext: 0,
            source: 0,
        }
    }

    fn event(&mut self, id: u32, opcode: u32, args: &[u32]) {
        let tag = ((8 + args.len() as u32 * 4) << 16) | opcode;
        let data: Vec<_> = [id, tag]
            .into_iter()
            .chain(args.iter().copied())
            .flat_map(u32::to_ne_bytes)
            .collect();
        self.stream.write_all(&data[..3]).unwrap();
        self.stream.write_all(&data[3..]).unwrap();
    }

    fn expect(&mut self, id: u32, op: u32) -> Vec<u32> {
        let mut word = || {
            let mut bytes = [0; 4];
            self.stream.read_exact(&mut bytes).unwrap();
            u32::from_ne_bytes(bytes)
        };
        assert_eq!(word(), id);
        let tag = word();
        assert_eq!(tag & 65535, op);
        (2..(tag >> 18)).map(|_| word()).collect()
    }

    fn sync(&mut self) {
        let callback = self.expect(1, 0)[0];
        self.event(callback, 0, &[42]);
        self.event(1, 1, &[callback]);
    }

    fn advertise(&mut self, extra: &[(&str, u32)]) {
        assert_eq!(self.expect(1, 1), [2]);
        let globals = [("wl_output", 4), ("wl_output", 3), ("wl_shm", 1), (XDG, 3)];
        for (n, (name, v)) in globals.iter().chain(extra).enumerate() {
            let args = [&[41 + n as u32][..], &string(name), &[*v]].concat();
            self.event(2, 0, &args);
        }
        self.event(
            2,
            0,
            &[&[99][..], &string("zwlr_layer_shell_v1"), &[4]].concat(),
        );
        self.sync();
        let mut xdg = 0;
        let mut outputs = vec![];
        for (n, (name, v)) in globals.iter().chain(extra).enumerate() {
            let args = self.expect(2, 0);
            assert_eq!(
                args[..args.len() - 1],
                [&[41 + n as u32][..], &string(name), &[*v]].concat()
            );
            let id = *args.last().unwrap();
            match *name {
                "wl_output" => {
                    outputs.push(id);
                    let mut geom = vec![100, 100, 123, 456, 0];
                    geom.extend(string("Mock"));
                    geom.extend(string("Panel"));
                    geom.push(n as u32);
                    self.event(id, 0, &geom);
                    self.event(id, 1, &[0, 8, 8, 0]); // not current
                    self.event(id, 1, &[1, 4, 2, 60000]);
                    self.event(id, 3, &[1]);
                    if *v >= 4 {
                        self.event(id, 4, &string("DP-1"));
                    }
                    self.event(id, 2, &[]);
                }
                "wl_shm" => {
                    self.shm = id;
                    self.event(id, 0, &[1]);
                }
                XDG => xdg = id,
                WLR => self.wlr = id,
                EXT => self.ext = id,
                SOURCE => self.source = id,
                _ => unreachable!(),
            }
        }
        self.output = outputs[0];
        for (n, output) in outputs.into_iter().enumerate() {
            let request = self.expect(xdg, 1);
            assert_eq!(request[1], output);
            if n == 1 {
                self.second_xdg = request[0];
            }
            self.event(request[0], 0, &[if n == 0 { (-2i32) as u32 } else { 0 }, 0]);
            self.event(request[0], 1, if n == 0 { &[2, 1] } else { &[2, 4] });
            self.event(request[0], 3, &string(if n == 0 { "DP-1" } else { "DP-2" }));
            self.event(output, 2, &[]);
        }
        self.sync();
    }

    fn pool(&mut self, format: u32, width: u32, height: u32, stride: u32) -> (File, u32) {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let mut bytes = [0; 16];
        let n = net::recvmsg(
            &self.stream,
            &mut [IoSliceMut::new(&mut bytes)],
            &mut control,
            RecvFlags::empty(),
        )
        .unwrap()
        .bytes;
        self.stream.read_exact(&mut bytes[n..]).unwrap();
        let mut fds = vec![];
        for msg in control.drain() {
            if let RecvAncillaryMessage::ScmRights(rights) = msg {
                fds.extend(rights);
            }
        }
        assert_eq!(fds.len(), 1);
        let file = File::from(fds.pop().unwrap());
        let [shm, tag, pool, size] =
            std::array::from_fn(|i| u32::from_ne_bytes(bytes.as_chunks::<4>().0[i]));
        assert_eq!([shm, tag, size], [self.shm, 16 << 16, height * stride]);
        assert_eq!(file.metadata().unwrap().len(), u64::from(size));
        let args = self.expect(pool, 0);
        assert_eq!(args[1..], [0, width, height, stride, format]);
        assert!(self.expect(pool, 1).is_empty());
        (file, args[0])
    }

    fn wlr_request(&mut self, region: bool) -> u32 {
        let args = self.expect(self.wlr, region as u32);
        assert_eq!(&args[1..3], &[0, self.output]);
        assert_eq!(&args[3..], if region { &[1, 0, 1, 1][..] } else { &[] });
        args[0]
    }
}

fn compositor(
    extra: &'static [(&'static str, u32)],
    run: impl FnOnce(&mut Peer) + Send + 'static,
) -> (Client, thread::JoinHandle<()>) {
    let (a, b) = UnixStream::pair().unwrap();
    b.set_read_timeout(Some(TIMEOUT)).unwrap();
    let thread = thread::spawn(move || {
        let mut peer = Peer::new(b);
        peer.advertise(extra);
        run(&mut peer);
    });
    let mut client = Client::new(a).unwrap();
    client.refresh().unwrap();
    (client, thread)
}

#[test]
fn outputs_use_logical_positions_current_modes_transforms_and_origin_primary() {
    let (mut client, peer) = compositor(&[(WLR, 3)], |p| {
        p.event(2, 1, &[42]);
        p.sync();
        assert!(p.expect(p.second_xdg, 0).is_empty());
        assert!(p.expect(p.output + 1, 0).is_empty());
    });
    let displays = client.displays().unwrap();
    assert_eq!(displays.len(), 2);
    assert_eq!(displays[0].id, 41);
    assert_eq!(client.registry.outputs[1].name, "DP-2");
    assert_eq!(displays[0].scale, Rational::new(4, 2).unwrap());
    assert_eq!(displays[0].bounds.origin.x, -4);
    assert_eq!(displays[0].refresh_hz, Some(60.));
    assert!(!displays[0].is_primary);
    assert_eq!(
        displays[1].bounds.size,
        SizeU32 {
            width: 2,
            height: 4
        }
    );
    assert!(displays[1].is_primary);
    client.refresh().unwrap();
    assert!(client.validate(&displays[1]).is_err());
    assert!(client.displays().unwrap()[0].is_primary);
    peer.join().unwrap();
}

#[test]
fn capture_capability_requires_a_complete_protocol_pair_or_wlr() {
    for (extra, expected) in [
        (&[][..], false),
        (&[(EXT, 1)][..], false),
        (&[(SOURCE, 1)][..], false),
        (&[(SOURCE, 1), (EXT, 1)][..], true),
        (&[(WLR, 1)][..], true),
    ] {
        let (c, peer) = compositor(extra, |_| {});
        assert_eq!(c.features(), (true, expected));
        peer.join().unwrap();
    }
}

#[test]
fn screencopy_v3_waits_for_buffer_done_and_flips_padded_xrgb() {
    let (mut c, peer) = compositor(&[(WLR, 3)], |p| {
        let f = p.wlr_request(false);
        p.event(f, 0, &[1, 4, 2, 20]);
        p.event(f, 5, &[0, 4, 2]);
        p.event(f, 6, &[]);
        let (file, buffer) = p.pool(1, 4, 2, 20);
        assert_eq!(p.expect(f, 0), [buffer]);
        file.write_all_at(&[1, 2, 3, 0].repeat(4), 0).unwrap();
        file.write_all_at(&[4, 5, 6, 42].repeat(4), 20).unwrap();
        p.event(f, 1, &[1]);
        p.event(f, 2, &[0, 1, 2]);
        p.expect(buffer, 0);
        p.expect(f, 1);
    });
    let d = c.displays().unwrap()[0];
    let mut bytes = [99; 44];
    c.read(&d, d.bounds, &mut bytes, 20).unwrap();
    assert_eq!(bytes[..16], [4, 5, 6, 255].repeat(4));
    assert_eq!(bytes[16..20], [99; 4]);
    assert_eq!(bytes[20..36], [1, 2, 3, 255].repeat(4));
    assert_eq!(bytes[36..], [99; 8]);
    peer.join().unwrap();
}

#[test]
fn screencopy_v1_uses_scaled_output_local_region_and_converts_abgr() {
    let (mut c, peer) = compositor(&[(WLR, 1)], |p| {
        let f = p.wlr_request(true);
        p.event(f, 0, &[ABGR, 2, 2, 8]);
        let (file, buffer) = p.pool(ABGR, 2, 2, 8);
        assert_eq!(p.expect(f, 0), [buffer]);
        file.write_all_at(&[7, 8, 9, 12].repeat(4), 0).unwrap();
        p.event(f, 1, &[0]);
        p.event(f, 2, &[0; 3]);
        p.expect(buffer, 0);
        p.expect(f, 1);
    });
    let d = c.displays().unwrap()[0];
    let mut region = d.bounds;
    region.origin.x += 2;
    region.size.width = 2;
    let mut out = [0; 16];
    c.read(&d, region, &mut out, 8).unwrap();
    assert_eq!(out[..], [9, 8, 7, 255].repeat(4));
    peer.join().unwrap();
}

#[test]
fn ext_preferred_negotiates_shm_damages_full_frame_and_crops() {
    let (mut c, peer) = compositor(&[(WLR, 3), (EXT, 1), (SOURCE, 1)], |p| {
        let src = p.expect(p.source, 0);
        assert_eq!(src[1], p.output);
        let session = p.expect(p.ext, 0);
        assert_eq!(session[1..], [src[0], 0]);
        p.expect(src[0], 0);
        let s = session[0];
        p.event(s, 1, &[999]);
        p.event(s, 1, &[XBGR]);
        p.event(s, 2, &[4, 0]);
        p.event(s, 0, &[2, 4]);
        p.event(s, 4, &[]);
        let (file, buffer) = p.pool(XBGR, 2, 4, 8);
        let f = p.expect(s, 0)[0];
        assert_eq!(p.expect(f, 1), [buffer]);
        assert_eq!(p.expect(f, 2), [0, 0, 2, 4]);
        p.expect(f, 3);
        for i in 0..8 {
            file.write_all_at(&[1, 2, i, 0], u64::from(i) * 4).unwrap();
        }
        p.event(f, 0, &[1]);
        p.event(f, 1, &[0, 0, 2, 4]);
        p.event(f, 2, &[0; 3]);
        p.event(f, 3, &[]);
        p.expect(f, 0);
        p.expect(buffer, 0);
        p.expect(s, 1);
    });
    let d = c.displays().unwrap()[0];
    let mut region = d.bounds;
    region.origin.x += 1;
    region.size.width = 2;
    let mut bytes = [0; 16];
    c.read(&d, region, &mut bytes, 8).unwrap();
    assert_eq!(
        bytes,
        [4, 2, 1, 255, 2, 2, 1, 255, 5, 2, 1, 255, 3, 2, 1, 255]
    );
    peer.join().unwrap();
}

#[test]
fn failed_and_invalid_frames_never_write_destination() {
    for which in 0..4 {
        let (mut c, peer) = compositor(&[(WLR, 2)], move |p| {
            let f = p.wlr_request(false);
            if which == 0 {
                p.event(f, 3, &[]);
            } else {
                p.event(f, 0, &[0, 4, 2, [0, 12, u32::MAX, 16][which]]);
                if which == 3 {
                    let (_, buffer) = p.pool(0, 4, 2, 16);
                    p.expect(f, 0);
                    p.event(f, 3, &[]);
                    p.expect(buffer, 0);
                }
            }
            p.expect(f, 1);
        });
        let d = c.displays().unwrap()[0];
        let mut bytes = [77; 32];
        assert!(c.read(&d, d.bounds, &mut bytes, 16).is_err());
        assert_eq!(bytes, [77; 32]);
        peer.join().unwrap();
    }
}

#[test]
fn truncated_ready_times_out_instead_of_hanging() {
    let (mut c, peer) = compositor(&[(WLR, 1)], |p| {
        let f = p.wlr_request(false);
        p.event(f, 0, &[1, 4, 2, 16]);
        let (_, id) = p.pool(1, 4, 2, 16);
        assert_eq!(p.expect(f, 0), [id]);
        p.stream.write_all(&f.to_ne_bytes()).unwrap();
        let _ = p.stream.read(&mut [0; 1]);
    });
    let d = c.displays().unwrap()[0];
    c.wire.input.get_mut().deadline = Instant::now() + Duration::from_millis(100);
    let frame = c.wire.id().unwrap();
    c.wire
        .request(
            c.registry.wlr.id,
            0,
            &[frame, 0, c.registry.outputs[0].global.id],
        )
        .unwrap();
    let err = c.wlr_copy(frame, 1, d.bounds, 0).err().unwrap();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    drop(c);
    peer.join().unwrap();
}

#[test]
fn socket_paths_and_malformed_wire_are_rejected() {
    let runtime = Some(Path::new("/run/user/42"));
    assert_eq!(
        socket_path(Path::new("wayland-1"), runtime).unwrap(),
        Path::new("/run/user/42/wayland-1")
    );
    assert_eq!(
        socket_path(Path::new("/tmp/test"), None).unwrap(),
        Path::new("/tmp/test")
    );
    for path in ["", "../foo", "/tmp/../escape"] {
        assert!(socket_path(Path::new(path), runtime).is_err());
    }
    assert!(socket_path(Path::new("wayland-1"), Some(Path::new("relative"))).is_err());
    let (a, mut b) = UnixStream::pair().unwrap();
    b.write_all(&[1, 0, 0, 0, 0, 0, 4, 0]).unwrap();
    assert!(Client::new(a).unwrap().refresh().is_err());
}

#[cfg(target_os = "linux")]
#[test]
fn wire_abi_matches_wayland_bindings() {
    use smithay_client_toolkit::reexports::protocols_wlr::screencopy::v1::client::{
        zwlr_screencopy_frame_v1::Flags, zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
    };
    use wayland_client::{Proxy, protocol::wl_shm::Format};
    assert_eq!(ZwlrScreencopyManagerV1::interface().name, WLR);
    assert_eq!(
        ZwlrScreencopyManagerV1::interface().requests[1].name,
        "capture_output_region"
    );
    assert_eq!(Flags::YInvert.bits(), 1);
    assert_eq!(Format::Abgr8888 as u32, ABGR);
    assert_eq!(Format::Xbgr8888 as u32, XBGR);
}

#[test]
fn plain_wl_output_scale_and_geometry_work_without_xdg_output() {
    let (a, b) = UnixStream::pair().unwrap();
    let peer = thread::spawn(move || {
        let mut p = Peer::new(b);
        p.expect(1, 1);
        p.event(2, 0, &[&[77][..], &string("wl_output"), &[2]].concat());
        p.sync();
        let output = *p.expect(2, 0).last().unwrap();
        p.event(
            output,
            0,
            &[&[0, 3, 20, 25, 0][..], &string(""), &string(""), &[0]].concat(),
        );
        p.event(output, 1, &[1, 4, 2, 0]);
        p.event(output, 3, &[2]);
        p.event(output, 2, &[]);
        p.sync();
    });
    let mut c = Client::new(a).unwrap();
    c.refresh().unwrap();
    let d = c.displays().unwrap()[0];
    assert_eq!(d.id, 77);
    assert_eq!(d.bounds.origin.y, 6);
    assert_eq!(d.scale, Rational::new(2, 1).unwrap());
    assert_eq!(d.refresh_hz, None);
    assert!(d.is_primary);
    assert_eq!(c.features(), (false, false));
    peer.join().unwrap();
}

#[test]
fn ext_without_usable_shm_falls_back_to_wlr_and_crops_unaligned_edges() {
    let (mut c, peer) = compositor(&[(EXT, 1), (SOURCE, 1), (WLR, 2)], |p| {
        let src = p.expect(p.source, 0)[0];
        let session = p.expect(p.ext, 0)[0];
        p.expect(src, 0);
        p.event(session, 0, &[4, 2]);
        p.event(session, 1, &[u32::MAX]);
        p.event(session, 4, &[]);
        p.expect(session, 1);
        let f = p.wlr_request(false);
        p.event(f, 0, &[0, 4, 2, 16]);
        let (file, id) = p.pool(0, 4, 2, 16);
        assert_eq!(p.expect(f, 0), [id]);
        file.write_all_at(&[3, 4, 5, 6], 20).unwrap();
        p.event(f, 1, &[0]);
        p.event(f, 2, &[0; 3]);
        p.expect(id, 0);
        p.expect(f, 1);
    });
    let d = c.displays().unwrap()[0];
    let rect = RectI32 {
        origin: PointI32 { x: -3, y: 1 },
        size: SizeU32 {
            width: 1,
            height: 1,
        },
    };
    let mut out = [0; 4];
    c.read(&d, rect, &mut out, 4).unwrap();
    assert_eq!(out, [3, 4, 5, 255]);
    peer.join().unwrap();
}

#[test]
fn tightly_packed_rows_keep_the_vertical_crop_and_trailing_bytes() {
    let file = tempfile::tempfile().unwrap();
    file.write_all_at(&[12; 24], 0).unwrap();
    file.write_all_at(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16], 8)
        .unwrap();
    let size = SizeU32 {
        width: 2,
        height: 3,
    };
    let bounds = RectI32 {
        origin: PointI32::default(),
        size,
    };
    let region = RectI32 {
        origin: PointI32 { x: 0, y: 1 },
        size: SizeU32 {
            width: 2,
            height: 2,
        },
    };
    for format in [0, 1, ABGR, XBGR] {
        let mut data = [42; 20];
        Buffer {
            size,
            stride: 8,
            format,
            transform: 0,
            inverted: false,
        }
        .read(file.try_clone().unwrap(), bounds, region, &mut data, 8)
        .unwrap();
        let expected = if format <= 1 {
            [1, 2, 3, 255, 5, 6, 7, 255, 9, 10, 11, 255, 13, 14, 15, 255]
        } else {
            [3, 2, 1, 255, 7, 6, 5, 255, 11, 10, 9, 255, 15, 14, 13, 255]
        };
        assert_eq!(data[..16], expected);
        assert_eq!(data[16..], [42; 4]);
    }
}

#[test]
fn all_output_transforms_preserve_the_pixel_order_and_padding() {
    let file = tempfile::tempfile().unwrap();
    for n in 0..6 {
        file.write_all_at(&[n, 0, 0, 0], u64::from(n) * 4).unwrap();
    }
    let rotations = [
        [0, 1, 2, 3, 4, 5],
        [4, 2, 0, 5, 3, 1],
        [5, 4, 3, 2, 1, 0],
        [1, 3, 5, 0, 2, 4],
        [1, 0, 3, 2, 5, 4],
        [0, 2, 4, 1, 3, 5],
        [4, 5, 2, 3, 0, 1],
        [5, 3, 1, 4, 2, 0],
    ];
    for (transform, expected) in rotations.into_iter().enumerate() {
        let size = SizeU32 {
            width: 2,
            height: 3,
        };
        let buffer = Buffer {
            size,
            stride: 8,
            format: 1,
            transform: transform as u32,
            inverted: false,
        };
        let mut bounds = RectI32 {
            origin: PointI32::default(),
            size,
        };
        if transform % 2 == 1 {
            bounds.size = SizeU32 {
                width: 3,
                height: 2,
            };
        }
        let mut data = [99; 48];
        buffer
            .read(file.try_clone().unwrap(), bounds, bounds, &mut data, 16)
            .unwrap();
        let width = bounds.size.width as usize;
        for (i, n) in expected.into_iter().enumerate() {
            let start = (i / width) * 16 + (i % width) * 4;
            assert_eq!(data[start..][..4], [n, 0, 0, 255]);
        }
        for row in data.as_chunks::<16>().0 {
            assert!(row[width * 4..].iter().all(|&v| v == 99));
        }
    }
}
