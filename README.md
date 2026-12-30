<p align="center">
  <img src="./release/linux/crisp.svg" alt="Crisp" width="128" />
</p>

<h1 align="center">Crisp</h1>

<p align="center">
  A lighter, faster, native screenshot and clipboard manager.
</p>

<p align="center">
  English | <a href="./README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="https://kiritoxdone.github.io/crisp/"><img alt="Website" src="https://img.shields.io/badge/Website-Crisp-black" /></a>
  <a href="./LICENSE"><img alt="License" src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue" /></a>
  <a href="https://github.com/DEEIX-AI/cpui"><img alt="Built with CPUI" src="https://img.shields.io/badge/Built%20with-CPUI-6e40c9" /></a>
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-b7410e" />
  <img alt="Platforms" src="https://img.shields.io/badge/Platforms-macOS%20%7C%20Linux%20%7C%20Windows-555" />
</p>

## Overview

Crisp is a cross-platform screenshot and clipboard manager built with Rust and [CPUI](https://github.com/DEEIX-AI/cpui), a pure CPU-rendered immediate-mode UI toolkit with zero GPU context and zero WebView.

**Crisp** stands for **C**PUI · **R**ust · **I**nstant · **S**nip & **P**aste.

One stripped executable (`≤ 8 MiB`) runs the resident agent, disposable interactive UI, CLI, MCP adapter, and short-lived workers. When you close a capture or window, the UI process exits after a short warm window and returns memory cleanly to the operating system.

| Measure | Result |
| --- | ---: |
| Stripped release binary (macOS / Windows / Linux, with `sync`) | 5.85 / 7.05 / 7.82 MiB |
| Cold idle memory (`agent`, whole process tree) | 2.25 MiB |
| Warm idle memory (`agent + ui`, 25 s TTL) | 4.58 MiB |
| After 100 captures + 60 s cooldown | 2.36 MiB (+0.11 MiB) |
| Full-display (`5120 × 2880`) shared-memory handoff (P95) | 3.16 ms |
| Interactive 120 Hz selection drag (CPU frame P95) | 0.75 ms (0 misses) |
| 100,000-event hybrid CJK + OCR search (P95) | 7.67 ms |

Measured on macOS (Apple M5 Pro); see [docs/BENCHMARKS.md](docs/BENCHMARKS.md) for Linux ARM64 VM results and full methodology, and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for invariants.

## Features

| Area | Capabilities |
| --- | --- |
| Capture | Region, window, monitor, all-display, and delayed capture over read-only shared memory (`ScreenCaptureKit`, X11 MIT-SHM / wlroots layer-shell, Win32/DXGI); reopen any of the last 256 captures via `recall` |
| Annotation | Non-destructive vector markup (arrows, shapes, freehand ink, highlighter, CJK IME text, step counters, blur/mosaic, crop, backdrops, watermarks), `Shift` 1:1 / 15° snapping, and `HEX` / `RGB` / `HSL` / `OKLCH` color picker |
| Redaction | Local PII detection and irreversible **Secure Redaction** that flattens covered pixels, scrubs original OCR text, and regenerates thumbnails on export |
| Floating Pins | Frameless hover-reveal image, text, and temporary file pins with zoom, opacity, click-through, `Alt` pixel eyedropper, drag-out, and named workspaces |
| Clipboard | Ditto-grade multi-format history (SQLite WAL + BLAKE3 blobs across macOS, Windows, Wayland `data-control`, and X11), hybrid CJK + OCR search, `Cmd/Ctrl+1..9` instant paste, folders, tags, snippets, paste queue, and local rules |
| Smart Paste | Ownership-aware terminal path projection with zero global keylogging: terminals receive a private 24 h temp PNG path alongside images, while chat apps and browsers strictly receive images only |
| Privacy | Honors local history exclusions, cloud/sync exclusions, concealed/transient pasteboard markers, and optional `--vault` encryption (`ChaCha20-Poly1305`) |
| Vision & Translate | Offline native OCR with bounding boxes, QR/barcodes, table-to-Markdown, LaTeX/SVG math, and code-preserving screen/text translation (offline Apple Translation / Bergamot / glossary, plus opt-in HTTP providers) |
| Studio & Media | Disk-backed bidirectional scrolling stitch (`≤ 128 MiB` RAM), live-ink recording with lossless LZ4 timeline trim (GIF / APNG / WebP / optional hardware MP4), Top Staging Shelf thumbnails, Collage, split, PDF, and batch PNG export |
| Interface | Winc-inspired two-pane Clipboard History, streamlined capture capsule with Settings toggles, four built-in themes (**Night Flight**, **Daylight**, **Rice Paper**, **Distant Hills**), and English / Simplified Chinese UI |
| MCP & Sync | Permission-scoped stdio MCP server (`capture`, `history`, and `ocr` granted per session) and opt-in encrypted LAN-first clipboard sync with automatic Tailscale failover |

The **Clipboard History** window uses a Winc floating two-pane layout: a visual-first feed (`46×34` thumbnails, date grouping, and a unified `Groups` popover for folders, tags, snippets, and paste queue) paired with a content-first preview card whose inline text operations are strictly manual and never mutate stored entries.

The **capture toolbar** defaults to 8 core annotation tools and 6 core actions with zero overflow duplication; all 13 annotation tools and extended actions can be toggled individually in Settings.

## Platforms

| Platform | Requirements | Package |
| --- | --- | --- |
| macOS | macOS 14 or later, Apple silicon | Disk image (`.dmg`), portable `.tar.gz`, Homebrew |
| Linux | x86_64 or ARM64, glibc 2.35+ (Ubuntu 22.04 LTS+), X11 or Wayland | `.deb`, `.rpm`, AppImage, `.tar.gz` |
| Windows | Windows 10 / 11, x86_64 or ARM64 | Installer (`.exe`), portable ZIP, winget, Scoop |

Download releases and checksums from [GitHub Releases](https://github.com/KiritoXDone/crisp/releases), or see the [website](https://kiritoxdone.github.io/crisp/) and [CHANGELOG.md](CHANGELOG.md). Platform packaging guides live in [`release/macos`](release/macos/README.md), [`release/linux`](release/linux/README.md), and [`release/windows`](release/windows/README.md).

On macOS, double-click `Crisp.app` to run the resident agent in the menu bar with global shortcuts (**Cmd+Option+A** region capture, **Cmd+Option+S** display capture, **Cmd+Option+V** clipboard history). Opening the app again brings up Clipboard History.

On Linux, the AppImage includes `libsqlite3.so.0` and opens the Crisp window when launched from the desktop. Run the AppImage with `agent` to start the resident service for capture and clipboard history.

## Command Line

```sh
crisp agent                               # start headless resident agent (add --tray for menu bar)
crisp capture --live                      # interactive region capture (--mode monitor|all|delay-ms N)
crisp recall                              # reopen latest stored capture in the editor (recall 1 for previous)
crisp history                             # open Clipboard History
crisp clip search 截图 --limit 10          # hybrid CJK + OCR history search
crisp clip paste 42                       # restore native formats to clipboard (--plain for plain text)
crisp pin input.png                       # open floating pin (--text "..." or --file report.pdf)
crisp ocr input.png                       # offline OCR, barcodes, PII, and table extraction (JSON)
crisp translate --live                    # drag over screen text for live code-preserving translation
crisp status                              # inspect live agent/UI PIDs, leases, and last handoff timing
crisp shutdown                            # stop the agent and all children cleanly
```

Running `crisp` with no arguments starts the agent or activates the existing instance. For data isolation, `--vault`, clipboard rules, shelf/collage/PDF, MCP, offline translation packs, scrolling/recording, and encrypted sync commands, see the full [CLI Reference](docs/CLI.md).

## Building from Source

Crisp builds with Rust 1.89 or newer (`edition = "2024"`). On macOS, default `vision` builds also require Swift and a macOS 26+ SDK.

```sh
cargo build --release
./target/release/crisp agent
```

Default features include `vision` and `media`. Pass `--features sync` for encrypted LAN / Tailscale clipboard sync, `--features hardware-mp4` for macOS hardware H.264/HEVC MP4 export, or `--no-default-features` for the minimal core build.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
node --test tools/vscode/extension.test.js
python3 -B -u tools/benchmarks/suite.py
```

Crisp splits responsibilities across a thin native resident `agent`, a disposable pure-CPU `ui` process (`CPUI` + `winit`), and on-demand `vision` / `media` / `sync` workers. Scoped upstreamable renderer patches live in [`patches/`](patches/README.md).

The workspace is split into crates by responsibility:

| Crate | Responsibility |
| --- | --- |
| `crisp-core` | IDs, formats, geometry, privacy policies, lifecycle config, and `Availability` |
| `crisp-ipc` | Versioned `postcard` framing, private sockets/pipes, and read-only shared-memory leases |
| `crisp-platform` | OS traits and native backends for macOS, Windows, X11, and Wayland |
| `crisp-history` | SQLite WAL storage, BLAKE3 blobs, hybrid CJK FTS5 search, retention, and `ChaCha20-Poly1305` vault |
| `crisp-clipboard` | Multi-format clipboard engine, ownership tokens, privacy rules, and smart terminal projection |
| `crisp-capture` | Capture sessions, ranked window detection, and disk-backed scrolling stitcher |
| `crisp-document` | Non-destructive `AnnotationDocument`, `256×256` BGRA tile LRU, and secure redaction export |
| `crisp-ui` | Pure CPU-rendered CPUI host, overlays, pins, two-pane history, shelf, collage, and settings |
| `crisp-vision` | Native OCR, QR/barcode, PII detection, table-to-Markdown, LaTeX math, and translation adapters |
| `crisp-media` | Live recording, live ink, LZ4 spool with lossless trim, GIF/APNG/WebP, and optional hardware MP4 |
| `crisp-sync` | Opt-in paired-device encrypted LAN / Tailscale clipboard exchange (`--features sync`) |
| `crisp` | Single multi-call executable dispatching `agent`, `ui`, `worker`, CLI, and MCP modes |

## Links

- [Website](https://kiritoxdone.github.io/crisp/)
- [CLI Reference](docs/CLI.md)
- [Architecture](docs/ARCHITECTURE.md)
- [Benchmarks](docs/BENCHMARKS.md)
- [CPUI](https://github.com/DEEIX-AI/cpui)
- [Winc](https://github.com/DEEIX-AI/Winc)
- [Rust](https://www.rust-lang.org)

## License

Crisp is licensed under the [GNU General Public License, version 3](LICENSE) or (at your option) any later version (`GPL-3.0-or-later`).
