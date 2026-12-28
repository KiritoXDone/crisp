# Crisp release measurements

Measured 2026-12-29T02:24:03+08:00 on Apple M5 Pro (Mac17,9, arm64, 15 logical CPUs, 24 GiB). macOS 27.3 (26C62), rustc 1.101.0 (4fe83d837 2026-12-22).

Run `python3 -B -u benchmarks/suite.py` from the repository root on macOS. The suite builds the locked release binary with vision and media, thin LTO, size optimization and stripping, verifies the ad hoc signature, and runs the probes sequentially. It prints JSON and Markdown and writes this report and `target/release/benchmarks.json`. No screen or clipboard permission is needed.

## Locked macOS budgets

| Measurement | Result | Limit | Outcome |
| --- | ---: | ---: | --- |
| Stripped core | 7,341,168 bytes | ≤ 8 MiB | Pass |
| Signed app, sum of file lengths | 7,301,773 bytes | — | — |
| Cold agent · footprint / RSS | 2.2816 MiB / 8.2344 MiB | ≤ 12 MiB | Pass |
| Warm agent + UI · footprint / RSS | 4.5945 MiB / 16.4062 MiB | ≤ 28 MiB | Pass |
| After 100 captures and 60 s · footprint / RSS | 2.3754 MiB / 6.9844 MiB | ≤ 16 MiB | Pass |
| Footprint growth | 0.0938 MiB | ≤ 4 MiB | Pass |
| 5K handoff P95 | 3.358375 ms | ≤ 8 ms | Pass |
| 5K verified release P95 | 6.812375 ms | — | — |
| 5K CPU frame P95 at 60 Hz | 1.315875 ms · 0 misses | ≤ 12 ms and ≤ 1% misses | Pass |
| 5K CPU frame P95 at 120 Hz | 1.315875 ms · 0 misses | ≤ 6 ms and ≤ 1% misses | Pass |
| Ordinary drag full redraws | 0 | 0 | Pass |
| Frames matching full-render oracle | 123/123 | All | Pass |
| 100k search · worst warm query P95 | 8.6511 ms | ≤ 25 ms | Pass |
| 100k search · worst cold query P95 | 7.9346 ms | ≤ 25 ms | Pass |
| 5120 × 28000 stitch · peak footprint / RSS | 58.4223 MiB / 59.0156 MiB | ≤ 128 MiB incremental | Pass |
| Stitch alignment | 32 exact shifts · 0 pixel errors | 0 errors | Pass |
| Stitch per-frame P95 | 4.011 ms | — | — |
| 1080p media · peak footprint / RSS | 25.0941 MiB / 25.7188 MiB | — | — |
| Live 5K SDR peak | — | ≤ 320 MiB | Unmeasured |
| Warm hotkey to visible selection P95 | — | ≤ 65 ms | Unmeasured |
| Cold hotkey to visible selection P95 | — | ≤ 180 ms | Unmeasured |
| First capture with cold OS caches | — | ≤ 600 ms | Unmeasured |
| Search input to first visible results P95 | — | ≤ 50 ms | Unmeasured |

The first three memory rows sum the entire live Crisp process tree using `footprint` (phys_footprint) and `ps` (RSS). Limits apply to footprint. The harness checks the expected PIDs, uses `vmmap` for corroboration and includes capture one. Agent/UI file descriptors after captures 1 and 100 were (7, 4) -> (7, 4).

Handoff times cover allocation through read-only mapping and boundary checks on synthetic 5120 × 2880 BGRA. Release includes full byte verification. The offscreen render probe rotates three buffers and checks every pixel, including the three initial frames. These probes leave live acquisition peak, visible hotkey latency, first visible search results, cold OS caches, focus, permissions and display color unmeasured.

The stitch and media probes use `/usr/bin/time -l` on each standalone workload. Each workload is a single process with no agent or UI. Peak footprint includes the stitcher's baseline, providing a conservative bound on incremental memory. Peak RSS and footprint can occur at different times. A dash in the limit column indicates no locked limit.

## Search over 100,000 events

Each P95 covers 31 samples returning up to 50 hits. Cold means a reopened SQLite connection. The OS page cache is uncontrolled.

| Query | Warm P95 (ms) | Cold P95 (ms) |
| --- | ---: | ---: |
| CJK-1 图 | 7.2177 | 6.4549 |
| CJK-2 截图 | 7.2006 | 5.7710 |
| CJK-2 微信 | 6.4027 | 5.7787 |
| CJK-long 微信截图 | 7.0703 | 6.5198 |
| mixed 微信截图 OCR | 7.9944 | 6.8718 |
| word clipboard | 6.9017 | 5.5293 |
| prefix ScreenCap | 6.5478 | 5.6779 |
| identifier phys_footprint | 6.5555 | 5.4537 |
| path /Users/demo/Documents | 7.4013 | 7.6313 |
| substring CaptureKit | 8.6511 | 7.9346 |
| Japanese スクリーン | 7.7451 | 6.7123 |
| Korean 화면 | 5.9659 | 5.3948 |
| OCR Invoice | 6.1465 | 5.5230 |

## 5K document rendering

| CPU operation | P95 (ms) |
| --- | ---: |
| dirty ellipse tile (full) | 0.2432 |
| 4px diagonal selection drag + 2px border | 0.3245 |
| blur r8 + mosaic 19 tile (Preview) | 0.5470 |
| blur r8 + mosaic 19 tile (Full) | 1.9544 |
| 5K secure flatten + OCR scrub + thumbnail | 6.6697 |
| 5K secure export incl. thumbnail + streamed PNG to sink | 199.0978 |

## 120 synthetic 1080p frames

The timeline drops three frames from each end. Both exports include live ink and a cursor highlight.

| Stage | Frames | Seconds | fps | File bytes |
| --- | ---: | ---: | ---: | ---: |
| Generate + LZ4 spool | 120 | 0.434 | 276.3 | 4,062,149 |
| APNG | 114 | 1.790 | 63.7 | 21,940,810 |
| GIF | 114 | 2.648 | 43.0 | 1,138,102 |

## Memory counters in bytes

| Scope | phys_footprint | RSS |
| --- | ---: | ---: |
| cold | 2,392,472 | 8,634,368 |
| warm | 4,817,712 | 17,203,200 |
| cooled | 2,490,776 | 7,323,648 |
| stitch peak | 61,260,184 | 61,882,368 |
| media peak | 26,313,064 | 26,968,064 |

## Architecture references

Only Crisp ran in this suite. The other entries reproduce project estimates from [the architecture guide](../docs/ARCHITECTURE.md#1-competitive-landscape--design-thesis). Operating systems, build versions, units and accounting differ. No head-to-head ranking follows.

| Product | Scope | Reference |
| --- | --- | --- |
| Crisp | macOS, Windows and Linux architecture with 5K tiled rendering, CJK FTS5, secure redaction, smart terminal paste, permission-scoped MCP and optional Tailscale/LAN sync | Measured macOS cold headless tree (agent only), 2.2816 MiB / 8.2344 MiB footprint / RSS |
| [SnowAir 轻雪 (CM-idea/SnowAir)](https://github.com/CM-idea/SnowAir#readme) | Windows-only C++ Lite edition, demo whiteboard, PDF/PPT merge and optional SnowAir Rack | Project estimates of ~5 MB for a single executable and ~5 MB idle RAM (~10 MB with Rack) |
| SnowShot | Documented Tauri and WebView estimate | ~150–400 MiB RAM |
| Ditto | Documented Windows MFC implementation | No comparable numeric baseline |
| MSnip | Documented macOS launch and post-use estimates | 15 MB at launch, 51–62 MB after use |
