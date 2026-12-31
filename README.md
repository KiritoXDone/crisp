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
| Stripped macOS executable (default features) | 6.22 MiB |
| Cold idle, agent only (footprint / RSS) | 2.25 / 9.67 MiB |
| Warm idle, agent + UI (footprint / RSS) | 4.53 / 19.09 MiB |
| After 100 captures + 60 s cooldown (footprint / RSS) | 2.33 / 8.13 MiB (+0.08 MiB footprint) |
| 5120 × 2880 shared-memory handoff (P95) | 3.70 ms |
| 120 Hz selection drag (CPU frame P95) | 0.87 ms (0 misses) |
| 100,000 events, worst search P95 (warm / reopened database) | 14.16 / 10.66 ms |

Measured on Apple M5 Pro (15 cores, 24 GiB, macOS 27.3 arm64) with the default release build and synthetic 5K input. Memory covers the whole process tree without the tray. Search includes the first 50 previews, OCR matches and the total count. See [benchmarks and Linux ARM64 VM results](docs/BENCHMARKS.md) and [architecture](docs/ARCHITECTURE.md).

## Features

The [platform feature matrix in Chinese](docs/FEATURES.zh-CN.md) lists entry points, permissions, optional components and limitations for macOS, Windows, Linux X11 and Wayland.

| Area | Capabilities |
| --- | --- |
| Capture | Region, window bounds, primary monitor, separate per-display and delayed captures. Read-only shared memory carries sRGB frames from ScreenCaptureKit, Windows GDI, X11 MIT-SHM or supported Wayland capture protocols. Reopen the last 256 captures with `recall`. |
| Annotation | Non-destructive vector markup (arrows, shapes, freehand ink, highlighter, CJK IME text, step counters, blur/mosaic, crop, backdrops, watermarks), `Shift` 1:1 / 15° snapping, and `HEX` / `RGB` / `HSL` / `OKLCH` color picker |
| Redaction | Local PII detection and irreversible **Secure Redaction** that flattens covered pixels, scrubs original OCR text, and regenerates thumbnails on export |
| Floating Pins | Frameless hover-reveal image, text, and temporary file pins with zoom, opacity, click-through, `Alt` pixel eyedropper, drag-out, and named workspaces |
| Clipboard | Ditto-grade multi-format history (SQLite WAL + BLAKE3 blobs across macOS, Windows, Wayland `data-control`, and X11), hybrid CJK + OCR search, `Cmd/Ctrl+1..9` quick copy, folders, tags, snippets, paste queue, and local rules |
| Smart Paste | Ownership-aware terminal path projection with zero global keylogging: terminals receive a private 24 h temp PNG path alongside images, while chat apps and browsers strictly receive images only |
| Privacy | Honors local history exclusions, cloud/sync exclusions, concealed/transient pasteboard markers, and optional `--vault` encryption (`ChaCha20-Poly1305`) |
| Vision & Translate | Built-in offline QR scanning on all three platforms. Crisp prefers system OCR. If Linux or Windows needs a local model, the first OCR action offers to install PP-OCRv5 and resume. On first translation, choose the recommended free Bilibili service or Always offline. Bilibili receives only translation text after confirmation. Always offline offers [Bergamot translation models](tools/vision-pack/README.md) on demand (English → Simplified Chinese 35.0 MiB, reverse 47.6 MiB). Declining keeps translation offline. Screenshots stay local. Change the saved choice in Settings → Translation. Supports Markdown tables and text formulas to LaTeX/SVG. |
| Launch at login | Enable background startup in General settings on macOS, Windows or Linux. Disabled by default. |
| Studio & Media | Disk-backed bidirectional scrolling stitch (`≤ 128 MiB` RAM), live-ink recording with lossless LZ4 timeline trim (GIF / APNG / WebP / optional MP4 with system audio), Top Staging Shelf thumbnails, Collage, split, PDF, and batch PNG export |
| Interface | Winc-inspired Clipboard History and Settings, a customizable capture toolbar, grouped shortcuts, four built-in themes (**Night Flight**, **Daylight**, **Rice Paper**, **Distant Hills**), and English / Simplified Chinese UI |
| MCP & Sync | Permission-scoped stdio MCP server (`capture`, `history`, and `ocr` granted per session) and opt-in encrypted LAN-first clipboard sync with automatic Tailscale failover |

**Clipboard History** opens as a compact, searchable list that updates automatically. Click to select, double-click to copy the complete original and keep browsing, or press **Enter** to copy and close after the write succeeds. Paste in the destination app yourself.

Right-click a row for more actions. Press **Space** with the list focused to preview the selected record, then **Esc** to return. A wide window can show the list and preview side by side. Text transformations preserve the original and copy the complete result even when the preview is shortened.

