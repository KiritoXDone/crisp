#![forbid(unsafe_code)]

use crisp_core::{Availability, SizeU32};
use crisp_media::{ExportOptions, FrameSpool, HardwareVideoEncoder, export_mp4};

#[test]
fn hardware_video_capability_and_container() {
    let size = SizeU32 {
        width: 320,
        height: 240,
    };
    let mut spool = FrameSpool::new(size.width, size.height).unwrap();
    for i in 0..12u8 {
        let mut pixels = memmap2::MmapMut::map_anon(320 * 240 * 4).unwrap();
        pixels
            .as_chunks_mut::<4>()
            .0
            .fill([255 - i * 8, i * 20, 8, 255]);
        spool.push(u64::from(i) * 40, &pixels, 320 * 4).unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    for codec in [HardwareVideoEncoder::H264, HardwareVideoEncoder::Hevc] {
        assert_eq!(
            codec.availability(SizeU32::default()),
            Availability::Unsupported
        );
        let path = dir.path().join(format!("{codec:?}.mp4"));
        let capability = codec.availability(size);
        eprintln!("{codec:?} {capability:?}");
        #[cfg(not(all(target_os = "macos", feature = "hardware-mp4")))]
        assert_eq!(capability, Availability::Unsupported);
        if capability == Availability::Unsupported {
            assert!(matches!(
                export_mp4(
                    &mut spool.timeline().unwrap(),
                    &path,
                    codec,
                    ExportOptions::default()
                ),
                Err(crisp_media::Error::Unsupported)
            ));
            assert!(!path.exists());
            continue;
        }
        assert_eq!(capability, Availability::Available);
        export_mp4(
            &mut spool.timeline().unwrap(),
            &path,
            codec,
            ExportOptions::default(),
        )
        .unwrap();
        let data = std::fs::read(&path).unwrap();
        assert_eq!(&data[4..8], b"ftyp");
        let format = match codec {
            HardwareVideoEncoder::H264 => b"avc1",
            HardwareVideoEncoder::Hevc => b"hvc1",
        };
        for tag in [b"moov", b"mdat", format] {
            assert!(data.windows(4).any(|w| w == tag));
        }
        let sample_table = data.windows(4).position(|w| w == b"stsz").unwrap();
        let count = u32::from_be_bytes(
            data[sample_table + 12..sample_table + 16]
                .try_into()
                .unwrap(),
        );
        assert_eq!(count, spool.frame_count() as u32);
        assert!(
            export_mp4(
                &mut spool.timeline().unwrap(),
                &path,
                codec,
                ExportOptions::default()
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), data);
    }
}
