//! cargo run --release -p crisp-history --example history_bench
//! Cold = fresh SQLite connection and statement cache, OS cache uncontrolled.
//! Times include ranking, highlights, list previews and the live event count,
//! excluding connection setup and IPC.
#![forbid(unsafe_code)]

#[path = "../tests/common/mod.rs"]
mod common;

use std::ops::ControlFlow;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use crisp_history::{
    DerivedRepresentation, History, NativeRepresentation, NewEvent, OcrSpan, Origin, Search,
    SearchMode,
};
use rusqlite::{Connection, OpenFlags};

const ROWS: usize = 100_000;
const SAMPLES: usize = 31;
const BUDGET: Duration = Duration::from_millis(25);
const CASES: &[(&str, &str)] = &[
    ("browse", ""),
    ("CJK-1", "图"),
    ("CJK-2", "截图"),
    ("CJK-2", "微信"),
    ("CJK-long", "微信截图"),
    ("mixed", "微信截图 OCR"),
    ("word", "clipboard"),
    ("prefix", "ScreenCap"),
    ("identifier", "phys_footprint"),
    ("path", "/Users/demo/Documents"),
    ("substring", "CaptureKit"),
    ("Japanese", "スクリーン"),
    ("Korean", "화면"),
    ("OCR", "Invoice"),
];

type BenchResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn content(i: usize) -> String {
    let day = i / 10 % 28 + 1;
    let project = ["Crisp", "Atlas", "Portal", "Studio", "Media"][i / 10 % 5];
    match i % 10 {
        0 => format!(
            "Please review the {project} clipboard release notes before the {day} July meeting. Ref #{i}."
        ),
        1 => format!(
            "The {project} release candidate passed {i} checks. See build logs for {day} June."
        ),
        2 => format!("let phys_footprint = snapshot_{i}.resident_bytes().saturating_sub(shared);"),
        3 => format!(
            "import ScreenCaptureKit\n// {project} window {i}\nlet filter = SCContentFilter(desktopIndependentWindow: window)"
        ),
        4 => format!("/Users/demo/Documents/{project}/2026-06-{day:02}/export_{i}.png"),
        5 => match i / 10 % 4 {
            0 => "图".into(),
            1 => "截图".into(),
            2 => "微信".into(),
            _ => format!("请把项目 {project} 的第 {i} 张图片发到工作群。"),
        },
        6 => format!("微信截图 OCR 识别结果，{project} 第 {i} 期会议记录与待办事项"),
        7 => format!("{project} スクリーンショットの保存先と履歴を確認してください。番号 {i}"),
        8 => format!("{project} 화면 캡처 기록을 검색하고 파일을 저장합니다. 문서 {i}"),
        _ => format!("Statement {project} · {i}"),
    }
}

fn region(text: String, y: f64) -> OcrSpan {
    OcrSpan {
        text,
        x: 0.125,
        y,
        w: 0.625,
        h: 0.0625,
        confidence: 0.98,
    }
}

fn entry(i: usize, text: &str) -> NewEvent<'_> {
    let capture = i % 10 == 9;
    let mut event = NewEvent::new(
        1_760_000_000_000 + i as i64 * 18_000,
        if capture {
            Origin::Capture
        } else {
            Origin::Clipboard
        },
    );
    event.source_app.exe = Some(
        match i % 10 {
            2 | 3 => "Code",
            4 => "Finder",
            5 | 6 => "WeChat",
            9 => "Preview",
            _ => "Notes",
        }
        .into(),
    );
    let mut derived = DerivedRepresentation {
        searchable_text: text.into(),
        ..Default::default()
    };
    if capture {
        derived.ocr = vec![
            region(format!("Invoice #{i:06}"), 0.1),
            region(format!("Amount due: USD {}.00", i % 5000), 0.4),
            region(format!("付款日期 2026-06-{:02}", i % 28 + 1), 0.7),
        ];
    } else {
        event.native.push(NativeRepresentation {
            platform: "macos".into(),
            format_name: "public.utf8-plain-text".into(),
            item_order: 0,
            transfer_semantics: "copy".into(),
            payload: text.as_bytes(),
        });
    }
    event.derived.push(derived);
    event
}

