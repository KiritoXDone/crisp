//! cargo run --release -p crisp-media --example media_bench
//! Time only the single-process workload, excluding Cargo and the compiler.
#![forbid(unsafe_code)]

use std::time::Instant;

use crisp_core::PointI32;
use crisp_media::{
    CursorHighlight, ExportOptions, FrameSpool, InkStroke, InkTool, LiveInkCanvas, Persistence,
    TrimRange, export_apng, export_gif,
};
use memmap2::MmapMut;

type Result = std::result::Result<(), Box<dyn std::error::Error>>;
const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const FRAMES: u64 = 120;
const STEP: u64 = 33;
const BYTES: usize = (WIDTH * HEIGHT * 4) as usize;

fn report(label: &str, start: Instant, frames: u64, bytes: u64) {
    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "{label}: {frames} frames in {elapsed:.3} s, {:.1} fps, {bytes} bytes on disk",
        frames as f64 / elapsed
    );
}

fn workload() -> Result {
    let raw = FRAMES * BYTES as u64;
    println!(
        "Synthetic {WIDTH}x{HEIGHT} BGRA8, {raw} bytes ({:.2} MiB) raw",
        raw as f64 / 1048576.0
    );
    let mut spool = FrameSpool::new(WIDTH, HEIGHT)?;
    let mut pixels = MmapMut::map_anon(BYTES)?;
    let start = Instant::now();
    // Scrolling rows, a moving progress bar and a sidebar.
    for i in 0..FRAMES {
        for (y, row) in pixels
            .as_chunks_mut::<{ WIDTH as usize * 4 }>()
            .0
            .iter_mut()
            .enumerate()
        {
            let row = row.as_chunks_mut::<4>().0;
            let offset = y + 3 * i as usize;
            row[..260].fill([60, 48, 37, 255]);
            row[260..].fill([245, 240, 234, 255]);
            if offset % 56 < 22 {
                let line = offset / 56;
                row[290..480 + (line * 137) % 1230].fill([97, 65, 28, 255]);
            }
            if y < 10 {
                row[..16 * (i as usize + 1)].fill([164, 198, 49, 255]);
            }
        }
        spool.push(i * STEP, &pixels, WIDTH * 4)?;
    }
    report(
        "Generate + LZ4 spool",
        start,
        spool.frame_count(),
        spool.storage_bytes(),
    );
    drop(pixels);
    let mut ink = LiveInkCanvas::new();
    ink.push(InkStroke {
        tool: InkTool::Arrow(PointI32 { x: 400, y: 200 }, PointI32 { x: 690, y: 350 }),
        timestamp_ms: STEP * 10,
        persistence: Persistence::default(),
        color_bgra: [8, 71, 235, 255],
        width: 6,
    })?;
    let cursor = |ms: u64| {
        Some(CursorHighlight {
            center: PointI32 {
                x: 310 + (ms / 3) as i32,
                y: 460,
            },
            radius: 16,
            color_bgra: [20, 214, 253, 96],
        })
    };
    let options = ExportOptions {
        ink: Some(&ink),
        cursor: Some(&cursor),
    };
    let mut clip = spool.trim(TrimRange {
        start_ms: STEP * 3,
        end_ms: STEP * (FRAMES - 3),
    })?;
    assert_eq!(clip.frame_count(), FRAMES - 6);
    for format in ["APNG", "GIF"] {
        let mut output = tempfile::tempfile()?;
        let start = Instant::now();
        match format {
            "APNG" => export_apng(&mut clip, &mut output, options)?,
            _ => export_gif(&mut clip, &mut output, options)?,
        }
        report(format, start, clip.frame_count(), output.metadata()?.len());
    }
    Ok(())
}

fn main() -> Result {
    #[cfg(target_os = "macos")]
    if std::env::args_os().nth(1).as_deref() != Some("--workload".as_ref()) {
        use std::process::Command;
        Command::new("/usr/sbin/sysctl")
            .args([
                "hw.model",
                "machdep.cpu.brand_string",
                "hw.ncpu",
                "hw.memsize",
            ])
            .status()?;
        let status = Command::new("/usr/bin/time")
            .arg("-l")
            .arg(std::env::current_exe()?)
            .arg("--workload")
            .status()?;
        if !status.success() {
            return Err("timed media workload failed".into());
        }
        return Ok(());
    }
    workload()
}