The six icons along the left filter all entries, images, text, favorites, snippets and the paste queue. Use the sidebar button to the left of search to see labels, counts, folders and tags. Press `Cmd+,` or `Ctrl+,` to open Settings, then choose **Clipboard → Record clipboard history**.

Press `Cmd+L` or `Ctrl+L` in Clipboard History to open the launcher. The clock below the four shortcuts shows up to six recent screenshots from local history. Click a thumbnail to edit it. Esc returns to the launcher, then to the clipboard.

The **capture toolbar** starts with 8 annotation tools and 6 actions. In Settings, reorder buttons, move individual actions to **⋯**, or hide them. Hidden actions still support keyboard shortcuts. Press **Cmd+S** on macOS or **Ctrl+S** on Windows and Linux to open the **Save PNG** system dialog. Canceling or choosing an existing filename keeps your selection and annotations intact.

Download and open the [interactive desktop prototype](docs/design/crisp.html) to try the list, split preview, and Settings with sample data. See the [design guide](docs/design/README.md) for individual screens.

## Platforms

| Platform | Requirements | Package |
| --- | --- | --- |
| macOS | macOS 14 or later, Apple silicon | Disk image (`.dmg`), portable `.tar.gz`, Homebrew |
| Linux | x86_64 or ARM64, glibc 2.35+ (Ubuntu 22.04 LTS+), X11 or Wayland | `.deb`, `.rpm`, AppImage, `.tar.gz` |
| Windows | Windows 10 / 11, x86_64 or ARM64 | Installer (`.exe`), portable ZIP, winget, Scoop |

Download releases and checksums from [GitHub Releases](https://github.com/KiritoXDone/crisp/releases), or see the [website](https://kiritoxdone.github.io/crisp/) and [CHANGELOG.md](CHANGELOG.md). Platform packaging guides live in [`release/macos`](release/macos/README.md), [`release/linux`](release/linux/README.md), and [`release/windows`](release/windows/README.md).

On macOS, open `Crisp.app` to review permissions and choose whether to enable capture, clipboard monitoring, and global shortcuts. After setup, Crisp opens Clipboard History. Press **Cmd+L** and select the clock to edit a recent screenshot. The default shortcuts are **Cmd+Option+A** for region capture, **Cmd+Option+S** for display capture, and **Cmd+Option+V** for Clipboard History.

On Linux, the AppImage includes SQLite and the X11 keyboard libraries and opens the Crisp window when launched from the desktop. Use the `agent` argument for background-only startup.

## Command Line

```sh
crisp ui                                  # open the app, starting the agent if needed
crisp agent                               # start headless resident agent (add --tray for menu bar)
crisp capture --live                      # interactive region capture (--mode monitor|all|delay-ms N)
crisp recall                              # reopen latest stored capture in the editor (recall 1 for previous)
crisp history                             # open Clipboard History
crisp clip search 截图 --limit 10          # hybrid CJK + OCR history search
crisp clip paste 42                       # restore native formats to clipboard (--plain for plain text)
crisp pin input.png                       # open floating pin (--text "..." or --file report.pdf)
crisp qr input.png                        # scan QR codes without OCR
crisp models status                       # inspect optional packs without downloading them
crisp autostart status                    # check the per-user login item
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

Default features include `vision` and `media`. Add `--features sync` for encrypted clipboard sync or use `--no-default-features` for the minimal core.

In **Settings → Capture & markup**, choose **Smart** (default), **Windows only**, or **Off** for auto snap. Smart detects visible cards and panels in the captured image, even without accessibility access. When available, Crisp also uses window and control bounds from the desktop. Press `Tab` to step outward, `Shift+Tab` to step inward, and click to select. Press `U` to toggle snapping for this capture. Dragging always selects a custom region.

On macOS, screen capture needs Screen Recording access. Accessibility is optional for detecting controls in other apps. On Wayland, a compositor may withhold window positions. Drag to select a region when no window is available. For scrolling capture, scroll the page yourself and Crisp stitches the newly visible rows.

Recording starts muted. To include system output, choose a supported MP4 format and turn on the speaker button. Crisp never requests microphone access. The macOS package includes `hardware-mp4`, which Windows users can also enable when building from source. On Linux, `linux-ffmpeg` enables external H.264 software encoding. The standard Windows and Linux packages keep GIF, WebP and APNG. See [recording requirements](docs/CLI.md#scrolling-capture-live-recording--animation--video-exports) and [desktop regression tests](tools/desktop/README.md).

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
| `crisp-ui` | Pure CPU-rendered CPUI host, overlays, pins, clipboard history, shelf, collage, and settings |
| `crisp-vision` | Native OCR, QR/barcode, PII detection, table-to-Markdown, LaTeX math, and translation adapters |
| `crisp-media` | Live recording, live ink, LZ4 spool with lossless trim, GIF/APNG/WebP, and optional MP4 with system audio |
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
