#![forbid(unsafe_code)]

use crisp_core::{Availability, SizeU32};
use crisp_media::{
    AudioFormat, AudioSamples, Error, ExportOptions, FrameSpool, HardwareMp4Stream,
    HardwareVideoEncoder, TrimRange, export_mp4,
};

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
        #[cfg(not(all(
            any(target_os = "macos", target_os = "windows"),
            feature = "hardware-mp4"
        )))]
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
            &mut spool
                .trim(TrimRange {
                    start_ms: 80,
                    end_ms: 390,
                })
                .unwrap(),
            &path,
            codec,
            ExportOptions::default(),
        )
        .unwrap();
        let data = std::fs::read(&path).unwrap();
        assert_eq!(&data[4..8], b"ftyp");
        assert!(data.windows(4).any(|tag| match codec {
            HardwareVideoEncoder::H264 => tag == b"avc1",
            HardwareVideoEncoder::Hevc => tag == b"hvc1" || tag == b"hev1",
        }));
        for tag in [b"moov", b"mdat"] {
            assert!(data.windows(4).any(|w| w == tag));
        }
        let sample_table = data.windows(4).position(|w| w == b"stsz").unwrap();
        let count = u32::from_be_bytes(
            data[sample_table + 12..sample_table + 16]
                .try_into()
                .unwrap(),
        );
        assert_eq!(count, 8);
        inspect(&path, codec, 8, false);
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

// Optional independent container check on machines with FFmpeg installed.
fn inspect(path: &std::path::Path, codec: HardwareVideoEncoder, frames: usize, audio: bool) {
    let Some(ffprobe) = std::env::var_os("CRISP_TEST_FFPROBE") else {
        return;
    };
    let output = std::process::Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_name,sample_rate,channels,duration,nb_frames",
            "-of",
            "compact",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tracks = String::from_utf8(output.stdout).unwrap();
    eprintln!("{tracks}");
    let video = match codec {
        HardwareVideoEncoder::H264 => "codec_name=h264",
        HardwareVideoEncoder::Hevc => "codec_name=hevc",
    };
    assert!(
        tracks
            .lines()
            .any(|line| line.contains(video) && line.contains(&format!("nb_frames={frames}")))
    );
    assert_eq!(tracks.contains("codec_name=aac"), audio);
    if audio {
        assert!(tracks.contains("sample_rate=48000"));
        assert!(tracks.contains("channels=2"));
    }
}

const SIZE: SizeU32 = SizeU32 {
    width: 320,
    height: 240,
};