fn seed(root: &Path) -> BenchResult {
    let start = Instant::now();
    let mut h = History::open(root)?;
    for base in (0..ROWS).step_by(100) {
        let strings: Vec<_> = (base..base + 100).map(content).collect();
        let events: Vec<_> = strings
            .iter()
            .enumerate()
            .map(|(n, s)| entry(base + n, s))
            .collect();
        let ids = h.insert_batch(&events)?;
        h.record_use(ids[(base / 100) % ids.len()], events[99].timestamp_ms + 1)?;
    }
    drop(h);
    let path = root.join("history.sqlite3");
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (rows, distinct, captures, spans): (usize, usize, usize, usize) = db.query_row(
        "SELECT count(*),count(DISTINCT search_text),
         (SELECT count(*) FROM events WHERE origin='capture'),
         (SELECT count(*) FROM ocr) FROM events",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    assert_eq!((rows, captures, spans), (ROWS, 10_000, 30_000));
    println!(
        "events={rows} distinct={distinct} captures={captures} OCR spans={spans} DB={} bytes (checkpointed), seed={:.3}s",
        path.metadata()?.len(),
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

fn measure(h: &mut History, (class, text): (&str, &str)) -> BenchResult<Duration> {
    let mut request = Search::new(text);
    if class == "substring" {
        request.mode = SearchMode::Substring;
    }
    let start = Instant::now();
    let mut hits = Vec::new();
    h.visit_search(request, |history, hit| {
        let preview = history
            .preview(hit.event_id, History::PREVIEW_CHARS, 256)?
            .unwrap();
        hits.push((hit, preview));
        Ok(ControlFlow::Continue(()))
    })?;
    let total = h.count()?;
    let elapsed = start.elapsed();
    assert_eq!(total, ROWS as u64);
    assert_eq!(hits.len(), 50, "{text}");
    assert!(
        hits.iter()
            .all(|(hit, preview)| { hit.event_id == preview.event_id && !preview.text.is_empty() })
    );
    if class == "OCR" {
        assert!(hits.iter().all(|(hit, _)| hit.origin == Origin::Capture
            && hit.highlights.len() == 1
            && hit.highlights[0].1.text.starts_with("Invoice #")
            && hit.highlights[0].1.y == 0.1));
    }
    Ok(elapsed)
}

fn report(label: &str, times: &mut [Vec<Duration>]) -> bool {
    let mut passed = true;
    for (&(class, text), samples) in CASES.iter().zip(times) {
        let text = if text.is_empty() { "(all)" } else { text };
        samples.sort_unstable();
        let median = samples[SAMPLES / 2];
        let p95 = samples[(SAMPLES * 95).div_ceil(100) - 1];
        passed &= p95 <= BUDGET;
        println!(
            "{label} {class} {text} median={:.4}ms p95={:.4}ms {}",
            median.as_secs_f64() * 1e3,
            p95.as_secs_f64() * 1e3,
            if p95 <= BUDGET { "PASS" } else { "FAIL" }
        );
    }
    passed
}

// No agent, UI or workers. The loader has exited before memory sampling.
// Include the SQLite connection, caches, allocator and Rust result handling.
#[cfg(target_os = "macos")]
fn memory(label: &str) -> BenchResult {
    let pid = std::process::id().to_string();
    let report = Command::new("footprint")
        .args(["-p", &pid, "-f", "bytes", "--noCategories"])
        .output()?;
    let output = std::str::from_utf8(&report.stdout)?;
    let footprint = output
        .lines()
        .find(|s| s.contains("phys_footprint:"))
        .ok_or("missing footprint")?;
    let rss = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()?;
    println!(
        "{label} pid={pid} {} RSS={} KiB",
        footprint.trim(),
        std::str::from_utf8(&rss.stdout)?.trim()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
fn memory(label: &str) -> BenchResult {
    let stats = std::fs::read_to_string("/proc/self/smaps_rollup")?;
    for line in stats
        .lines()
        .filter(|s| s.starts_with("Pss:") || s.starts_with("Rss:"))
    {
        println!("{label} {line}");
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn memory(label: &str) -> BenchResult {
    let query = format!(
        "Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter 'IDProcess={}' | Select-Object WorkingSetPrivate,WorkingSet",
        std::process::id()
    );
    let output = Command::new("powershell")
        .args(["-NoProfile", "-Command", &query])
        .output()?;
    if !output.status.success() {
        return Err("failed to sample process memory".into());
    }
    println!("{label} {}", String::from_utf8(output.stdout)?);
    Ok(())
}

fn main() -> BenchResult {
    if let Some(path) = std::env::var_os("CRISP_HISTORY_BENCH_SEED_DIR") {
        let root = Path::new(&path);
        if root.read_dir()?.next().is_some() {
            return Err("expected empty seed directory".into());
        }
        return seed(root);
    }
    let dir = common::private_tempdir()?;
    let root = dir.path();
    // Isolate import allocations from query memory measurements.
    if !Command::new(std::env::current_exe()?)
        .env("CRISP_HISTORY_BENCH_SEED_DIR", root)
        .status()?
        .success()
    {
        return Err("seed failed".into());
    }
    #[cfg(target_os = "macos")]
    {
        let hardware = Command::new("sysctl")
            .args([
                "hw.model",
                "machdep.cpu.brand_string",
                "hw.ncpu",
                "hw.memsize",
            ])
            .output()?;
        print!("{}", std::str::from_utf8(&hardware.stdout)?);
    }
    println!(
        "SQLite {}, n={SAMPLES}/query, first 50 hits with previews and count, P95 budget 25 ms. Cold SQLite cache, OS cache uncontrolled",
        rusqlite::version()
    );
    memory("before open")?;
    let mut warm = History::open(root)?;
    let limit = warm.cache_limit_kib()?;
    assert!((512..=1024).contains(&limit));
    println!("PRAGMA cache_size=-{limit} KiB");
    memory("open, before searches")?;
    for case in CASES {
        measure(&mut warm, *case)?;
    }
    let mut times = vec![Vec::new(); CASES.len()];
    for _ in 0..SAMPLES {
        for (index, case) in CASES.iter().enumerate() {
            times[index].push(measure(&mut warm, *case)?);
        }
    }
    memory("warm SQLite search")?;
    let warm_pass = report("warm", &mut times);
    drop(warm);
    let mut times = vec![Vec::new(); CASES.len()];
    for _ in 0..SAMPLES {
        for (index, case) in CASES.iter().enumerate() {
            let mut cold = History::open(root)?;
            times[index].push(measure(&mut cold, *case)?);
        }
    }
    if !report("cold", &mut times) || !warm_pass {
        return Err("search P95 exceeded 25 ms".into());
    }
    Ok(())
}
