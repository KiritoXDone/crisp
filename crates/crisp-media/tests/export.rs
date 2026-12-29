#![forbid(unsafe_code)]

use crisp_core::PointI32;
use crisp_media::{
    CursorHighlight, Error, ExportOptions, FrameSpool, InkStroke, InkTool, LiveInkCanvas,
    Persistence, TrimRange, export_apng, export_gif, export_webp,
};
use std::io::{self, Cursor, Write};

const W: u32 = 21;
const H: u32 = 13;
const SIZE: usize = (W * H * 4) as usize;
const RANGE: TrimRange = TrimRange {
    start_ms: 200,
    end_ms: 331,
};
const TIMES: [u64; 3] = [200, 233, 301];
const DELAYS: [u32; 3] = [33, 68, 30];

fn pixels(ms: u64, alpha: bool) -> Vec<u8> {
    let mut rgba = Vec::new();
    for i in 0..W * H {
        let a = if alpha {
            (i as u8).wrapping_add(ms as u8)
        } else {
            255
        };
        rgba.extend([i as u8 % 5, ms as u8, 200 - (i % 17) as u8, a]);
    }
    rgba
}

fn recording(alpha: bool) -> FrameSpool {
    let mut spool = FrameSpool::new(W, H).unwrap();
    for ms in [170, 200, 233, 301, 400] {
        let mut bgra = pixels(ms, alpha);
        for pixel in bgra.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        spool.push(ms, &bgra, W * 4).unwrap();
    }
    spool
}

fn contains(bytes: &[u8], chunk: &[u8; 4]) -> bool {
    bytes.windows(4).any(|w| w == chunk)
}

#[test]
fn gif89a_exact_small_palette_and_rounded_boundaries() {
    let mut spool = recording(false);
    let mut output = Vec::new();
    export_gif(
        &mut spool.trim(RANGE).unwrap(),
        &mut output,
        ExportOptions::default(),
    )
    .unwrap();
    assert_eq!(&output[..6], b"GIF89a");
    assert_eq!(output.last(), Some(&0x3b));
    let mut decoder = gif::DecodeOptions::new();
    decoder.set_color_output(gif::ColorOutput::RGBA);
    let mut reader = decoder.read_info(Cursor::new(&output)).unwrap();
    for (ms, delay) in TIMES.into_iter().zip([3, 7, 3]) {
        let frame = reader.read_next_frame().unwrap().unwrap();
        assert_eq!(frame.delay, delay);
        assert_eq!(frame.buffer.as_ref(), pixels(ms, false));
    }
    assert!(reader.read_next_frame().unwrap().is_none());
}

#[test]
fn gif_quantizes_more_than_256_colors_and_carries_rounding() {
    let mut spool = FrameSpool::new(32, 32).unwrap();
    let bgra: Vec<_> = (0..1024)
        .flat_map(|i| [(i % 32 * 8) as u8, (i / 32 * 8) as u8, 24, 255])
        .collect();
    for t in [0, 33, 66] {
        spool.push(t, &bgra, 128).unwrap();
    }
    let mut output = Vec::new();
    export_gif(
        &mut spool.timeline().unwrap(),
        &mut output,
        ExportOptions::default(),
    )
    .unwrap();
    let mut decoder = gif::Decoder::new(&*output).unwrap();
    {
        let frame = decoder.read_next_frame().unwrap().unwrap();
        assert_eq!(frame.delay, 10);
        assert_eq!(frame.palette.as_ref().unwrap().len(), 256 * 3);
        assert_eq!(frame.buffer.len(), 1024);
    }
    assert!(decoder.read_next_frame().unwrap().is_none());
}

#[test]
fn apng_lossless_rgba_and_exact_timing() {
    let mut spool = recording(true);
    let mut output = Vec::new();
    export_apng(
        &mut spool.trim(RANGE).unwrap(),
        &mut output,
        ExportOptions::default(),
    )
    .unwrap();
    for chunk in [b"acTL", b"fcTL", b"IDAT", b"fdAT", b"IEND"] {
        assert!(contains(&output, chunk));
    }
    let mut reader = png::Decoder::new(Cursor::new(output)).read_info().unwrap();
    assert_eq!(reader.info().animation_control.unwrap().num_frames, 3);
    let mut rgba = [0; SIZE];
    for (ms, delay) in TIMES.into_iter().zip(DELAYS) {
        reader.next_frame(&mut rgba).unwrap();
        let ctl = reader.info().frame_control.unwrap();
        assert_eq!(
            u32::from(ctl.delay_num) * 1000,
            u32::from(ctl.delay_den) * delay
        );
        assert_eq!(ctl.blend_op, png::BlendOp::Source);
        assert_eq!(rgba.as_slice(), pixels(ms, true));
    }
    reader.finish().unwrap();
}

