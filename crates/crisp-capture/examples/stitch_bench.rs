//! Run with `cargo run --release -p crisp-capture --example stitch_bench`.
//! On macOS the harness times the standalone workload with /usr/bin/time -l
//! so the compiler, Cargo and measurement harness are outside the sample.
#![forbid(unsafe_code)]

use crisp_capture::{BgraFrame, Chrome, ScrollStitcher, StitchUpdate};
use crisp_core::SizeU32;
use memmap2::MmapMut;
use std::{
    error::Error,
    io::{BufReader, Seek},
    time::{Duration, Instant},
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;
const WIDTH: usize = 5120;
const HEIGHT: usize = 28000;
const TOP: usize = 64;
const BOTTOM: usize = 40;
const BAR: usize = 16;
const PAGE: usize = 1440;
const STRIDE: usize = (WIDTH + BAR) * 4;
const VIEW: SizeU32 = SizeU32 {
    width: (WIDTH + BAR) as u32,
    height: PAGE as u32,
};

type Pixel = [u8; 4];

// Five rows of three ink bits per glyph. Render changing numeric columns and
// variable-length colored spans, with dividers and whitespace between records.
const DIGITS: [[u8; 5]; 10] = [
    [7, 5, 5, 5, 7],
    [2, 6, 2, 2, 7],
    [7, 1, 7, 4, 7],
    [7, 1, 7, 1, 7],
    [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7],
    [7, 4, 7, 5, 7],
    [7, 1, 1, 1, 1],
    [7, 5, 7, 5, 7],
    [7, 5, 7, 1, 7],
];

fn draw_row(y: usize, row: &mut [Pixel]) {
    let section = if y < TOP {
        0
    } else if y >= HEIGHT - BOTTOM {
        2
    } else {
        1
    };
    let (line, scan) = (y / 36, y % 36);
    let background = match section {
        0 => [57, 41, 28, 255],
        2 => [77, 54, 35, 255],
        _ => [251, 248 - (line % 7) as u8, 239 + (line % 5) as u8, 255],
    };
    row.fill(background);
    if scan == 35 {
        row.fill([218, 211, 203, 255]);
        return;
    }
    let ink = if section == 1 {
        [83, 49, 33, 255]
    } else {
        [255; 4]
    };
    if !(8..28).contains(&scan) {
        return;
    }
    for (col, cell) in row.as_chunks_mut::<320>().0.iter_mut().enumerate() {
        let mut value = ((line * 971 + col * 1723) * (col + 27) + 9143) % 1_000_000;
        if (14..22).contains(&scan) {
            cell[155..172 + value % 127].fill([177, 81 + (value % 103) as u8, 54, 255]);
        }
        for digit in (0..6).rev() {
            let mask = DIGITS[value % 10][(scan - 8) / 4];
            value /= 10;
            for bit in 0..3 {
                if mask & (4 >> bit) != 0 {
                    let x = 22 + digit * 17 + bit * 4;
                    cell[x..x + 4].fill(ink);
                }
            }
        }
    }
}

fn render(offset: usize, pixels: &mut [u8]) -> BgraFrame<'_> {
    for (y, row) in pixels.as_chunks_mut::<STRIDE>().0.iter_mut().enumerate() {
        let (row, bar) = row.as_chunks_mut::<4>().0.split_at_mut(WIDTH);
        let canvas_y = if y < TOP {
            y
        } else if y >= PAGE - BOTTOM {
            HEIGHT - PAGE + y
        } else {
            y + offset
        };
        draw_row(canvas_y, row);
        bar.fill([220, 217, 215, 255]);
        if (217..416).contains(&y) {
            bar[3..BAR - 3].fill([135, 129, 120, 255]);
        }
    }
    BgraFrame::new(VIEW, STRIDE, pixels).unwrap()
}

