# Changelog

This project follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and [Semantic Versioning](https://semver.org/).

## [0.3.0-rc.2] - 2026-12-31

### Changed

- Clipboard History opens as a compact list that updates automatically. Click to select, double-click to copy the full original and keep browsing, or press Enter to copy and close. Press Space with the list focused to preview an entry.
- Filter with the six sidebar icons or expand the sidebar for folders and tags. Manage clipboard monitoring in Settings → Clipboard.
- History searches read bounded previews and cancel superseded queries. Filters apply before pagination, and new arrivals preserve the selected entry and scroll position.
- Updated to CPUI 0.5.0 and aligned window controls, spacing and themes across macOS, Windows and Linux.

### Fixed

- Keep the source and privacy restrictions when exporting edited screenshots and pins. A failed export can be retried without losing edits.
- Preserve native clipboard formats and privacy markers on X11 and Wayland. A failed copy leaves the next queued entry in place.
- Keep unexported recordings available during idle periods while releasing temporary buffers.

## [0.3.0-rc.1] - 2026-12-31

### Added

- Scan QR codes offline on macOS, Windows and Linux from a selection, a pinned image or `crisp qr image.png`. Scanning keeps links closed and leaves the clipboard untouched.
- Start Crisp in the background at sign-in. Enable this per user in General settings or with `crisp autostart enable`.
- Smart snapping finds windows, controls and visible panels. Use Tab and Shift+Tab to cycle through nested targets, press U to toggle snapping for this capture, or drag a custom region.
- When system OCR is unavailable, the first recognition request can install the optional Chinese and English PP-OCRv5 pack (about 20.5 MiB plus the engine) and retry. Use `crisp models status` to inspect installed packs.
- On first translation, choose Bilibili or Always offline. Bilibili receives only the selected text after confirmation. Existing provider choices are preserved. Offline translation prefers local services and can install English-to-Chinese or Chinese-to-English Bergamot models separately (about 35–48 MiB each).

### Changed

- Capture, color picking, pins and PNG export use sRGB consistently.
- Scrolling capture stitches the rows you scroll into view. Crisp no longer injects scroll events. Region selection works without Accessibility permission.

### Fixed

- On macOS, the Save PNG sheet stays visible above the foreground app when saving a capture or pin.

## [0.2.2] - 2026-12-30

### Fixed

- The Linux AppImage now starts on X11 desktops without a separate installation of `libxkbcommon-x11`. Both x86_64 and ARM64 packages include the XKB libraries required for keyboard input.

## [0.2.1] - 2026-12-30

### Fixed

- The x86_64 and ARM64 Linux packages now run on Ubuntu 22.04 with glibc 2.35. They include the SQLite library needed for clipboard history without replacing the system library.
- The Save PNG dialog receives keyboard input on Sway 1.7. You can type a file name or press Esc without clicking the dialog first.
- Optional Linux MP4 builds now work with Ubuntu 22.04's FFmpeg 4.4 and preserve the final frame duration after trimming.
- Linux packages include a 256 px PNG icon and the AppImage exposes it as `.DirIcon` for desktop integration.

## [0.2.0] - 2026-12-30

### Added

- First-run setup lets you review permissions and choose whether to enable screen capture, clipboard monitoring, and global shortcuts.
- Open Clipboard History on launch. Browse single-line entries by date, filter by category or tag, and open a split preview. The optional launcher can reopen a recent screenshot by its original history entry.
- Reorder the capture toolbar, move actions into the overflow menu, or hide them. Search shortcuts by command or key, record alternate bindings, and resolve conflicts within each window.
- Choose a translation protocol, enter a custom base URL and API key, and fetch a searchable model list on demand. You can still enter the model ID manually. Automatic translation stays local.
- Start scrolling capture and region recording from the desktop. Pause, resume, annotate, preview, and trim recordings before export. The macOS package supports MP4 with optional system output audio. Windows and Linux packages include GIF, WebP, and APNG.

### Changed

- Clipboard actions copy the complete selected item or transformation. **Copy & close** waits until the clipboard write succeeds. Paste in the destination app yourself.
- Selection-based sensitive text detection sends only the selected pixels to the local worker. Apply opaque masks as one undoable edit. Mosaic and blur remain cosmetic effects.
- Linux and Windows use integrated window controls. On macOS the PNG save dialog stays attached to its editor.

### Fixed

- Save PNG with Cmd+S or Ctrl+S. Canceling the dialog or failing to write keeps the selection and edits available for retry. A successful save no longer leaves a progress panel on screen.
- Scrolling capture retains the final partial movement when you stop between samples. It preserves page margins that can contain longer lines later in the document.
- Crop-relative mosaic and blur previews match the exported pixels. Memory pressure no longer interrupts visible edits or pending worker results.
- The Windows executable manifest supports both x64 and ARM64. On macOS, permission checks refresh after authorization and cold panel launches initialize accessibility before requesting focus.

### Upgrade notes

Quit the running copy before opening the new build. The macOS downloads are ad hoc signed. If screen capture is unavailable after updating, use **Settings → Permissions → Check again** and follow the system prompt for the installed app.

## [0.2.0-rc.1] - 2026-12-29

### Added

- **GUI Scrolling Capture & Region Recording workflows.** Trigger scrolling capture and region recording directly from the capture capsule (`⋯` / pinnable quick actions), system tray menu, Launcher, or customizable global hotkeys.
- **Hollow click-through viewfinder, countdown & true pause/resume.** Active scroll and recording sessions display a non-contaminating outer border outside the capture bounds with optional countdown (`0s` / `3s`), true pause/resume (excluding paused gaps from timeline duration), and Live Ink annotation controls.
- **Visual playback & drag-trim preview window.** Stopping a GUI recording opens a zero-copy shared-memory preview window backed by the media worker's LZ4 spool with Play/Pause, frame stepping, draggable start/end trim handles, format switching (`GIF` / `WebP` / `APNG` / `H.264 MP4` / `HEVC MP4`), and one-click Save / Copy Path / Pin / Discard.
- **SparseGIF & hardware MP4 upgrades.** GIF export now performs dirty-bounding-box frame diffing and static-frame coalescing (up to 38× smaller screencasts and 4.3× faster encoding). Official macOS bundles enable `--features sync,hardware-mp4` out of the box (including streaming `AVAssetWriter` video + AAC audio support), and Windows adds zero-dependency native Media Foundation H.264/HEVC MP4 support behind `hardware-mp4`.
- **Smart UI block snapping with `Tab` / `Shift+Tab` hierarchy cycling.** Combines non-blocking macOS Accessibility (`AXUIElement`, silent fallback with zero permission popups) and Windows UIA/child-window probing with enhanced multi-layer card/panel edge detection (`72 µs` P95 at 5K) and bidirectional `Tab` / `Shift+Tab` candidate cycling.
- **Floating pin in-place quick annotation & Live Text polish.** Annotate directly on floating image pins (Arrow, Freehand Pen, Highlighter, Mosaic, swatches, widths, Undo/Redo) with annotated PNG export/drag-out, plus one-click Live Text OCR, double-click line selection, and a floating Copy/Translate/Clear selection pill.
- **Customizable live hot-reload global hotkeys.** Configure all 6 global shortcuts (`CaptureRegion`, `CaptureFullDisplay`, `ClipboardHistory`, `ScrollCapture`, `RecordRegion`, `QuickTranslate`) with click-to-record in **Settings → Shortcuts** and `crisp hotkeys`, with instant re-registration and conflict feedback.
- **Linux Wayland live screen capture.** Pure-Rust `ext-image-copy-capture-v1` (preferred) and `zwlr-screencopy-manager-v1` full/region capture plus `xdg-desktop-portal` Screenshot capability detection, with zero new dependencies.

### Changed & Fixed

- **macOS integrated traffic-light title bar.** Clipboard History and Settings merge macOS window traffic lights directly into the top command bar / sidebar header (`Options::integrated_title_bar(true)`), removing the wasted native title bar row.
- **Default data directory permission self-healing.** Fixed macOS/Linux screenshot save and clipboard history failures (`InvalidRequest`) when an existing owner-owned default data directory (`~/Library/Application Support/Crisp`) had `0755` permissions instead of `0700`, while keeping strict rejection for symlinks and untrusted `--data-dir` paths.
- **Native installers across 5 targets.** Ships `.dmg` (macOS ARM64), per-user Inno Setup `Crisp-Setup-{x86_64,arm64}.exe` (Windows x64/ARM64), `.deb` / `.rpm` / `.AppImage` (Linux x64/ARM64), plus portable archives and `SHA256SUMS.txt` — every core binary strictly `≤ 8 MiB`.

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

[0.3.0-rc.2]: https://github.com/KiritoXDone/crisp/releases/tag/v0.3.0-rc.2
[0.3.0-rc.1]: https://github.com/KiritoXDone/crisp/releases/tag/v0.3.0-rc.1
[0.2.2]: https://github.com/KiritoXDone/crisp/releases/tag/v0.2.2
[0.2.1]: https://github.com/KiritoXDone/crisp/releases/tag/v0.2.1
[0.2.0]: https://github.com/KiritoXDone/crisp/releases/tag/v0.2.0
[0.2.0-rc.1]: https://github.com/KiritoXDone/crisp/releases/tag/v0.2.0-rc.1
[0.1.0]: https://github.com/KiritoXDone/crisp/releases/tag/v0.1.0
