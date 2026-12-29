# Crisp Architecture Specification

> **Goal:** Build the lowest-footprint, most feature-complete, fastest cross-platform (**macOS / Windows / Linux**) native screenshot and clipboard manager in Rust + **CPUI**, beating **SnowShot**, **Ditto**, and **MSnip** on memory reclamation, capture latency, clipboard fidelity, and cross-platform completeness.

This document captures the converged engineering architecture from two rounds of design review and empirical macOS (Apple M5 Pro, CPUI 0.4.3, winit 0.30.13) prototyping.

---

## 1. Competitive Landscape & Design Thesis

| Product | Documented strengths | Platform and resource context | Crisp design |
|---|---|---|---|
| **SnowShot** | Rich screenshot, annotation, pinning, offline OCR, scrolling capture, recording, stitch/split, MCP | Tauri + WebView (~150–400 MiB RAM), slow cold WebView startup, no Linux support, weak clipboard manager | Pure native Rust + CPUI (zero WebView/GPU context), ≤12–16 MiB cold idle, full Ditto-class clipboard, Linux X11 + Wayland support |
| **[SnowAir 轻雪 (CM-idea/SnowAir)](https://github.com/CM-idea/SnowAir#readme)** | Demo whiteboard, PDF/PPT merge, capture recall, file pins and optional SnowAir Rack staging shelf | Windows-only C++ Lite edition. The project reports a single ~5 MB executable and ~5 MB idle RAM (~10 MB with Rack). | Rust + CPUI architecture for macOS, Windows and Linux, disposable 5K tiled renderer, CJK FTS5 history, secure redaction, smart terminal paste, permission-scoped MCP and optional encrypted Tailscale/LAN sync. Crisp exports PNGs to PDF 1.4 and has no PPT exporter. |
| **Ditto** | Best-in-class Windows clipboard format fidelity, SQLite persistence, tree groups, plain-text paste, LAN sync, low native footprint | Windows-only MFC UI, no screenshot/annotation/pinning/OCR workflow, no cross-platform sync | Cross-platform native UI, unified screenshot + clipboard history, OCR-indexed search inside screenshots, cross-OS encrypted LAN sync |
| **MSnip** | ~3 MB Swift binary, 15 MB launch footprint, ephemeral OCR worker, smart terminal path paste, 1-click redaction, Live Text pins, LZ4 GIF recording, Top Shelf | macOS-only, single-process AppKit/malloc ratchet climbs to 51–62 MB after full feature use, no Ditto-grade clipboard history | Cross-platform (macOS/Win/Linux), disposable UI process snaps back to ≤12–16 MiB after cooldown, full Ditto clipboard + MSnip workflows combined |

The [published macOS release run](BENCHMARKS.md) measured **2.28 MiB** `phys_footprint` and **8.23 MiB** RSS for the entire cold headless Crisp process tree (agent only, Apple M5 Pro, Mac17,9, 24 GiB, default stripped release). The SnowAir figures are project estimates for Windows. Different OS counters, workloads and enabled components prevent a direct memory ranking. Platform capabilities also vary by backend.

### Core Thesis: Four Non-Negotiable Engineering Pillars
1. **True Memory Reclamation as a First-Class Feature:** Never let UI heaps, font caches, or 5K surfaces permanently ratchet resident memory. Measure the **entire process tree**.
2. **Predictable First-Frame Capture Latency:** Overlap screen capture in the resident agent with UI startup/wakeup; maintain a bounded adaptive warm UI window with instant memory-pressure eviction.
3. **Ditto-Grade Clipboard Fidelity + Trustworthy Smart Paste:** Preserve native OS formats faithfully, respect every privacy/exclusion contract, and project terminal paths cleanly without global keylogging or leaking paths into chat apps.
4. **Honest Platform Capabilities:** Expose an explicit `Availability` matrix across macOS, Windows, Linux X11, and Wayland compositors (wlroots/KDE/GNOME) with rock-solid fallbacks everywhere.

---

## 2. Empirical Baseline (Apple M5 Pro, CPUI 0.4.3, winit 0.30.13)

Measurements collected via isolated release-mode probes prior to implementation:

| Probe | Measured Result | Architectural Implication |
|---|---|---|
| Minimal SQLite + private pasteboard | **3.5 MiB** phys_footprint (12.7 MiB RSS) | Resident agent can stay ultra-lean |
| Same probe + `NSApplication` | **6.5 MiB** phys_footprint (26.8 MiB RSS) | macOS menu-bar agent floor is ~6.5 MiB |
| CPUI `run_in_background`, zero windows | **9.9 MiB** phys_footprint (61.3 MiB RSS) | Attributable memory (`phys_footprint`) ≠ RSS |
| 5× 5K cycles, heap `Vec` + normal close | **125.1 MiB** phys_footprint (180.2 MiB RSS) | Naive heap + CPUI close leaks 56.25 MiB `IOSurface` + 56.25 MiB heap |
| 5× 5K cycles, `mmap/munmap` + `set_occluded(true)` | **12.6 MiB** phys_footprint | Explicit OS unmap + surface purge reclaims >112 MiB immediately |
| Stripped minimal `crisp` binary (LTO + `opt-level="z"`) | **3.16 MiB** | ≤8 MiB core binary target is grounded |
| Cached binary spawn + immediate exit (100 runs) | **3.03 ms** median / **4.46 ms** P95 | Multi-call dispatch overhead is negligible |
| Cached binary spawn → first hidden 5K CPUI draw (100 runs) | **93.71 ms** median / **97.81 ms** P95 | Cold UI launch needs capture overlap + warm-idle retention |
| Warm UI process → new 5K window draw | **22 ms** median | Warm UI hits Snipaste/MSnip responsiveness |
| 5K BGRA `IOSurface` → shared memory + FD handoff | **3.02 ms** median / **3.94 ms** P95 (fused BGRA→RGBA: **4.53 ms** P95) | Shared-memory materialization is fast enough for Phase 0; complex zero-copy isn't a blocker |
| SCM_RIGHTS FD transfer + read-only mmap + ack | **0.018 ms** median / **0.027 ms** P95 | IPC handoff overhead is effectively zero |
| 5K full-screen changing `CustomArea` CPU draw | **7.88 ms** median / **7.93 ms** P95 | Full redraws blow 120 Hz budget before annotations |
| 5K stable background + changing 256×256 tile | **0.048 ms** median / **0.057 ms** P95 | Tiled dirty-rect rendering makes 120 Hz CPU rendering trivial |
| macOS `NSPasteboardItemDataProvider` across 3 readers | **Provider invoked once** (OS caches result) | Per-reader delayed rendering CANNOT implement Smart Terminal Paste |

---

## 3. Process Topology & Three-Tier Lifecycle

### 3.1 Single Default Multi-Call Binary (`crisp`)
Ship **one core executable** (`≤ 8 MiB` stripped per native arch) dispatched by mode, maximizing OS page-cache sharing, minimizing install size, and keeping a single signed executable identity for macOS TCC (`Crisp.app/Contents/MacOS/crisp` with `LSUIElement=true`):

```text
crisp                        → start agent or activate existing instance
crisp agent                  → native resident daemon (no CPUI/HarfRust/Skrifa/models)
crisp ui                     → disposable CPUI process (overlay, editor, pins, history, shelf, collage)
crisp worker vision          → native OS OCR, QR/barcode, PII redaction, table recognition
crisp worker media           → screen recording, live ink, LZ4 GIF/APNG/WebP, lossless trim
crisp worker sync            → optional paired-device LAN sync
crisp capture | clip | mcp   → lightweight CLI & permission-scoped MCP client to agent
```

- Native `vision` and `media` code live behind Cargo features (excluded from builds that don't want them).
- Heavy third-party runtimes (e.g., downloadable ONNX/PaddleOCR packs for Linux/Windows, extra codecs, optional sync service) ship as **separately signed optional packs** so they never bloat the core binary or resident dynamic-library footprint.

### 3.2 Process Ownership & Exit Policies

| Process | Owns | Exit Policy |
|---|---|---|
| **Agent** | System tray / menu bar, global hotkeys, screen acquisition, clipboard monitoring & ownership, SQLite DB & blob store, privacy policy, TCC/permission brokerage, IPC server | Resident |
| **UI** | Per-monitor capture overlay, vector annotation editor, floating pins, clipboard history, Top Shelf, collage studio, settings | Exits **25 s** after last visible window/pin closes; evicted in **≤ 2 s** under OS memory pressure |
| **Vision Worker** | Offline OCR (Apple Vision / WinRT / optional ONNX), QR/barcode decode, secret/PII detection, table-to-Markdown, optional formula/translation | Exits **25 s** idle |
| **Media Worker** | Hardware H.264/HEVC capture encoding, LZ4 disk-streaming GIF/APNG/WebP, live-ink compositing, lossless timeline trim | Exits immediately on job completion |
| **Sync Worker** | Opt-in encrypted LAN P2P sync | Exits on job/session completion |

### 3.3 Three Lifecycle States
1. **Cold Idle** — Agent only. Zero CPUI renderers, zero font/glyph caches, zero full-res pixel buffers.
2. **Warm Idle** — Agent + UI kept warm for **25 s** after the last window/pin closes (adaptive to recent usage; immediately terminated on macOS `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE`, Windows `CreateMemoryResourceNotification`, Linux PSI). Full-resolution capture buffers are **never** retained in warm idle.
3. **Active** — Capture overlay, pins, history, or editing open. Snapshot buffers are unmapped immediately when their last consumer finishes.

### 3.4 Hotkey Capture Sequence (Overlapped Latency Hiding)
1. Agent receives registered hotkey (or CLI/Wayland IPC trigger).
2. Agent immediately snapshots **frontmost app identity** (PID, bundle ID / exe, window handle), pointer position, and display topology *before* any UI launches.
3. Agent starts screen capture AND wakes/spawns `crisp ui` **concurrently** (on macOS via `posix_spawn` from the signed app bundle, with startup activation disabled).
4. `crisp ui` initializes hidden, unfocused overlay windows.
5. Agent materializes snapshot into read-only shared memory (`~4 ms` P95 on 5K) and transfers the handle over private IPC; releases OS capture buffer immediately.
6. `crisp ui` draws the frozen frame and shows the non-activating overlay windows. Keyboard focus is taken only when actively needed (e.g., text annotation IME), and the prior target is revalidated before paste-back.

---

## 4. 5K 60/120 Hz Capture Renderer & CPUI Patch Plan

### 4.1 Per-Monitor Opaque CPUI Overlays
- Spawn **one opaque, borderless CPUI window per participating monitor** instead of one giant multi-monitor virtual window (eliminates dead-space RAM across mixed-DPI layouts and solves per-monitor scale cleanly).
- Keep the frozen screenshot canvas, selection handles, magnifier loupe, color picker, floating toolbar, and CJK IME text input **inside the same CPUI window** (eliminating cross-window Z-order, pointer-capture, and IME placement bugs).
- Reserve transparent windows (`WS_EX_LAYERED` on Windows) strictly for pins and small utility HUDs — never for 5K capture overlays.

### 4.2 Retained Scene & Tiled Dirty-Rect Pipeline (`crisp-document` + `crisp-ui`)
```text
CaptureSession
├── MonitorSnapshot[] (read-only mmap / immutable pixels, physical bounds, scale, ICC/color profile)
├── SelectionState (physical pixels, signed desktop origins, arrow-key nudge, smart candidate lock)
├── AnnotationDocument (non-destructive vector command graph + spatial index + command/delta undo)
├── VisibleTileCache (256×256 physical-pixel BGRA tiles = 256 KiB each, byte-bounded LRU)
├── InteractiveToolPreview (coalesced pointer per refresh; raw points preserved for freehand)
└── HUD (magnifier sampling source directly, coordinates, handles, floating toolbar)
```
- **Selection Dragging:** Compute symmetric difference between previous and current selection rects (decomposed into **disjoint non-overlapping strips**!) plus border/handle/magnifier rects -> sub-millisecond partial redraws.
- **Blur & Mosaic:** Fast separable sliding-window blur (with halo around dirty tiles) and block-average mosaic keyed to explicit source revision (prevents double-filtering). Preview approximates immediately during drag, refines on pointer settle.
- **Secure Redaction (Separate from Blur/Mosaic):** One-click local PII/secret detector generates reversible `RedactBox` vector annotations (keeping labels like `API_KEY=` legible, undoable with `Cmd/Ctrl+Z`). On export/copy, **irreversibly flattens** sanitized pixels into a fresh buffer, regenerates thumbnails, and strips matching OCR text & sensitive metadata.

### 4.3 Four Scoped, Upstreamable Patches to `cpui` / `cpui-render` / `winit`
Maintained via pinned `[patch.crates-io]` forks and contributed upstream to `DEEIX-AI/cpui`:

| Patch | Exact Technical Requirement | Why Needed |
|---|---|---|
| **P1. Disjoint Custom Damage** | Expose caller-provided dirty rects on `CustomArea`; normalize overlapping strips into disjoint spans before region merging; widen bounded region from 3 to ~16 disjoint rects while preserving buffer-age repair. | In `cpui-render-0.4.3/src/region.rs`, two thin selection borders (`4096×2` and `2×2304`) overlapping by 4 px merge to 64% screen area, triggering the 60% full-redraw threshold (7.88 ms vs 0.048 ms). |
| **P2. Deterministic Surface Teardown** | Mark surfaces occluded (`set_occluded(true)`), clear `CALayer` / native surface references, and unmap buffers across every close/destroy path. | Closing a CPUI window currently bypasses occlusion purge, leaving a 56.25 MiB `IOSurface` resident on macOS. |
| **P3. Non-Activating Host Policy** | Add skip-startup-activation option to winit macOS adapter; expose genuine macOS `NSPanel` (`NSNonactivatingPanelMask`, `CanJoinAllSpaces \| FullScreenAuxiliary`); persist Windows `WS_EX_NOACTIVATE \| WS_EX_TOOLWINDOW` inside winit's extended-style generator; add Wayland `wlr-layer-shell` creation path. | `winit 0.30.13` unconditionally calls `activateIgnoringOtherApps` on macOS startup and rewrites `GWL_EXSTYLE` on Windows window updates. |
| **P4. Fast BGRA Blit & Display Color** | Add stride-aware opaque BGRA row-copy fast path on `Frame`; tag macOS `IOSurface` with source-matching `CGColorSpace` (Display P3) and convert UI colors accordingly; handle Windows FP16 HDR → SDR tone-mapping on capture. | `cpui-render/src/present/apple.rs` hardcodes `kCGColorSpaceSRGB` (causing P3 color-flash on freeze) and `Frame::pixels` requires tightly packed RGBA. |

*Note:* CPUI 0.4.3's `DragOut` currently supports macOS and Windows; `crisp-platform` will provide a native Linux X11 XDND / Wayland `wl_data_device.start_drag` adapter for dragging pins/clips as PNGs.

---

## 5. IPC & Snapshot Transport Contract (`crisp-ipc`)

- **Control Channel:** Inherited private Unix domain socket pair (`socketpair`) for child processes on macOS/Linux; authenticated current-user-only Named Pipe on Windows. Separate per-user socket/pipe for CLI & MCP triggers.
- **Framing:** Fixed little-endian header + `postcard` binary payload, strict **1 MiB** control-message cap. Pixel buffers NEVER cross JSON/Base64/control messages.

```rust
struct Envelope {
    version: u16,
    kind: u16,
    request_id: u64,
    session_id: u64,
    payload_len: u32,
}

struct SnapshotDesc {
    id: u64,
    generation: u64,
    width: u32,
    height: u32,
    stride: u32,
    byte_len: u64,
    format: PixelFormat,
    color_space: ColorSpaceRef,
    physical_origin: PointI32,
    scale: Rational,
    handle_slot: u16,
}
```

- **Pixel Handoff (Bounded Shared Memory, Phase 0):**
  - **macOS:** Unlinked POSIX shared memory (`shm_open` + `shm_unlink`), read-only FD sent via `SCM_RIGHTS`. *(Future optimization: `IOSurfaceCreateXPCObject` / transferred Mach rights — never global IDs.)*
  - **Windows:** Unnamed `CreateFileMappingW`, read-only handle duplicated into authenticated child process.
  - **Linux:** Sealed `memfd_create` passed via `SCM_RIGHTS`. *(Future optimization: DMA-BUF where supported.)*
- **Lifecycle Safety:** `Hello → Negotiated`, `CaptureRequest → SnapshotReady(handle, desc) → SnapshotMapped → SnapshotReleased`, `Cancel | Error | WorkerExited`. Every handle lease is auto-released on process death; stale generations and unchecked strides/lengths are rejected.
- **Interactive captures:** The agent sends `OverlayOpen`, then the optional `CaptureRecall` or `QuickTranslateCapture` intent, then one `SnapshotReady` and handle per display. All share the overlay request ID. Each lease has its own increasing generation. Recall reads one unexpired capture PNG in creation order. Quick translation sends only the selected crop to OCR and keeps the preview out of history.
- **Appearance and files:** After negotiation the agent sends `UiPreferencesState` to the interactive host. Preferences load on demand from `ui_prefs.json`, independently of SQLite. A file pin uses its request ID until close and carries only path, name and size. PDF and batch exports send only paths and options to the agent.
- **Media Recording Path:** Recording bypasses single-snapshot shm and uses a bounded ring buffer / native GPU surface directly inside `crisp worker media` + LZ4 disk-streaming chunks for long GIF/APNG/WebP.

---

## 6. Clipboard Engine, Fidelity & Smart Terminal Paste (`crisp-clipboard` + `crisp-history`)

### 6.1 Unified Event & Multi-Representation Data Model
Separate **events**, **native OS representations**, and **derived representations** so screenshots, edits, pins, OCR results, and clipboard copies form one linked history without losing native Ditto fidelity:

```text
HistoryEvent
├── event_id, timestamp, origin (capture | clipboard | pin | remote), source_app
├── privacy_policy, expiry, provenance_parent_id (links edit/OCR back to source capture)
└── PayloadSet[]
    ├── NativeRepresentation[]    # platform, registered format name, item order, transfer semantics, blob_ref
    └── DerivedRepresentation[]   # searchable text, portable HTML/plain text, thumbnail, OCR spans + bboxes
```

- **Ditto-Level Native Fidelity:**
  - **Windows:** Preserve registered format *names* (not volatile numeric IDs), `CF_DIBV5`, PNG, HTML fragment offsets, RTF, Unicode text, `CF_HDROP`, and careful OLE `IDataObject` / `TYMED_ISTREAM` / virtual file descriptor pairs. Dedicated STA clipboard message window, async `OpenClipboard` retry, sequence-number tracking, UIPI fallback. Never persist process-local handles/pointers.
  - **macOS:** Preserve multi-item `NSPasteboard` ordering, UTIs, and bounded promised-data acquisition off the UI thread.
  - **Linux:** Agent maintains clipboard ownership so copied content survives editor/UI exit (X11 `XFixes` selection owner; Wayland `ext-data-control-v1` / `zwlr-data-control-v1` where permitted).
- **Strict Privacy & Exclusion Contracts:**
  - Respect **history exclusion** and **cloud/LAN sync exclusion** independently (e.g., Windows `ExcludeClipboardContentFromMonitorProcessing` vs `CanUploadToCloudClipboard=0`; macOS `org.nspasteboard.ConcealedType` / `TransientType` / `AutoGeneratedType`).
  - App blocklist (password managers), secret-pattern auto-expiry, pause-history toggle, and full-scope encryption (DB + FTS index + WAL + blobs + caches when Vault encryption is enabled).

### 6.2 Ownership-Aware Smart Terminal Paste (Beating MSnip Safely)
Because experiments proved macOS caches `NSPasteboardItemDataProvider` after the first read (and Windows `WM_RENDERFORMAT` publishes globally), Crisp uses **Ownership-Aware Foreground Clipboard Projection** — with **zero global keylogging** and **zero speculative `Cmd/Ctrl+V` replay**:

1. Hold an immutable logical screenshot + **clipboard ownership token/generation**.
2. Watch foreground app changes (`NSWorkspace.didActivateApplicationNotification` on macOS, `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` on Windows, `_NET_ACTIVE_WINDOW` on X11) and **only re-project while Crisp still owns the exact same clipboard generation** (zero risk of overwriting external user copies!).
3. Projection modes:
   - **`Terminal`** *(Ghostty, iTerm2, Terminal.app, Windows Terminal, Alacritty, Kitty, WezTerm, Claude Code / Codex CLI)* → Project `PNG + native image + plain-text temp PNG path` (preserves native image formats for CLI image-paste hotkeys while standard paste inserts the path; WSL path translation supported on Windows).
   - **`IDE Integrated Terminal`** *(Cursor / VS Code)* → Prefer lightweight optional extension (`tools/vscode` using `terminalFocus` + `sendText(path, false)`), or confirmed AX/UIA terminal focus; otherwise default safely to `ImageOnly`.
   - **`Chat / Browser / Editor / Unknown`** *(WeChat, Feishu, Slack, Chrome, Cursor Chat, unknown apps)* → Strictly **`ImageOnly`** (zero path leakage).
4. Lazily materialize temp PNGs in a private `0700` directory with random filenames and renewable 24-hour TTL.
5. **Always expose explicit `Paste Image` and `Paste Path` commands** across all platforms (including restricted Wayland) since foreground transitions can race with rapid paste inputs.

### 6.3 Storage & Multilingual CJK Search (`crisp-history`)
- **Three Storage Tiers:**
  1. **SQLite (WAL mode, single writer, short read txns, 512 KiB–1 MiB bounded page cache):** Events, Ditto-style hierarchical Groups/Folders, Tags, Pins, Snippets, small text, native format descriptors.
  2. **Content-Addressed Blob Store (BLAKE3 dedup, atomic publish + orphan GC):** Full images, recordings, large clipboard payloads.
  3. **Disposable Cache:** Pre-generated small thumbnails (e.g., 256 px) and derived previews so 100k-row CPUI virtual lists scroll at ~0.2 ms/frame.
- **Hybrid CJK + Substring Search:**
  - Standard FTS5 tokenizer for words/identifiers **plus** CJK unigram/bigram indexing (solving FTS5 trigram's failure on 1–2 char Chinese queries like `图`, `截图`, `微信`) + optional trigram substring index.
  - Indexes OCR text **with normalized bounding boxes** so searching finds text *inside* historical screenshots and highlights the exact region on preview.
  - Keyset pagination, recency/frequency/prefix ranking, cancellable search requests.

---

## 7. Full Feature Architecture (SnowShot + Ditto + MSnip + Beyond)

| Domain | Capabilities |
|---|---|
| **Capture** | Region (pixel nudge, aspect lock, magnifier, HEX/RGB/HSL/OKLCH color picker), ranked smart detection (Display → Window → async AX/UIA/AT-SPI with timeout → image edges; locked once dragging), Full Monitor / All Monitors, Delayed capture, **Bidirectional Scrolling Capture** (coarse-to-fine displacement, fixed header/footer/scrollbar exclusion, multi-patch verification, disk-backed strips ≤128 MiB RAM) |
| **Annotation & Beautify** | Non-destructive vector scene: Select/Move/Resize/Delete, 100+ step command/delta Undo/Redo, Rect, Ellipse, Line, Arrow, Curved Arrow, Freehand Pen, Highlighter, CJK+IME Text, Numbered Steps, Mosaic, Gaussian Blur, Spotlight, **1-Click Local PII Redaction**, Crop, Rounded Corners, Watermark (tiled/badge), CleanShot-style Beautify backdrops/shadows, **Full-Screen Draw Canvas** |
| **Pins, Shelf & Collage** | Frameless always-on-top CPUI windows (`NSPanel` / `WS_EX_NOACTIVATE`), zoom, opacity, click-through, **Live Text selection & in-place translation over pins**, in-place re-annotation, multi-QR floating pills (URL / Wi-Fi password), `Cmd/Ctrl`-drag out PNG, pin text/code/color snippets, Pin workspace save/restore, **Notch-aware Top Staging Shelf**, **Multi-image Collage / Stitch / Split Studio** |
| **Clipboard Manager** | Unlimited persistent history, native format fidelity + format inspector, instant CJK/OCR search, Ditto tree Groups/Folders + Tags + Favorites + Snippets + Sequential Paste Queue, Plain-text paste (`Shift+Enter`), Transform pipelines (trim, JSON format, URL/Base64, case), reliable paste-back to prior app, Smart Terminal Path Paste, opt-in encrypted P2P LAN Sync |
| **OCR & AI (`vision` worker)** | Offline native OCR (Apple Vision / WinRT) + optional local ONNX pack (Linux/Win), **Table → Markdown/TSV**, Multi-QR/Barcode, Math → LaTeX (lightweight Rust/SVG preview, zero WebKit), multi-paragraph in-place translation (preserving code blocks) & side-by-side translation with pluggable providers |
| **Recording (`media` worker)** | Hardware H.264/HEVC MP4 (60/120 fps where supported), system + mic audio, cursor/click highlight, **8 live-ink tools (persistent or 2.6 s fade)**, **LZ4 disk-streaming long GIF / APNG / WebP**, lossless timeline trim |
| **CLI & MCP** | `crisp capture`, `crisp pin`, `crisp clip`, `crisp ocr`, `crisp mcp` over agent IPC with **explicit per-capability authorization** (screen capture and clipboard history access separately gated; never silent unrestricted history access) |

---

## 8. Platform Capability Matrix (`Availability`)

Every platform service reports `Available | NeedsPermission | NeedsUserGesture | NeedsCompositorIntegration | Unsupported` and provides a working fallback:

| Capability | macOS | Windows | Linux X11 | Linux Wayland (wlroots/Hyprland/Sway) | Linux Wayland (GNOME / KDE) |
|---|---|---|---|---|---|
| Screen Capture | ScreenCaptureKit | DXGI / WGC | `xcb-shm` / XComposite | `wlr-screencopy` / `ext-image-copy-capture` | `xdg-desktop-portal` (user gesture) |
| Fullscreen Overlay | Borderless `NSPanel` per monitor | Borderless opaque Win32 | Override-redirect / borderless | `wlr-layer-shell-v1` | Portal capture → CPUI crop editor fallback |
| Global Clipboard Monitor | `NSPasteboard.changeCount` | `AddClipboardFormatListener` | `XFixes` | `ext-data-control` / `wlr-data-control` | Compositor/session dependent + explicit import |
| Global Hotkeys | Native Carbon/CG | `RegisterHotKey` | X11 grab | Compositor keybind → `crisp capture` CLI | `xdg-desktop-portal` GlobalShortcuts / CLI |
| Smart Terminal Paste | Foreground + AX + VS Code ext | WinEventHook + UIA + VS Code ext | `_NET_ACTIVE_WINDOW` + VS Code ext | Explicit Paste Path + VS Code ext + compositor IPC | Explicit Paste Path + VS Code ext |
| Offline OCR (built-in) | Apple Vision | `Windows.Media.Ocr` | Optional local ONNX pack | Optional local ONNX pack | Optional local ONNX pack |

---

## 9. Workspace Layout & Dependency Boundaries

```text
crisp/
├── Cargo.toml                 # virtual workspace root (default-members = ["crates/crisp"])
├── crates/
│   ├── crisp/                 # multi-call core executable (src/{agent,cli,workers}, tests/, build.rs)
│   ├── crisp-core/            # IDs, formats, geometry, privacy policy, Availability (zero OS/UI/DB deps)
│   ├── crisp-ipc/             # versioned Envelope, postcard framing, shared-memory handles & leases
│   ├── crisp-platform/        # OS traits + macos/, windows/, x11/, wayland/ backends
│   ├── crisp-history/         # SQLite WAL, BLAKE3 blob store, hybrid CJK FTS5, retention/encryption
│   ├── crisp-clipboard/       # multi-format engine, ownership tokens, smart terminal projection
│   ├── crisp-capture/         # capture sessions, ranked element detection, bidirectional stitching
│   ├── crisp-document/        # non-destructive AnnotationDocument, 256px tile cache, secure export
│   ├── crisp-ui/              # CPUI host, per-monitor overlay, pins, history, Top Shelf, collage
│   ├── crisp-vision/          # native OCR, QR, PII redaction, table-to-MD, translation adapters
│   ├── crisp-media/           # hardware video encoding, live ink, LZ4 GIF/APNG/WebP, lossless trim
│   └── crisp-sync/            # optional paired-device encrypted LAN / Tailscale sync
├── docs/
│   ├── ARCHITECTURE.md        # this document
│   ├── BENCHMARKS.md          # reproducible release benchmark report
│   ├── SPIKES.md              # Phase 0 capture, overlay & pressure measurements
│   └── site/                  # static GitHub Pages landing site
├── patches/                   # scoped CPUI / cpui-render / winit P1–P4 patches (until upstreamed)
├── release/
│   ├── common/                # preflight verifier, tests, icon generator
│   ├── macos/                 # Crisp.app bundle, LSUIElement, signing & Homebrew Cask template
│   ├── windows/               # portable ZIP script, Per-Monitor V2 manifest, Scoop & winget templates
│   └── linux/                 # tarball / AppImage scripts, desktop entry & AppStream metadata
└── tools/
    ├── benchmarks/            # reproducible memory, latency, handoff & native host harnesses
    └── vscode/                # lightweight VS Code / Cursor integrated-terminal path paste bridge
```

**Strict Dependency Rules:**
- `crisp-core` and `crisp-document` have **zero** dependencies on CPUI, SQLite, or OS windowing APIs.
- `crisp agent` links **zero** CPUI, font shaping, inference runtime, or video encoder dependencies.
- `crisp-ui` never touches SQLite directly; all persistence and privacy policy live exclusively in `crisp agent`.
- Workers only receive scoped data leases and return structured derived results.

---

## 10. Locked Release Acceptance Budgets

All memory numbers cover the **entire live process tree** (agent + UI + active helpers), reporting primary attributable memory (**macOS `phys_footprint`**, **Windows Private Working Set**, **Linux PSS/USS**) alongside RSS, plus explicit accounting of shared mappings and graphics allocations.

| Metric | macOS | Windows | Linux |
|---|---:|---:|---:|
| Stripped default core binary (per native arch) | ≤8 MiB | ≤8 MiB | ≤8 MiB |
| Cold idle (agent only, all workers exited) | **≤12 MiB** | **≤16 MiB** | **≤16 MiB** |
| Warm idle (agent + UI, within 25 s TTL) | **≤28 MiB** | **≤36 MiB** | **≤36 MiB** |
| After 100 captures + 60 s cooldown | **≤16 MiB** | **≤20 MiB** | **≤20 MiB** |
| Post-100 growth over cold baseline | **≤4 MiB** | **≤4 MiB** | **≤4 MiB** |
| Single 5K SDR capture peak | ≤320 MiB | ≤320 MiB | ≤320 MiB |
| Scrolling capture incremental stitching RAM (any length) | ≤128 MiB | ≤128 MiB | ≤128 MiB |
| Single 5K SDR snapshot handoff P95 | ≤8 ms | ≤8 ms | ≤8 ms |
| Warm UI hotkey → visible selection P95 | **≤65 ms** | **≤75 ms** | **≤75 ms** |
| Cold UI hotkey → visible selection P95 | **≤180 ms** | **≤200 ms** | **≤200 ms** |
| Genuine cold-cache first capture | ≤600 ms | ≤650 ms | ≤650 ms |
| Indexed search over 100k multilingual entries P95 | **≤25 ms** | **≤25 ms** | **≤25 ms** |
| Search input → first visible results P95 | **≤50 ms** | **≤50 ms** | **≤50 ms** |
| 60 Hz interactive CPU frame P95 (deadline 16.67 ms, ≤1% misses) | **≤12 ms** | **≤12 ms** | **≤12 ms** |
| 120 Hz interactive CPU frame P95 (deadline 8.33 ms, ≤1% misses) | **≤6 ms** | **≤6 ms** | **≤6 ms** |

---

## 11. Phased Roadmap

### Phase 0 — Architecture Verification Spikes (Mandatory Pass/Fail Gates)
Build and benchmark Spikes 1–5 before investing in the full editor:

1. **Signed Multi-Call Lifecycle:** 100 agent→UI launches with zero Dock flashes, zero premature focus steal, verified TCC attribution, default stripped core ≤8 MiB.
2. **Real Capture & Shared-Memory Handoff:** Real ScreenCaptureKit / DXGI / portal capture overlapped with UI spawn; handoff ≤8 ms P95; zero leaked FDs/handles on cancel or worker crash.
3. **Visible 5K Overlay + Patch P1/P2:** Diagonal drag, magnifier, toolbar, freehand, triple-buffer rotation; verify zero full redraws on ordinary drags, pixel-equivalence, and 60/120 Hz frame budgets.
4. **Native Host & Color Accuracy (Patch P3/P4):** Mixed DPI, negative origins, macOS Spaces & fullscreen apps, CJK IME, Display P3 & HDR tone-mapping (≤1 physical pixel error, no unintended activation, SDR ΔE00 ≤2).
5. **Sustained Memory Reclamation:** 100 captures + 100 history opens + worker crash + memory-pressure eviction (≤2 s); verify native surfaces via `vmmap`/`footprint`/Task Manager/`smaps`.
6. **Clipboard Fidelity & Smart Paste Matrix:** Test Ghostty, iTerm2, Windows Terminal, Alacritty, Claude Code, Codex CLI, Cursor/VS Code, WeChat, Slack, Feishu, Chrome + competing clipboard managers; zero overwritten foreign copies, zero path leakage in chat apps.
7. **Scale & Secure Export:** 100k multilingual FTS5 benchmark, 5120×28000 scrolling stitch (≤128 MiB), secure-redaction export verification (zero original redacted pixels, OCR text, or metadata).

### Phase 1 — Daily-Driver MVP
- Region, monitor, window, and delayed capture with pixel nudge, magnifier, and color picker.
- Core annotations (rect, ellipse, arrow, pen, text + CJK IME, mosaic, blur, solid redaction), undo/redo, copy, save, basic pin.
- Persistent text, image, file, HTML, and RTF clipboard history with instant CJK search, plain-text paste, privacy blocklist, expiry, and pause toggle.

### Phase 2 — Beat Ditto & MSnip
- Full native clipboard format fidelity + format inspector, Ditto tree groups/tags/favorites/snippets/paste sequences, reliable paste-back & cross-platform drag-out.
- Ownership-aware Smart Terminal Path Paste + lightweight VS Code/Cursor extension.
- Pin superpowers: Live Text selection, in-place translation, in-place re-annotation, multi-QR floating pills, click-through, workspace save/restore.
- Offline OCR (`vision` worker), 1-click local PII redaction, Table → Markdown/TSV, Top Staging Shelf, reversible Beautify presets.

### Phase 3 — Beat SnowShot
- Bidirectional scrolling capture (manual + auto-scroll adapters) with disk-backed stitching.
- Full-screen draw canvas and multi-image Collage / Stitch / Split Studio.
- Screen recording (`media` worker): hardware H.264/HEVC MP4, system + mic audio, 8 live-ink tools, LZ4 disk-streaming GIF/APNG/WebP, lossless timeline trim.
- Opt-in encrypted P2P LAN Sync (`sync` worker) + permission-scoped CLI & MCP integration.

### Phase 4 — Unrivaled Differentiation
- Unified cross-linked timeline (capture → edit → pin → OCR → clipboard reuse).
- Search text *inside* historical screenshots with highlighted bounding-box jump.
- User-configurable local action pipelines & context-aware paste rules.
- Optional Math → LaTeX (zero-WebKit native preview) and local semantic search.
- Published, reproducible cross-platform benchmark suite comparing Crisp against SnowShot, Ditto, and MSnip.
