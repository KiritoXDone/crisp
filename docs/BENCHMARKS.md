<!-- MACOS_BENCHMARK_START -->

# Crisp release measurements

Measured 2026-12-31T17:55:21+08:00 on Apple M5 Pro (Mac17,9, arm64, 15 logical CPUs, 24 GiB). macOS 27.3 (26C62), rustc 1.101.0 (4fe83d837 2026-12-22).

Run `python3 -B -u tools/benchmarks/suite.py` from the repository root on macOS. The suite builds the locked release binary with vision and media, full LTO, size optimization and stripping, verifies the ad hoc signature, and runs the probes sequentially. It prints JSON and Markdown and writes this report and `target/release/benchmarks.json`. No screen or clipboard permission is needed.

## Locked macOS budgets

| Measurement | Result | Limit | Outcome |
| --- | ---: | ---: | --- |
| Stripped core | 6,522,256 bytes | ≤ 8 MiB | Pass |
| Signed app, sum of file lengths | 7,052,584 bytes | — | — |
| Cold agent · footprint / RSS | 2.2504 MiB / 9.6719 MiB | ≤ 12 MiB | Pass |
| Warm agent + UI · footprint / RSS | 4.5321 MiB / 19.0938 MiB | ≤ 28 MiB | Pass |
| After 100 captures and 60 s · footprint / RSS | 2.3286 MiB / 8.1250 MiB | ≤ 16 MiB | Pass |
| Footprint growth | 0.0781 MiB | ≤ 4 MiB | Pass |
| Agent/UI open FDs (capture 1 → 100) | (7, 4) → (7, 4) | No growth per process | Pass |
| 5K handoff P95 | 3.700834 ms | ≤ 8 ms | Pass |
| 5K verified release P95 | 7.933417 ms | — | — |
| 5K CPU frame P95 at 60 Hz | 0.870458 ms · 0 misses | ≤ 12 ms and ≤ 1% misses | Pass |
| 5K CPU frame P95 at 120 Hz | 0.870458 ms · 0 misses | ≤ 6 ms and ≤ 1% misses | Pass |
| Ordinary drag full redraws | 0 | 0 | Pass |
| Frames matching full-render oracle | 123/123 | All | Pass |
| 100k search · worst warm query P95 | 14.1602 ms | ≤ 25 ms | Pass |
| 100k search · worst cold query P95 | 10.6623 ms | ≤ 25 ms | Pass |
| 5120 × 28000 stitch · peak footprint / RSS | 58.3910 MiB / 58.8906 MiB | ≤ 128 MiB incremental | Pass |
| Stitch alignment | 32 exact shifts · 0 pixel errors | 0 errors | Pass |
| Stitch per-frame P95 | 9.362 ms | — | — |
| 1080p media · peak footprint / RSS | 28.4848 MiB / 29.6562 MiB | — | — |
| Live 5K SDR peak | — | ≤ 320 MiB | Unmeasured |
| Warm hotkey to visible selection P95 | — | ≤ 65 ms | Unmeasured |
| Cold hotkey to visible selection P95 | — | ≤ 180 ms | Unmeasured |
| First capture with cold OS caches | — | ≤ 600 ms | Unmeasured |
| Search input to first visible results P95 | — | ≤ 50 ms | Unmeasured |

The first three memory rows sum the entire live Crisp process tree using `footprint` (phys_footprint) and `ps` (RSS). Limits apply to footprint. The harness checks the expected PIDs, uses `vmmap` for corroboration and includes capture one. File descriptor counts must stabilize before comparison.

Handoff times cover allocation through read-only mapping and boundary checks on synthetic 5120 × 2880 BGRA. Release includes full byte verification. The offscreen render probe rotates three buffers and checks every pixel, including the three initial frames. These probes leave live acquisition peak, visible hotkey latency, first visible search results, cold OS caches, focus, permissions and display color unmeasured.

The stitch and media probes use `/usr/bin/time -l` on each standalone workload. Each workload is a single process with no agent or UI. Peak footprint includes the stitcher's baseline, providing a conservative bound on incremental memory. Peak RSS and footprint can occur at different times. A dash in the limit column indicates no locked limit.

## Search over 100,000 events

Each P95 covers 31 samples of the first 50 hits, including list previews, OCR matches and the live event count. Timings exclude IPC. Cold means a reopened SQLite connection. The OS page cache is uncontrolled.

| Query | Warm P95 (ms) | Cold P95 (ms) |
| --- | ---: | ---: |
| browse (all) | 0.5487 | 0.6718 |
| CJK-1 图 | 13.5337 | 8.9583 |
| CJK-2 截图 | 11.9373 | 7.5023 |
| CJK-2 微信 | 8.0567 | 7.5942 |
| CJK-long 微信截图 | 10.5286 | 8.6624 |
| mixed 微信截图 OCR | 10.9009 | 9.4092 |
| word clipboard | 12.4348 | 7.1543 |
| prefix ScreenCap | 8.7870 | 7.1126 |
| identifier phys_footprint | 8.7930 | 7.2697 |
| path /Users/demo/Documents | 14.1602 | 8.9402 |
| substring CaptureKit | 12.5581 | 10.6623 |
| Japanese スクリーン | 9.6440 | 8.8927 |
| Korean 화면 | 8.9423 | 8.3861 |
| OCR Invoice | 9.6904 | 7.9782 |

## 5K document rendering

| CPU operation | P95 (ms) |
| --- | ---: |
| dirty ellipse tile (full) | 0.2407 |
| 4px diagonal selection drag + 2px border | 0.3837 |
| blur r8 + mosaic 19 tile (Preview) | 0.5795 |
| blur r8 + mosaic 19 tile (Full) | 2.0849 |
| 5K secure flatten + OCR scrub + thumbnail | 7.2768 |
| 5K secure export incl. thumbnail + streamed PNG to sink | 191.4175 |