fn verify(s: &mut ScrollStitcher) -> Result {
    let mut expected = vec![0; WIDTH * 4];
    let mut actual = vec![0; WIDTH * 4];
    let mut samples = 0;
    let mut output = tempfile::NamedTempFile::new()?.into_file();
    let started = Instant::now();
    s.write_png(&mut output)?;
    println!(
        "streamed PNG {} bytes in {:.3} s",
        output.metadata()?.len(),
        started.elapsed().as_secs_f64()
    );
    output.rewind()?;
    let mut decoder = png::Decoder::new(BufReader::new(output)).read_info()?;
    assert_eq!(decoder.info().size(), (WIDTH as u32, HEIGHT as u32));
    assert_eq!(decoder.info().color_type, png::ColorType::Rgba);
    assert_eq!(decoder.info().bit_depth, png::BitDepth::Eight);
    for y in 0..HEIGHT {
        draw_row(y, expected.as_chunks_mut::<4>().0);
        if y % 97 == 0
            || [
                TOP - 1,
                TOP,
                HEIGHT / 2,
                HEIGHT - BOTTOM - 1,
                HEIGHT - BOTTOM,
                HEIGHT - 1,
            ]
            .contains(&y)
        {
            s.read_row(y as u32, &mut actual)?;
            assert!(actual == expected, "BGRA mismatch on row {y}");
            samples += 1;
        }
        for pixel in expected.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let decoded = decoder.next_row()?.ok_or("short PNG")?;
        assert!(decoded.data() == expected, "PNG mismatch on row {y}");
    }
    assert!(decoder.next_row()?.is_none());
    decoder.finish()?;
    println!(
        "BGRA samples={samples}, decoded PNG rows={HEIGHT}, verified pixels={}, mismatches=0",
        WIDTH * HEIGHT
    );
    Ok(())
}

fn workload() -> Result {
    let mut pixels = MmapMut::map_anon(STRIDE * PAGE)?;
    let first = render(0, &mut pixels);
    let started = Instant::now();
    let mut stitch = ScrollStitcher::new(first)?;
    let mut times = vec![started.elapsed()];
    let mut offset = 0;
    let mut min_patches = 4;
    while offset < HEIGHT - PAGE {
        let step = [793, 913, 677, 842, 959][(times.len() - 1) % 5].min(HEIGHT - PAGE - offset);
        offset += step;
        let frame = render(offset, &mut pixels);
        let started = Instant::now();
        let update = stitch.push(frame)?;
        times.push(started.elapsed());
        let StitchUpdate::Moved {
            alignment,
            added_rows,
        } = update
        else {
            return Err("unexpected stationary frame".into());
        };
        assert_eq!(alignment.displacement, step as i32);
        assert_eq!(alignment.overlap, (PAGE - TOP - BOTTOM - step) as u32);
        assert_eq!(added_rows, step as u32);
        min_patches = min_patches.min(alignment.verified_patches);
    }
    assert_eq!(
        stitch.chrome(),
        Some(Chrome {
            top: TOP as u32,
            bottom: BOTTOM as u32,
            left: 0,
            right: BAR as u32
        })
    );
    assert_eq!(
        stitch.size(),
        SizeU32 {
            width: WIDTH as u32,
            height: HEIGHT as u32
        }
    );
    println!(
        "{}x{PAGE} BGRA8 -> {WIDTH}x{HEIGHT} ({} bytes raw), {} frames, {} exact shifts, minimum {min_patches}/4 patches",
        VIEW.width,
        WIDTH * HEIGHT * 4,
        times.len(),
        times.len() - 1
    );
    times.sort_unstable();
    let n = times.len();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let median = (ms(times[(n - 1) / 2]) + ms(times[n / 2])) / 2.0;
    println!(
        "stitch incl. first frame, excl. generation: median={median:.3} ms P95={:.3} ms",
        ms(times[(95 * n).div_ceil(100) - 1])
    );
    verify(&mut stitch)
}

#[cfg(target_os = "macos")]
fn main() -> Result {
    use std::process::Command;
    if std::env::args_os().nth(1).as_deref() == Some("--workload".as_ref()) {
        return workload();
    }
    let hardware = Command::new("/usr/sbin/sysctl")
        .args([
            "hw.model",
            "machdep.cpu.brand_string",
            "hw.ncpu",
            "hw.memsize",
        ])
        .output()?;
    print!("{}", std::str::from_utf8(&hardware.stdout)?);
    let report = Command::new("/usr/bin/time")
        .args(["-l"])
        .arg(std::env::current_exe()?)
        .arg("--workload")
        .output()?;
    print!("{}", std::str::from_utf8(&report.stdout)?);
    let stats = std::str::from_utf8(&report.stderr)?;
    eprint!("{stats}");
    if !report.status.success() {
        return Err("stitch workload failed".into());
    }
    // Absolute high-water marks, including the source mapping and PNG decode.
    // This workload is one process with no agent, UI or worker children.
    for field in ["peak memory footprint", "maximum resident set size"] {
        let value = stats
            .lines()
            .find_map(|s| s.strip_suffix(field))
            .ok_or("missing time -l field")?;
        let bytes: u64 = value.trim().parse()?;
        println!("{field} {:.3} MiB / 128 MiB", bytes as f64 / 1048576.0);
        if bytes > 128 * 1024 * 1024 {
            return Err("peak memory budget exceeded".into());
        }
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result {
    eprintln!("Memory gate requires macOS /usr/bin/time -l. Running correctness and latency only.");
    workload()
}
