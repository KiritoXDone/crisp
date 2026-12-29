# Changelog

This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and [Semantic Versioning](https://semver.org/).

## [0.1.0] - 2026-12-29

### Added

- **Three-tier lifecycle.** One executable runs the resident `agent`, a disposable
  CPU-rendered `ui` and on-demand `vision`, `media` and `sync` workers. Closing
  the last window or pin starts a 25-second UI idle timer. Vision also exits
  after 25 seconds idle. Media workers exit after each job and sync workers
  exit when the sync session ends.
  The memory benchmark tracks reclamation across the whole live process tree.
- **Capture and annotation.** Capture a region, window or display, or stitch
  a scrolling page in either direction using disk-backed strips. The tiled
  5K editor offers Select and 13 annotation tools, six Beautify presets and
  watermarks. Secure Redaction can mark locally detected personal information
  (PII). Export permanently replaces covered pixels, removes source OCR text
  and rebuilds thumbnails. Blur and mosaic are cosmetic.
- **Floating pins.** Pin images, text and temporary file cards above other
  windows. Hover to reveal the control capsule or hold `Alt` to sample a pixel.
- **Clipboard history.** Preserve native clipboard formats and respect history
  and sync exclusions independently. Search with hybrid word and CJK
  unigram/bigram FTS5 indexing, then organize clips with folders, tags,
  snippets and a paste queue.
- **Smart Terminal Paste.** Recognized terminals can receive a private PNG
  path alongside the image while Crisp still owns that clipboard generation.
  Chat apps receive the image alone. The [VS Code / Cursor bridge](tools/vscode)
  supports explicit path paste in the focused integrated terminal.
- **Offline vision.** Apple Vision reads text and QR codes on macOS. Windows
  uses WinRT OCR. Windows and Linux support separately signed external OCR
  and barcode packs. The installer authenticates the pack and Crisp can check
  a pinned BLAKE3 digest. Local processing includes PII detection and table
  extraction to Markdown.
- **Translation.** The three offline tiers try Apple Translation, an installed
  Bergamot pack and the bundled glossary in order. Ollama, OpenAI-compatible
  endpoints and DeepL require explicit configuration.
- **Recording.** Record a region with live ink, trim the lossless LZ4 disk
  spool and export GIF, APNG or WebP. The optional `hardware-mp4` build
  enables hardware H.264 and HEVC encoding on supported Macs.
- **Encrypted sync.** All three official packages include `--features sync`.
  Sync stays off until enabled. Pair devices with X25519 and a six-digit
  short authentication string (SAS). ChaCha20-Poly1305 protects transfers
  over multiple routes with LAN preferred, Tailscale failover and LAN recovery.

### Interface and desktop polish

- **Streamlined Winc capture capsule.** Defaults to 8 core tools and 6 core
  actions (14 controls with no `⋯` duplication). Settings lets users toggle
  all 13 annotation tools and pin extended actions (Save, Copy path, OCR,
  Translate, Beautify/Watermark, Detect PII) onto the primary bar.
- **Floating Winc two-pane Clipboard History.** Pairs a visual-first feed
  (date grouping, `46×34` thumbnails/swatches, unified scope pills + `Groups`
  popover, zero `#id` noise) with a content-first right inspector (zero top
  tabs, manual-only inline text transforms, inline tag/info drawers, adaptive
  bottom actions, and a 25 px status bar).
- **Top Staging Shelf thumbnails.** Renders bounded agent-provided image
  thumbnails (including Windows/Linux `CF_DIB`/`CF_DIBV5`/`image/bmp`
  clipboard copies outside Vault mode) for direct drag-out and Collage.
- **Cross-platform desktop parity.** Native Windows focus restore, verified
  paste-back (`SendInput Ctrl+V`), and default double-click tray startup;
  Linux X11 `_NET_ACTIVE_WINDOW` focus restore, bounded `XTEST` auto-scroll
  wheel injection, `XFixes` monitor reporting, and X11/Wayland
  `x-kde-passwordManagerHint` sync exclusion publication; CLI `prefs` support
  for all Winc themes and UI languages.

### Release measurements

[CI run 52482797837](https://github.com/KiritoXDone/crisp/actions/runs/52482797837)
at `740fbf8` checked stripped release executables with `--features sync`.
The 8 MiB limit applies to each executable, excluding the archive and resources.

| CI target | Executable size | Limit |
| --- | ---: | ---: |
| macOS arm64 | 5.87 MiB (5.89 MiB ad hoc signed) | ≤ 8 MiB |
| Windows x86_64 | 7.06 MiB | ≤ 8 MiB |
| Linux x86_64 | 7.84 MiB | ≤ 8 MiB |

The separate [macOS benchmark](docs/BENCHMARKS.md) ran on an Apple M5 Pro
(Mac17,9, 24 GiB, macOS 27.3) with the stripped, size-optimized release profile,
full LTO and default `vision` and `media` features.

| macOS probe | Result |
| --- | ---: |
| Cold process tree (agent only), `phys_footprint` / RSS | 2.25 MiB / 9.53 MiB |
| Offscreen 5K selection drag at 120 Hz, CPU frame P95 | 0.75 ms |
| Full redraws during ordinary drag | 0/120 |

### Platform coverage

Native macOS runtime probes ran on the Apple M5 Pro. CI built and tested
Windows and Linux packages and ran the extracted executables with `--help`.
Live desktop smoke testing is ongoing on both platforms. The Linux ARM64
VM and Xvfb results in the report cover a separate environment.

[0.1.0]: https://github.com/KiritoXDone/crisp/releases/tag/v0.1.0