## 120 synthetic 1080p frames

The timeline drops three frames from each end. Both exports include live ink and a cursor highlight.

| Stage | Frames | Seconds | fps | File bytes |
| --- | ---: | ---: | ---: | ---: |
| Generate + LZ4 spool | 120 | 0.397 | 302.2 | 4,062,149 |
| APNG | 114 | 1.713 | 66.6 | 21,940,810 |
| GIF | 114 | 1.936 | 58.9 | 500,458 |

## Memory counters in bytes

| Scope | phys_footprint | RSS |
| --- | ---: | ---: |
| cold | 2,359,752 | 10,141,696 |
| warm | 4,752,272 | 20,021,248 |
| cooled | 2,441,672 | 8,519,680 |
| stitch peak | 61,227,416 | 61,751,296 |
| media peak | 29,868,440 | 31,096,832 |

## Architecture references

Only Crisp ran in this suite. The other entries reproduce project estimates from [the architecture guide](ARCHITECTURE.md#1-competitive-landscape--design-thesis). Operating systems, build versions, units and accounting differ. No head-to-head ranking follows.

| Product | Scope | Reference |
| --- | --- | --- |
| Crisp | macOS, Windows and Linux architecture with 5K tiled rendering, CJK FTS5, secure redaction, smart terminal paste, permission-scoped MCP and optional Tailscale/LAN sync | Measured macOS cold headless tree (agent only), 2.2504 MiB / 9.6719 MiB footprint / RSS |
| [SnowAir 轻雪 (CM-idea/SnowAir)](https://github.com/CM-idea/SnowAir#readme) | Windows-only C++ Lite edition, demo whiteboard, PDF/PPT merge and optional SnowAir Rack | Project estimates of ~5 MB for a single executable and ~5 MB idle RAM (~10 MB with Rack) |
| SnowShot | Documented Tauri and WebView estimate | ~150–400 MiB RAM |
| Ditto | Documented Windows MFC implementation | No comparable numeric baseline |
| MSnip | Documented macOS launch and post-use estimates | 15 MB at launch, 51–62 MB after use |

<!-- MACOS_BENCHMARK_END -->

## Linux ARM64 VM measurements

Measured 2026-12-29 inside an ephemeral Ubuntu 24.04.5 LTS ARM64 VM (`Linux 6.8.0-155-generic aarch64`, Apple `Virtualization.framework` (`vz`), 8 vCPUs, 6 GiB RAM on the same Apple M5 Pro host, `rustc 1.101.0`, full LTO + `opt-level = "z"` + stripped, default features). The VM and its `lima` cache were destroyed immediately after collecting these measurements.

| Measurement | Result | Linux limit | Outcome |
| --- | ---: | ---: | --- |
| Workspace tests (`--all-features`) | 301 passed, 0 failed | Pass | Pass |
| Stripped core (`aarch64-unknown-linux-gnu`) | 8,159,440 bytes (7.7814 MiB) | ≤ 8 MiB | Pass |
| Cold agent · PSS / USS / RSS | 4.0430 / 3.9688 / 5.4375 MiB | ≤ 16 MiB | Pass |
| Warm agent + UI · PSS / USS / RSS | 5.1055 / 2.1484 / 10.7266 MiB | ≤ 36 MiB | Pass |
| After 100 captures and 60 s · PSS / USS / RSS | 4.4756 / 4.3984 / 5.9297 MiB | ≤ 20 MiB | Pass |
| Post-cooldown growth · PSS / USS | +0.4326 / +0.4297 MiB | ≤ 4 MiB | Pass |
| Agent/UI open FDs (capture 1 → 100) | (8, 4) → (8, 4), 0 leaked leases | 0 leaks | Pass |
| 5K `memfd` handoff P95 (in `vz` VM) | 10.3437 ms (median 9.1268 ms) | ≤ 8 ms (bare metal) | VM overhead* |
| Memory pressure eviction (20 runs) | median 2.071 ms · P95 2.346 ms · max 2.553 ms | ≤ 2,000 ms | Pass |
| Live `Xvfb` 5120 × 2880 X11 MIT-SHM capture (n=25) | median 28.670 ms · P95 29.479 ms · peak RSS 58.125 MiB | — | Pass |
| 5K CPU frame P95 at 60 / 120 Hz (`spike345`) | 0.8107 ms · 0 full redraws · 0 misses · 123/123 exact | ≤ 12 / 6 ms | Pass |
| 100k search · worst warm / cold P95 (`history_bench`) | 5.7619 ms / 6.0592 ms (warm SQLite PSS 2.966 MiB) | ≤ 25 ms | Pass |
| 5K document CPU ops (`document_bench`) | drag 0.406 ms · blur+mosaic 2.009 ms · flatten 11.109 ms | ≤ 12 / 6 ms interactive | Pass |
| 5120 × 28000 stitch (`stitch_bench`) | peak RSS 58.625 MiB · per-frame P95 5.518 ms · 0 errors | ≤ 128 MiB incremental | Pass |
| 120 × 1080p media (`media_bench`) | peak RSS 25.625 MiB · spool 316.8 / APNG 78.3 / GIF 46.0 fps | — | Pass |

\* Whole-process-tree memory on Linux sums `/proc/<pid>/smaps_rollup` (`Pss`, `Uss = Private_Clean + Private_Dirty`, `Rss`). Standalone workload peaks use GNU `/usr/bin/time -v` maximum RSS. On virtualized `vz` guest memory, zero-faulting a fresh 56.25 MiB `memfd` per capture added ~6–7 ms over bare-metal macOS (`3.02 ms` P95); bare-metal Linux and native Wayland compositor / Windows runtime measurements remain open.