#[test]
fn webp_lossless_rgba_riff_length_padding_and_exact_timing() {
    let mut spool = recording(true);
    let mut output = Cursor::new(vec![42; 7]);
    output.set_position(7);
    export_webp(
        &mut spool.trim(RANGE).unwrap(),
        &mut output,
        ExportOptions::default(),
    )
    .unwrap();
    assert_eq!(output.position(), output.get_ref().len() as u64);
    let data = &output.get_ref()[7..];
    assert_eq!(&data[..4], b"RIFF");
    assert_eq!(&data[8..16], b"WEBPVP8X");
    assert_eq!(
        u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize + 8,
        data.len()
    );
    assert!(contains(data, b"ANIM"));
    assert!(contains(data, b"ANMF"));
    assert!(contains(data, b"VP8L"));
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(data)).unwrap();
    assert!(decoder.is_animated());
    assert_eq!(decoder.num_frames(), 3);
    let mut rgba = [0; SIZE];
    for (ms, delay) in TIMES.into_iter().zip(DELAYS) {
        assert_eq!(decoder.read_frame(&mut rgba).unwrap(), delay);
        assert_eq!(rgba.as_slice(), pixels(ms, true));
    }
}

#[test]
fn trimmed_overlays_use_capture_clock_and_replay_without_changing_source() {
    let mut spool = recording(false);
    let mut ink = LiveInkCanvas::new();
    ink.push(InkStroke {
        tool: InkTool::Pen(vec![PointI32 { x: 0, y: 0 }]),
        timestamp_ms: 200,
        persistence: Persistence::Fade { duration_ms: 30 },
        color_bgra: [5, 15, 255, 255],
        width: 4,
    })
    .unwrap();
    let cursor = |ms| {
        (ms == 233).then_some(CursorHighlight {
            center: PointI32 { x: 0, y: 0 },
            radius: 3,
            color_bgra: [255, 0, 0, 255],
        })
    };
    let options = ExportOptions {
        ink: Some(&ink),
        cursor: Some(&cursor),
    };
    let mut clip = spool.trim(RANGE).unwrap();
    for _ in 0..2 {
        let mut output = Vec::new();
        export_apng(&mut clip, &mut output, options).unwrap();
        let mut decoder = png::Decoder::new(Cursor::new(output)).read_info().unwrap();
        let mut rgba = [0; SIZE];
        for expected in [[255, 15, 5, 255], [0, 0, 255, 255], [0, 45, 200, 255]] {
            decoder.next_frame(&mut rgba).unwrap();
            assert_eq!(rgba[..4], expected);
        }
    }
    assert_eq!(ink.len(), 1);
    assert_eq!(spool.read(1).unwrap().bgra[..4], [200, 200, 0, 255]);
}

