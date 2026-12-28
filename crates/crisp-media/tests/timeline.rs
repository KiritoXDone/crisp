#![forbid(unsafe_code)]

use crisp_media::{FrameSpool, TrimRange};

#[test]
fn long_recording_random_seek_sequential_read_and_resume() {
    let mut spool = FrameSpool::new(32, 16).unwrap();
    // Small changes to a noisy keyframe should still compress well as deltas.
    let mut noise = 17u32;
    let mut source = [0; 32 * 16 * 4];
    for byte in &mut source {
        noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
        *byte = (noise >> 24) as u8;
    }
    let frame = |i: u64| {
        let mut pixels = source;
        pixels[..8].copy_from_slice(&i.to_le_bytes());
        pixels
    };
    for i in 0..1000 {
        spool.push(i * 16, &frame(i), 128).unwrap();
    }
    assert_eq!(spool.frame_count(), 1000);
    assert_eq!(spool.duration_ms(), 16000);
    assert!(spool.storage_bytes() < 1000 * source.len() as u64 / 8);
    assert!(spool.frame_info(0).unwrap().keyframe);
    assert!(!spool.frame_info(1).unwrap().keyframe);
    for i in [999, 0, 500, 90, 91, 29, 31, 30, 1] {
        let result = spool.read(i).unwrap();
        assert_eq!(result.timestamp_ms, i * 16);
        assert_eq!(result.bgra, frame(i));
        result.bgra.fill(255);
    }
    spool.push(16000, &frame(1000), 128).unwrap();
    let mut seen = 0;
    spool
        .timeline()
        .unwrap()
        .for_each(|result| {
            assert_eq!(result.bgra, frame(seen));
            assert_eq!(result.duration_ms, 16);
            seen += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(seen, 1001);
}

#[test]
fn trim_keeps_only_starts_in_range_and_clips_last_delay() {
    let mut spool = FrameSpool::new(2, 2).unwrap();
    for i in [10, 50, 70, 120, 200] {
        let mut buf = [i; 19];
        buf[8..11].fill(0xff);
        spool.push(u64::from(i), &buf, 11).unwrap();
    }
    spool.set_end_ms(219).unwrap();
    assert_eq!(spool.duration_ms(), 209);
    let bytes = spool.storage_bytes();
    let mut clip = spool
        .trim(TrimRange {
            start_ms: 49,
            end_ms: 173,
        })
        .unwrap();
    assert_eq!(clip.frame_count(), 3);
    assert_eq!(clip.duration_ms(), 123);
    for (index, ts, duration) in [(0, 0, 20), (2, 70, 53), (1, 20, 50)] {
        let frame = clip.read(index).unwrap();
        assert_eq!(frame.timestamp_ms, ts);
        assert_eq!(frame.duration_ms, duration);
        assert_eq!(frame.source_timestamp_ms, ts + 50);
        assert_eq!(frame.bgra, [(ts + 50) as u8; 16]);
    }
    assert!(clip.read(3).is_err());
    assert_eq!(spool.storage_bytes(), bytes);
    let mut exact = spool
        .trim(TrimRange {
            start_ms: 70,
            end_ms: 120,
        })
        .unwrap();
    assert_eq!(exact.frame_count(), 1);
    assert_eq!(exact.read(0).unwrap().duration_ms, 50);
    assert_eq!(spool.read(4).unwrap().duration_ms, 19);
}

#[test]
fn invalid_input_is_rejected_without_advancing_recording() {
    assert!(FrameSpool::new(0, 5).is_err());
    assert!(FrameSpool::new(u32::MAX, u32::MAX).is_err());
    let mut spool = FrameSpool::new(2, 2).unwrap();
    assert!(spool.timeline().is_err());
    assert!(spool.set_end_ms(10).is_err());
    assert!(spool.push(0, &[0; 15], 8).is_err());
    assert!(spool.push(0, &[0; 16], 7).is_err());
    spool.push(10, &[1; 16], 8).unwrap();
    for time in [9, 10, u64::MAX] {
        assert!(spool.push(time, &[0; 16], 8).is_err());
    }
    assert!(spool.set_end_ms(10).is_err());
    for (start_ms, end_ms) in [(0, 10), (10, 10), (20, 10), (20, 30)] {
        assert!(spool.trim(TrimRange { start_ms, end_ms }).is_err());
    }
    assert_eq!(spool.frame_count(), 1);
    assert_eq!(spool.duration_ms(), 100);
    assert!(spool.read(1).is_err());
    assert_eq!(spool.read(0).unwrap().bgra, [1; 16]);
}
