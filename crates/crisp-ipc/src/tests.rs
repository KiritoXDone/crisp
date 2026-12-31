use super::*;
use crisp_core::{Generation, SessionId, SnapshotId};
use std::io::ErrorKind;

fn frame(message: Message) -> Frame {
    Frame {
        request_id: 0x1020_3040_5060_7080,
        session_id: SessionId(0x1122_3344_5566_7788),
        message,
    }
}

#[test]
fn pii_request_and_forwarded_mapping_contain_only_the_named_selection() {
    use crisp_core::{PointI32, RectI32, SizeU32};
    let d = SnapshotDesc {
        physical_origin: PointI32 { x: -4, y: -1 },
        width: 5,
        height: 4,
        stride: 24,
        byte_len: 96,
        ..probe::descriptor(Generation(9))
    };
    let region = RectI32 {
        origin: PointI32 { x: -1, y: 1 },
        size: SizeU32 {
            width: 2,
            height: 2,
        },
    };
    let request = |job_id, region| frame(Message::DetectPii { job_id, region });
    let mut buf = vec![];
    request(9, region).write(&mut buf).unwrap();
    assert_eq!(Frame::read(&buf[..]).unwrap(), request(9, region));
    assert!(request(0, region).write(&mut vec![]).is_err());
    let mut tiny = region;
    tiny.size.width = 1;
    assert!(request(9, tiny).write(&mut vec![]).is_err());
    tiny = region;
    tiny.size.height = 1;
    assert!(request(9, tiny).write(&mut vec![]).is_err());
    let mut leases = Leases::default();
    leases
        .issue_for(
            3,
            Snapshot::create(d, |pixels| {
                for (i, byte) in pixels.iter_mut().enumerate() {
                    *byte = i as u8;
                }
            })
            .unwrap(),
        )
        .unwrap();
    let next = Generation(10);
    assert!(leases.forward_region(d.key(), next, region).is_err());
    leases.mapped(d.key()).unwrap();
    assert!(
        leases
            .forward_region(d.key(), d.generation, region)
            .is_err()
    );
    let mut outside = region;
    outside.origin.x += 1;
    assert!(leases.forward_region(d.key(), next, outside).is_err());
    let crop = leases.forward_region(d.key(), next, region).unwrap();
    assert_eq!(
        crop.desc(),
        SnapshotDesc {
            generation: next,
            width: 2,
            height: 2,
            stride: 8,
            byte_len: 16,
            physical_origin: region.origin,
            ..d
        }
    );
    assert_eq!(leases.request_id(d.key()), Some(3));
    leases.release(d.key()).unwrap();
    assert!(leases.forward_region(d.key(), next, region).is_err());
    assert_eq!(
        crop.read_only().unwrap().pixels(),
        &[
            60, 61, 62, 63, 64, 65, 66, 67, 84, 85, 86, 87, 88, 89, 90, 91
        ]
    );
}

#[test]
fn exact_wire_layout_and_message_roundtrips() {
    let desc = probe::descriptor(Generation(9));
    let ping = frame(Message::Ping);
    let mut buf = vec![];
    ping.write(&mut buf).unwrap();
    assert_eq!(
        buf,
        [
            1, 0, 10, 0, 0x80, 0x70, 0x60, 0x50, 0x40, 0x30, 0x20, 0x10, 0x88, 0x77, 0x66, 0x55,
            0x44, 0x33, 0x22, 0x11, 0, 0, 0, 0,
        ]
    );
    assert_eq!(buf.len(), HEADER_LEN);
    for message in [
        Message::Hello(123),
        Message::Negotiated(25_000),
        Message::CaptureRequest,
        Message::SnapshotReady(desc),
        Message::SnapshotMapped(desc.key()),
        Message::SnapshotReleased(desc.key()),
        Message::Error(ErrorCode::PermissionDenied),
        Message::StatusResponse(Status::default()),
        Message::MemoryPressure,
        Message::Shutdown,
    ] {
        let f = frame(message);
        buf.clear();
        f.write(&mut buf).unwrap();
        assert!(buf.len() < 150);
        assert_eq!(Frame::read(buf.as_slice()).unwrap(), f);
    }
}

#[test]
fn preview_timeline_fits_at_capacity_and_bounds_deserialization() {
    assert_eq!(MAX_PREVIEW_FRAMES, 36_000);
    let mut preview = RecordPreviewDto {
        total_frames: MAX_PREVIEW_FRAMES as u32,
        duration_ms: u64::MAX,
        width: 1920,
        height: 1080,
        fps: 60,
        format: RecordFormat::Gif,
        default_output_path: "p".repeat(MAX_PATH_BYTES),
        // Equal timestamps are allowed. Exercise the longest u64 varints.
        timestamps_ms: vec![u64::MAX - 1; MAX_PREVIEW_FRAMES],
    };
    let expected = frame(Message::RecordPreviewReady(preview.clone()));
    let mut buf = Vec::new();
    expected.write(&mut buf).unwrap();
    assert!(buf.len() <= MAX_FRAME);
    assert_eq!(Frame::read(&buf[..]).unwrap(), expected);

    // Bypass Message validation to test the DTO's own sequence limit.
    preview.total_frames += 1;
    preview.timestamps_ms.push(u64::MAX - 1);
    let body = postcard::to_stdvec(&preview).unwrap();
    assert!(postcard::from_bytes::<RecordPreviewDto>(&body).is_err());
}