#[test]
fn invalid_limits_and_output_failures_are_reported() {
    struct Fail;
    impl Write for Fail {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("full disk"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut spool = recording(false);
    let opts = ExportOptions::default();
    let mut clip = spool.timeline().unwrap();
    assert!(export_gif(&mut clip, Fail, opts).is_err());
    assert!(export_apng(&mut clip, Fail, opts).is_err());
    let mut spool = FrameSpool::new(1, 1).unwrap();
    spool.push(0, &[0; 4], 4).unwrap();
    spool.set_end_ms(16_777_217).unwrap();
    let mut clip = spool.timeline().unwrap();
    assert!(matches!(
        export_gif(&mut clip, io::sink(), opts),
        Err(Error::FormatLimit)
    ));
    assert!(matches!(
        export_apng(&mut clip, io::sink(), opts),
        Err(Error::FormatLimit)
    ));
    assert!(matches!(
        export_webp(&mut clip, Cursor::new(Vec::new()), opts),
        Err(Error::FormatLimit)
    ));
}

#[test]
fn gif_transparency_never_hides_opaque_black_or_quantized_pixels() {
    for count in [2, 256, 320] {
        let mut spool = FrameSpool::new(count, 1).unwrap();
        let mut pixels: Vec<u8> = (0..count)
            .flat_map(|i| [i as u8, (i / 256) as u8, 0, 255])
            .collect();
        pixels[(count as usize - 1) * 4..].fill(0);
        spool.push(0, &pixels, count * 4).unwrap();
        let mut output = Vec::new();
        export_gif(
            &mut spool.timeline().unwrap(),
            &mut output,
            ExportOptions::default(),
        )
        .unwrap();
        let mut decoder = gif::DecodeOptions::new();
        decoder.set_color_output(gif::ColorOutput::RGBA);
        let mut reader = decoder.read_info(Cursor::new(&output)).unwrap();
        let frame = reader.read_next_frame().unwrap().unwrap();
        for (i, pixel) in frame.buffer.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(pixel[3], pixels[4 * i + 3]);
            if count <= 256 {
                assert_eq!(pixel[2], pixels[4 * i]);
            }
        }
    }
}

#[test]
fn gif_coalesces_sub_centisecond_frames_on_the_original_clock() {
    for (count, interval, expected_cs) in [(100, 8, 80), (1, 1, 1), (25, 1, 3)] {
        let mut spool = FrameSpool::new(1, 1).unwrap();
        for i in 0..count {
            spool.push(i * interval, &[i as u8, 0, 0, 255], 4).unwrap();
        }
        spool.set_end_ms(count * interval).unwrap();
        let mut bytes = Vec::new();
        export_gif(
            &mut spool.timeline().unwrap(),
            &mut bytes,
            ExportOptions::default(),
        )
        .unwrap();
        let mut decoder = gif::Decoder::new(bytes.as_slice()).unwrap();
        let mut duration = 0;
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            assert_eq!(frame.delay, 1);
            duration += frame.delay;
        }
        assert_eq!(duration, expected_cs);
    }
}

#[test]
fn webp_rejects_oversize_frames_before_writing_or_rendering() {
    let (w, h) = (4096, 2049);
    let mut spool = FrameSpool::new(w, h).unwrap();
    let pixels = memmap2::MmapMut::map_anon((w * h * 4) as usize).unwrap();
    spool.push(0, &pixels, w * 4).unwrap();
    let mut output = Cursor::new(Vec::new());
    let options = ExportOptions {
        cursor: Some(&|_| panic!("unexpected frame render")),
        ..Default::default()
    };
    assert!(matches!(
        export_webp(&mut spool.timeline().unwrap(), &mut output, options),
        Err(Error::FormatLimit)
    ));
    assert!(output.into_inner().is_empty());
}

fn play_gif(bytes: &[u8], expected: &[(&[u8], u16)]) -> Vec<gif::Frame<'static>> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut reader = options.read_info(bytes).unwrap();
    let width = reader.width() as usize;
    let mut canvas = vec![0; width * reader.height() as usize * 4];
    let mut frames = Vec::new();
    while let Some(frame) = reader.read_next_frame().unwrap() {
        frames.push(frame.clone());
    }
    assert_eq!(frames.len(), expected.len());
    for _ in 0..2 {
        for (frame, &(rgba, delay)) in frames.iter().zip(expected) {
            assert_eq!(frame.delay, delay);
            let start = frame.top as usize * width + frame.left as usize;
            for (i, pixel) in frame.buffer.as_chunks::<4>().0.iter().enumerate() {
                if pixel[3] != 0 {
                    let dst = start + i / frame.width as usize * width + i % frame.width as usize;
                    canvas[4 * dst..4 * dst + 4].copy_from_slice(pixel);
                }
            }
            assert_eq!(canvas, rgba);
            match frame.dispose {
                gif::DisposalMethod::Keep => {}
                gif::DisposalMethod::Background => {
                    assert_eq!(start, 0);
                    assert_eq!(frame.buffer.len(), canvas.len());
                    canvas.fill(0);
                }
                _ => panic!("unexpected disposal"),
            }
        }
    }
    frames
}

fn gif_bytes(spool: &mut FrameSpool, options: ExportOptions<'_>) -> Vec<u8> {
    let mut bytes = Vec::new();
    export_gif(&mut spool.timeline().unwrap(), &mut bytes, options).unwrap();
    bytes
}

