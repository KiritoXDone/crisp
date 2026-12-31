#!/usr/bin/env python3
"""Build the default core and reproduce Crisp's macOS release measurements."""
from datetime import datetime
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
RELEASE = ROOT / "target/release"
MIB = 1024 ** 2
ENV = dict(os.environ, CARGO_TARGET_DIR=str(ROOT / "target"))
ENV["PATH"] = str(Path.home() / ".cargo/bin") + os.pathsep + ENV["PATH"]
for key in list(ENV):
    if key.startswith("CRISP_"):
        ENV.pop(key)


def run(*args):
    print("+", *args, file=sys.stderr, flush=True)
    result = subprocess.run(args, cwd=ROOT, env=ENV, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if result.returncode:
        print(result.stdout, file=sys.stderr)
        raise SystemExit(result.returncode)
    return result.stdout.strip()


def extract(text, pattern, convert=float):
    match = re.search(pattern, text, re.M)
    if not match:
        raise ValueError(f"missing {pattern!r} in {text!r}")
    return convert(match[1])


def peak(text):
    return {key: extract(text, rf"^\s*(\d+)\s+{label}$", int)
            for key, label in [("footprint_bytes", "peak memory footprint"),
                               ("rss_bytes", "maximum resident set size")]}


def descriptor_counts(handoff):
    match = re.search(r"^agent/UI open FDs after 1 and 100 captures: "
                      r"\((\d+), (\d+)\) -> \((\d+), (\d+)\)$", handoff, re.M)
    if not match:
        raise ValueError("missing agent/UI descriptor counts")
    counts = tuple(map(int, match.groups()))
    if min(counts) == 0:
        raise ValueError("invalid agent/UI descriptor counts")
    return {"first": counts[:2], "final": counts[2:]}


def collect():
    if sys.platform != "darwin":
        raise SystemExit("The signed bundle and footprint probes require macOS.")
    started = datetime.now().astimezone().isoformat(timespec="seconds")
    host = {k: run("sysctl", "-n", k) for k in
            ("hw.model", "machdep.cpu.brand_string", "hw.ncpu", "hw.memsize")}
    host.update(macOS=run("sw_vers", "-productVersion"), build=run("sw_vers", "-buildVersion"),
                arch=platform.machine(), rustc=run("rustc", "--version"))
    run("cargo", "build", "-p", "crisp", "--locked", "--release", "--bin", "crisp")
    run("env", "CRISP_RELEASE_FEATURES=", "release/macos/build_app.sh")
    app = RELEASE / "Crisp.app"
    run("codesign", "--verify", "--deep", "--strict", app)
    core = (RELEASE / "crisp").stat().st_size
    bundle = sum(p.stat().st_size for p in app.rglob("*") if p.is_file())
    run("cargo", "build", "--locked", "--workspace", "--release", "--examples")
    handoff = run(sys.executable, "-B", "-u", "tools/benchmarks/handoff.py", "--runs", "100", "--cooldown")
    tree = {}
    for label in ("cold", "warm", "cooled"):
        line = extract(handoff, rf"^({label} tree .*?)$", str)
        tree[label] = {"footprint_bytes": extract(line, r"phys_footprint=(\d+)", int),
                       "rss_bytes": 1024 * extract(line, r"RSS=(\d+)", int)}
    growth = tree["cooled"]["footprint_bytes"] - tree["cold"]["footprint_bytes"]
    mapped = extract(handoff, r"^allocation to mapped n=100 .*p95=([\d.]+)")
    released = extract(handoff, r"^allocation to fully verified and released n=100 .*p95=([\d.]+)")
    fds = descriptor_counts(handoff)
    examples = RELEASE / "examples"
    frames = run(examples / "spike345")
    render = {k: extract(frames, rf"\b{k}=(\d+)", int) for k in
              ("initial_full", "frames", "full", "equivalent", "misses_120", "misses_60")}
    if render["frames"] != 120 or render["initial_full"] != 3 or "5120x2880 buffers=3 " not in frames:
        raise ValueError(frames)
    render["p95_ms"] = extract(frames, r"p95=([\d.]+)ms")
    history = run(examples / "history_bench")
    search = {mode: {query: float(ms) for query, ms in re.findall(
        rf"^{mode} (.+?) median=[\d.]+ms p95=([\d.]+)ms", history, re.M)}
        for mode in ("warm", "cold")}
    if (len(search["cold"]) < 13 or search["cold"].keys() != search["warm"].keys()
            or "events=100000 " not in history or "n=31/query" not in history):
        raise ValueError(history)
    doc = run(examples / "document_bench")
    document = {k: float(ms) for k, ms in re.findall(
        r"^(.+?), n=\d+, median=[\d.]+ ms, p95=([\d.]+) ms", doc, re.M)}
    if len(document) < 6 or not any("secure flatten" in name for name in document):
        raise ValueError(doc)
    stitch = run(examples / "stitch_bench")
    scroll = dict(peak(stitch), p95_ms=extract(stitch, r"P95=([\d.]+) ms"),
                  shifts=extract(stitch, r"(\d+) exact shifts", int),
                  mismatches=extract(stitch, r"mismatches=(\d+)", int),
                  pixels=extract(stitch, r"verified pixels=(\d+)", int))
    media = run(examples / "media_bench")
    rates = {k: {"frames": int(n), "seconds": float(s), "fps": float(fps), "bytes": int(size)}
             for k, n, s, fps, size in re.findall(
                 r"^(.+?): (\d+) frames in ([\d.]+) s, ([\d.]+) fps, (\d+) bytes on disk", media, re.M)}
    if {k: v["frames"] for k, v in rates.items()} != {"Generate + LZ4 spool": 120, "GIF": 114, "APNG": 114}:
        raise ValueError(media)
    return dict(started=started, host=host, profile="release, default features, stripped",
                core_bytes=core, app_bytes=bundle, tree=tree, growth_bytes=growth,
                handoff_p95_ms=mapped, release_p95_ms=released, descriptors=fds,
                spike345=render, search_p95_ms=search, document_p95_ms=document,
                stitch=scroll, media=dict(peak(media), stages=rates))


def report(data):
    host, render, tree = data["host"], data["spike345"], data["tree"]
    media, scroll = data["media"], data["stitch"]
    search = data["search_p95_ms"]
    lines = [
        "# Crisp release measurements", "",
        f"Measured {data['started']} on {host['machdep.cpu.brand_string']} ({host['hw.model']}, "
        f"{host['arch']}, {host['hw.ncpu']} logical CPUs, {int(host['hw.memsize']) // 2**30} GiB). "
        f"macOS {host['macOS']} ({host['build']}), {host['rustc']}.",
        "", "Run `python3 -B -u tools/benchmarks/suite.py` from the repository root on macOS. "
        "The suite builds the locked release binary with vision and media, full LTO, "
        "size optimization and stripping, verifies the ad hoc signature, and runs the probes "
        "sequentially. It prints JSON and Markdown and writes this report and "
        "`target/release/benchmarks.json`. No screen or clipboard permission is needed.",
        "", "## Locked macOS budgets", "",
        "| Measurement | Result | Limit | Outcome |", "| --- | ---: | ---: | --- |"
    ]
    failures = []

    def row(name, value, limit=None, passed=None):
        if passed is False:
            failures.append(name)
        lines.append(f"| {name} | {value} | {limit or '—'} | "
                     f"{'—' if passed is None else 'Pass' if passed else 'Fail'} |")

    def mib(n):
        return f"{n / MIB:.4f} MiB"

    def memory(p):
        return f"{mib(p['footprint_bytes'])} / {mib(p['rss_bytes'])}"

    row("Stripped core", f"{data['core_bytes']:,} bytes", "≤ 8 MiB", data["core_bytes"] <= 8*MIB)
    row("Signed app, sum of file lengths", f"{data['app_bytes']:,} bytes")
    for label, description, limit in [("cold", "Cold agent", 12), ("warm", "Warm agent + UI", 28),
                                       ("cooled", "After 100 captures and 60 s", 16)]:
        row(description + " · footprint / RSS", memory(tree[label]), f"≤ {limit} MiB",
            tree[label]["footprint_bytes"] <= limit*MIB)
    row("Footprint growth", mib(data["growth_bytes"]), "≤ 4 MiB", data["growth_bytes"] <= 4*MIB)
    first, final = data["descriptors"]["first"], data["descriptors"]["final"]
    row("Agent/UI open FDs (capture 1 → 100)", f"{first} → {final}", "No growth per process",
        all(after <= before for before, after in zip(first, final)))
    row("5K handoff P95", f"{data['handoff_p95_ms']:.6f} ms", "≤ 8 ms", data["handoff_p95_ms"] <= 8)
    row("5K verified release P95", f"{data['release_p95_ms']:.6f} ms")
    for hz, limit in [(60, 12), (120, 6)]:
        misses = render[f"misses_{hz}"]
        row(f"5K CPU frame P95 at {hz} Hz", f"{render['p95_ms']:.6f} ms · {misses} misses",
            f"≤ {limit} ms and ≤ 1% misses", render["p95_ms"] <= limit and misses * 100 <= render["frames"])
    row("Ordinary drag full redraws", render["full"], "0", render["full"] == 0)
    total = render["frames"] + render["initial_full"]
    row("Frames matching full-render oracle", f"{render['equivalent']}/{total}", "All",
        render["equivalent"] == total)
    for mode in ("warm", "cold"):
        worst = max(search[mode].values())
        row(f"100k search · worst {mode} query P95", f"{worst:.4f} ms", "≤ 25 ms", worst <= 25)
    row("5120 × 28000 stitch · peak footprint / RSS", memory(scroll), "≤ 128 MiB incremental",
        scroll["footprint_bytes"] <= 128*MIB)
    row("Stitch alignment", f"{scroll['shifts']} exact shifts · {scroll['mismatches']} pixel errors",
        "0 errors", scroll["mismatches"] == 0 and scroll["pixels"] == 5120*28000)
    row("Stitch per-frame P95", f"{scroll['p95_ms']:.3f} ms")
    row("1080p media · peak footprint / RSS", memory(media))
    for label, limit in [
        ("Live 5K SDR peak", "320 MiB"),
        ("Warm hotkey to visible selection P95", "65 ms"),
        ("Cold hotkey to visible selection P95", "180 ms"),
        ("First capture with cold OS caches", "600 ms"),
        ("Search input to first visible results P95", "50 ms"),
    ]:
        lines.append(f"| {label} | — | ≤ {limit} | Unmeasured |")
    lines += [
        "", "The first three memory rows sum the entire live Crisp process tree using "
        "`footprint` (phys_footprint) and `ps` (RSS). Limits apply to footprint. "
        "The harness checks the expected PIDs, uses `vmmap` for corroboration and includes "
        "capture one. File descriptor counts must stabilize before comparison.",
        "", "Handoff times cover allocation through read-only mapping and boundary checks on "
        "synthetic 5120 × 2880 BGRA. Release includes full byte verification. The offscreen "
        "render probe rotates three buffers and checks every pixel, including the three initial "
        "frames. These probes leave live acquisition peak, visible hotkey latency, first "
        "visible search results, cold OS caches, focus, permissions and display color unmeasured.",
        "", "The stitch and media probes use `/usr/bin/time -l` on each standalone workload. "
        "Each workload is a single process with no agent or UI. Peak footprint includes the "
        "stitcher's baseline, providing a conservative bound on incremental memory. Peak RSS "
        "and footprint can occur at different times. A dash in the limit column indicates no locked limit.",
        "", "## Search over 100,000 events", "",
        "Each P95 covers 31 samples of the first 50 hits, including list previews, OCR matches and "
        "the live event count. Timings exclude IPC. Cold means a reopened SQLite connection. "
        "The OS page cache is uncontrolled.", "",
        "| Query | Warm P95 (ms) | Cold P95 (ms) |", "| --- | ---: | ---: |"
    ]
    for query in search["warm"]:
        lines.append(f"| {query} | {search['warm'][query]:.4f} | {search['cold'][query]:.4f} |")
    lines += ["", "## 5K document rendering", "", "| CPU operation | P95 (ms) |", "| --- | ---: |"]
    for name, ms in data["document_p95_ms"].items():
        lines.append(f"| {name} | {ms:.4f} |")
    lines += ["", "## 120 synthetic 1080p frames", "",
              "The timeline drops three frames from each end. Both exports include live ink and a cursor highlight.",
              "", "| Stage | Frames | Seconds | fps | File bytes |", "| --- | ---: | ---: | ---: | ---: |"]
    for label, m in media["stages"].items():
        lines.append(f"| {label} | {m['frames']} | {m['seconds']:.3f} | {m['fps']:.1f} | {m['bytes']:,} |")
    lines += ["", "## Memory counters in bytes", "",
              "| Scope | phys_footprint | RSS |", "| --- | ---: | ---: |"]
    for label, sample in [*tree.items(), ("stitch peak", scroll), ("media peak", media)]:
        lines.append(f"| {label} | {sample['footprint_bytes']:,} | {sample['rss_bytes']:,} |")
    lines += ["", "## Architecture references", "",
              "Only Crisp ran in this suite. The other entries reproduce project estimates from "
              "[the architecture guide](ARCHITECTURE.md#1-competitive-landscape--design-thesis). "
              "Operating systems, build versions, units and accounting differ. No head-to-head ranking follows.",
              "", "| Product | Scope | Reference |", "| --- | --- | --- |",
              "| Crisp | macOS, Windows and Linux architecture with 5K tiled rendering, CJK FTS5, "
              "secure redaction, smart terminal paste, permission-scoped MCP and optional Tailscale/LAN sync "
              f"| Measured macOS cold headless tree (agent only), {memory(tree['cold'])} footprint / RSS |",
              "| [SnowAir 轻雪 (CM-idea/SnowAir)](https://github.com/CM-idea/SnowAir#readme) "
              "| Windows-only C++ Lite edition, demo whiteboard, PDF/PPT merge and optional SnowAir Rack "
              "| Project estimates of ~5 MB for a single executable and ~5 MB idle RAM (~10 MB with Rack) |",
              "| SnowShot | Documented Tauri and WebView estimate | ~150–400 MiB RAM |",
              "| Ditto | Documented Windows MFC implementation | No comparable numeric baseline |",
              "| MSnip | Documented macOS launch and post-use estimates | 15 MB at launch, 51–62 MB after use |"]
    return "\n".join(lines) + "\n", failures


MACOS_START = "<!-- MACOS_BENCHMARK_START -->"
MACOS_END = "<!-- MACOS_BENCHMARK_END -->"


def update_report(path, markdown):
    # Preserve everything outside the generated macOS section byte for byte.
    original = path.read_bytes()
    start, end = MACOS_START.encode(), MACOS_END.encode()
    if original.count(start) != 1 or original.count(end) != 1 or original.index(start) > original.index(end):
        raise ValueError(f"missing, duplicate or reversed macOS markers in {path}")
    prefix, _, rest = original.partition(start)
    _, _, suffix = rest.partition(end)
    path.write_bytes(prefix + start + b"\n\n" + markdown.rstrip().encode() + b"\n\n" + end + suffix)


if __name__ == "__main__":
    results = collect()
    markdown, failed = report(results)
    results["failed_limits"] = failed
    summary = json.dumps(results, ensure_ascii=False, indent=2)
    print(summary, markdown, sep="\n\n")
    (RELEASE / "benchmarks.json").write_text(summary + "\n", encoding="utf-8")
    update_report(ROOT / "docs/BENCHMARKS.md", markdown)
    if failed:
        raise SystemExit(f"Budget failures: {failed}")