#[test]
fn reject_oversized_unknown_or_invalid_frames_before_reading_body() {
    let mut env = Envelope {
        version: VERSION,
        kind: 10,
        request_id: 1,
        session_id: 0,
        payload_len: (MAX_FRAME - HEADER_LEN) as u32,
    };
    assert_eq!(Envelope::decode(env.encode()).unwrap(), env);
    env.payload_len += 1;
    let invalid_header = |env: &Envelope| {
        assert_eq!(
            Frame::read(&env.encode()[..]).unwrap_err().kind(),
            ErrorKind::InvalidData
        )
    };
    invalid_header(&env);
    env.payload_len = 100;
    env.kind = u16::MAX;
    invalid_header(&env);
    env.kind = 10;
    env.version += 1;
    invalid_header(&env);
    env.version = VERSION;
    env.payload_len = 1;
    assert_eq!(
        Frame::read(&env.encode()[..]).unwrap_err().kind(),
        ErrorKind::UnexpectedEof
    );
    let mut bytes = env.encode().to_vec();
    bytes.push(0);
    assert_eq!(
        Frame::read(&bytes[..]).unwrap_err().kind(),
        ErrorKind::InvalidData
    );
}

#[test]
fn validate_bgra_layout_before_allocation_and_after_decode() {
    let d = probe::descriptor(Generation(1));
    assert_eq!(d.validate().unwrap(), 58_982_400);
    for bad in [
        SnapshotDesc { width: 0, ..d },
        SnapshotDesc {
            height: 0,
            byte_len: 0,
            ..d
        },
        SnapshotDesc {
            width: u32::MAX,
            ..d
        },
        SnapshotDesc {
            height: u32::MAX,
            ..d
        },
        SnapshotDesc {
            stride: d.stride - 4,
            byte_len: u64::from(d.stride - 4) * u64::from(d.height),
            ..d
        },
        SnapshotDesc {
            stride: d.stride + 1,
            byte_len: u64::from(d.stride + 1) * u64::from(d.height),
            ..d
        },
        SnapshotDesc {
            physical_origin: crisp_core::PointI32 { x: i32::MAX, y: 0 },
            ..d
        },
        SnapshotDesc {
            id: SnapshotId(0),
            ..d
        },
        SnapshotDesc {
            generation: Generation(0),
            ..d
        },
        SnapshotDesc {
            handle_slot: 1,
            ..d
        },
        SnapshotDesc {
            byte_len: d.byte_len + 1,
            ..d
        },
    ] {
        assert!(Snapshot::create(bad, |_| panic!("allocated invalid snapshot")).is_err());
        let body = postcard::to_stdvec(&bad).unwrap();
        let mut bytes = Envelope {
            version: VERSION,
            kind: 4,
            request_id: 1,
            session_id: 1,
            payload_len: body.len() as u32,
        }
        .encode()
        .to_vec();
        bytes.extend(body);
        assert!(Frame::read(&bytes[..]).is_err());
    }
    assert!(postcard::from_bytes::<crisp_core::Rational>(&[1, 0]).is_err());
}

#[test]
fn reject_stale_generations_and_out_of_order_acknowledgements() {
    let mut d = probe::descriptor(Generation(10));
    d.height = 1;
    d.byte_len = d.stride.into();
    let mut leases = Leases::default();
    let snapshot = |desc| Snapshot::create(desc, |buf| buf.fill(4)).unwrap();
    leases.issue(snapshot(d)).unwrap();
    assert_eq!(leases.request_id(d.key()), Some(d.generation.0));
    assert_eq!(leases.mapped_snapshot(d.key(), d.generation.0), None);
    assert!(leases.issue(snapshot(d)).is_err());
    assert!(leases.release(d.key()).is_err());
    assert!(
        leases
            .mapped(LeaseKey {
                generation: Generation(9),
                ..d.key()
            })
            .is_err()
    );
    leases.mapped(d.key()).unwrap();
    assert_eq!(leases.mapped_snapshot(d.key(), d.generation.0), Some(d));
    assert_eq!(leases.mapped_snapshot(d.key(), 42), None);
    assert!(leases.mapped(d.key()).is_err());
    leases.release(d.key()).unwrap();
    assert_eq!(leases.mapped_snapshot(d.key(), d.generation.0), None);
    assert_eq!(leases.request_id(d.key()), None);
    assert!(leases.release(d.key()).is_err());
    assert_eq!(leases.count(), 0);
    assert!(leases.issue(snapshot(d)).is_err());
    let stale = d.key();
    d.generation = Generation(11);
    leases.issue_for(42, snapshot(d)).unwrap();
    leases.mapped(d.key()).unwrap();
    assert_eq!(leases.mapped_snapshot(stale, 42), None);
    assert_eq!(leases.mapped_snapshot(d.key(), 42), Some(d));
    assert_eq!(leases.request_id(stale), None);
    assert_eq!(leases.request_id(d.key()), Some(42));
    let mut second = d;
    second.generation = Generation(12);
    second.id = SnapshotId(d.id.0 + 1);
    leases.issue_for(42, snapshot(second)).unwrap();
    assert_eq!(leases.request_id(second.key()), Some(42));
    leases.mapped(second.key()).unwrap();
    leases.release(second.key()).unwrap();
    assert_eq!(leases.request_id(d.key()), Some(42));
    let mut seen = Generations::default();
    seen.accept(&d).unwrap();
    assert!(seen.accept(&d).is_err());
    d.generation = Generation(8);
    assert!(seen.accept(&d).is_err());
}

#[test]
fn probe_rejects_corruption_in_an_interior_pixel() {
    let desc = probe::descriptor(Generation(5));
    Snapshot::create(desc, |pixels| {
        probe::paint(desc.generation, pixels);
        probe::verify(&desc, pixels).unwrap();
        pixels[1234 * desc.stride as usize + 1024] ^= 1;
        assert!(probe::verify(&desc, pixels).is_err());
    })
    .unwrap();
}