#[test]
fn gif_crops_masks_and_coalesces_after_rendering_cursor() {
    let mut spool = FrameSpool::new(W, H).unwrap();
    for t in [0, 20, 40, 60, 80] {
        spool.push(t, &[255; SIZE], W * 4).unwrap();
    }
    let cursor = |t| {
        Some(CursorHighlight {
            center: PointI32 {
                x: if t < 40 { 4 } else { 16 },
                y: 6,
            },
            radius: 2,
            color_bgra: [20, 100, 220, 255],
        })
    };
    let options = ExportOptions {
        cursor: Some(&cursor),
        ..Default::default()
    };
    let mut reference = Vec::new();
    export_apng(&mut spool.timeline().unwrap(), &mut reference, options).unwrap();
    let mut decoder = png::Decoder::new(Cursor::new(reference))
        .read_info()
        .unwrap();
    let mut rgba = [[0; SIZE]; 5];
    for image in &mut rgba {
        decoder.next_frame(image).unwrap();
    }
    let frames = play_gif(
        &gif_bytes(&mut spool, options),
        &[(&rgba[0], 4), (&rgba[2], 6)],
    );
    let delta = &frames[1];
    assert_eq!(
        (delta.left, delta.top, delta.width, delta.height),
        (2, 4, 17, 5)
    );
    assert!(delta.transparent.is_some());
    assert_eq!(delta.buffer[8 * 4 + 3], 0);
    assert!(
        frames
            .iter()
            .all(|f| f.dispose == gif::DisposalMethod::Keep)
    );
}

#[test]
fn gif_clears_before_alpha_loss_including_at_loop_boundary() {
    let blank = [0; 24];
    let mut first = blank;
    first[0..4].fill(255);
    let mut second = first;
    second[20..24].fill(255);
    let mut third = second;
    third[4..8].fill(255);
    let mut spool = FrameSpool::new(3, 2).unwrap();
    for (i, pixels) in [blank, first, second, third, first, second]
        .iter()
        .enumerate()
    {
        spool.push(i as u64 * 10, pixels, 12).unwrap();
    }
    let frames = play_gif(
        &gif_bytes(&mut spool, Default::default()),
        &[
            (&blank, 1),
            (&first, 1),
            (&second, 1),
            (&third, 1),
            (&first, 1),
            (&second, 1),
        ],
    );
    let delta = &frames[2];
    assert_eq!(
        (delta.left, delta.top, delta.width, delta.height),
        (2, 1, 1, 1)
    );
    for i in [3, 5] {
        assert_eq!(frames[i].dispose, gif::DisposalMethod::Background);
    }
    assert_eq!(frames[4].buffer.len(), blank.len());
}

#[test]
fn gif_quantized_delta_reserves_transparency_even_for_opaque_black() {
    let count = 320;
    let mut spool = FrameSpool::new(count, 1).unwrap();
    let mut pixels = vec![255; count as usize * 4];
    spool.push(0, &pixels, count * 4).unwrap();
    for (i, color) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if i != 17 {
            *color = [i as u8, (i / 256) as u8, 0, 255];
        }
    }
    spool.push(20, &pixels, count * 4).unwrap();
    let bytes = gif_bytes(&mut spool, Default::default());
    let mut decoder = gif::Decoder::new(bytes.as_slice()).unwrap();
    decoder.read_next_frame().unwrap().unwrap();
    let delta = decoder.read_next_frame().unwrap().unwrap();
    assert_eq!(delta.transparent, Some(255));
    for (i, &index) in delta.buffer.iter().enumerate() {
        assert_eq!(index == 255, i == 17);
    }
}

#[test]
fn gif_single_short_still_and_long_identical_runs_preserve_time() {
    for (times, end, delays) in [
        (&[0][..], 1, &[1][..]),
        (&[0, 1, 2], 3, &[1]),
        (&[0, 400_000], 800_000, &[u16::MAX, 14_465]),
    ] {
        let mut spool = FrameSpool::new(1, 1).unwrap();
        for &time in times {
            spool.push(time, &[5, 3, 1, 255], 4).unwrap();
        }
        spool.set_end_ms(end).unwrap();
        let expected: Vec<_> = delays
            .iter()
            .map(|&delay| (&[1, 3, 5, 255][..], delay))
            .collect();
        play_gif(&gif_bytes(&mut spool, Default::default()), &expected);
    }
}