#[test]
fn stream_rejects_invalid_geometry_clock_and_cancelled_output() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("discard.mp4");
    let codec = HardwareVideoEncoder::H264;
    for (size, audio) in [
        (SizeU32 { width: 319, ..SIZE }, None),
        (
            SIZE,
            Some(AudioFormat {
                sample_rate: 48000,
                channels: 0,
            }),
        ),
    ] {
        assert!(matches!(
            HardwareMp4Stream::new(&path, size, codec, audio),
            Err(Error::Unsupported)
        ));
    }
    let result = HardwareMp4Stream::new(&path, SIZE, codec, None);
    if codec.availability(SIZE) == Availability::Unsupported {
        assert!(matches!(result, Err(Error::Unsupported)));
    } else {
        let mut stream = result.unwrap();
        assert!(matches!(
            stream.push_video(0, &[0; 8], 1280),
            Err(Error::Geometry)
        ));
        let image = memmap2::MmapMut::map_anon(320 * 240 * 4).unwrap();
        stream.push_video(0, &image, 1280).unwrap();
        assert!(matches!(
            stream.push_video(0, &image, 1280),
            Err(Error::Timeline)
        ));
        assert!(matches!(
            stream.push_audio(AudioSamples {
                start_frame: 0,
                interleaved: &[0]
            }),
            Err(Error::Unsupported)
        ));
        stream.cancel();
        let mut stream = HardwareMp4Stream::new(&path, SIZE, codec, None).unwrap();
        stream.push_video(0, &image, 1280).unwrap();
        assert!(matches!(stream.finish(0), Err(Error::Timeline)));
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[cfg(all(target_os = "macos", feature = "hardware-mp4"))]
#[test]
fn stream_padded_bgra_with_stereo_aac() {
    let dir = tempfile::tempdir().unwrap();
    let format = AudioFormat {
        sample_rate: 48000,
        channels: 2,
    };
    let stride = SIZE.width * 4 + 16;
    // No padding after the last row.
    let mut frame = memmap2::MmapMut::map_anon((stride * SIZE.height - 16) as usize).unwrap();
    let pcm = [123i16; 1920 * 2];
    for codec in [HardwareVideoEncoder::H264, HardwareVideoEncoder::Hevc] {
        if codec.availability(SIZE) != Availability::Available {
            continue;
        }
        let path = dir.path().join(format!("live-{codec:?}.mp4"));
        let mut stream = HardwareMp4Stream::new(&path, SIZE, codec, Some(format)).unwrap();
        for i in 0..12 {
            frame.as_chunks_mut::<4>().0.fill([0, i * 15, 200, 255]);
            stream
                .push_video(u64::from(i) * 40, &frame, stride)
                .unwrap();
            let samples = AudioSamples {
                start_frame: u64::from(i) * 1920,
                interleaved: &pcm,
            };
            if i == 0 {
                assert!(matches!(
                    stream.push_audio(AudioSamples {
                        start_frame: 0,
                        interleaved: &[0]
                    }),
                    Err(Error::Timeline)
                ));
            }
            stream.push_audio(samples).unwrap();
            assert!(matches!(stream.push_audio(samples), Err(Error::Timeline)));
        }
        assert!(!path.exists());
        stream.finish(480).unwrap();
        let data = std::fs::read(&path).unwrap();
        for tag in [b"mp4a", b"soun", b"vide", b"mdat"] {
            assert!(data.windows(4).any(|w| w == tag));
        }
        inspect(&path, codec, 12, true);
    }
}

#[test]
fn stream_video_preserves_top_down_rows_and_destination_created_during_recording() {
    let codec = HardwareVideoEncoder::H264;
    if codec.availability(SIZE) != Availability::Available {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("top-down.mp4");
    let stride = 320 * 4 + 32;
    let mut frame = memmap2::MmapMut::map_anon(stride * 240 - 32).unwrap();
    for (y, line) in frame.chunks_mut(stride).enumerate() {
        line[..320 * 4].as_chunks_mut::<4>().0.fill(if y < 120 {
            [0, 0, 255, 255]
        } else {
            [255, 0, 0, 255]
        });
    }
    let record = || {
        let mut stream = HardwareMp4Stream::new(&path, SIZE, codec, None).unwrap();
        for t in [0, 31, 90] {
            stream.push_video(t, &frame, stride as u32).unwrap();
        }
        stream
    };
    let race = record();
    std::fs::write(&path, b"keep").unwrap();
    assert!(race.finish(120).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"keep");
    std::fs::remove_file(&path).unwrap();
    record().finish(120).unwrap();
    inspect(&path, codec, 3, false);
    if let Some(ffmpeg) = std::env::var_os("CRISP_TEST_FFMPEG") {
        let decoded = std::process::Command::new(ffmpeg)
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args([
                "-frames:v",
                "1",
                "-vf",
                "scale=2:2:flags=area",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "-",
            ])
            .output()
            .unwrap();
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        assert_eq!(decoded.stdout.len(), 12);
        let rgb = decoded.stdout;
        assert!(rgb[0] > 200 && rgb[2] < 50, "top row {rgb:?}");
        assert!(rgb[6] < 50 && rgb[8] > 200, "bottom row {rgb:?}");
    }
}
