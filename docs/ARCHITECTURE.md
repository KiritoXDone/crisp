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
crisp                        → start or activate the agent, show Clipboard History on desktop launch
crisp agent                  → native resident daemon (no CPUI/HarfRust/Skrifa/models)
crisp ui                     → open the desktop app, starting the agent if needed
crisp ui --interactive       → disposable CPUI host (history, settings, overlay, editor, pins, shelf, collage)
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
| **UI** | Per-monitor capture overlay, vector annotation editor, floating pins, clipboard history, Top Shelf, collage studio, settings | Exits **25 s** after last visible window/pin closes; evicted in **≤ 2 s** when idle under OS memory pressure |
| **Vision Worker** | Offline OCR (Apple Vision / WinRT / optional ONNX), QR/barcode decode, secret/PII detection, table-to-Markdown, optional formula/translation | Exits **25 s** idle |
| **Media Worker** | Hardware H.264/HEVC capture encoding, LZ4 disk-streaming GIF/APNG/WebP, live-ink compositing, lossless timeline trim | Exits immediately on job completion |
| **Sync Worker** | Opt-in encrypted LAN P2P sync | Exits on job/session completion |

### 3.3 Three Lifecycle States
1. **Cold Idle** — Agent only. Zero CPUI renderers, zero font/glyph caches, zero full-res pixel buffers.
2. **Warm Idle** — The UI stays warm for **25 s** after the last window or pin closes and retains no full-resolution capture buffers. System notifications from macOS memory pressure, Windows memory resource notifications or Linux PSI send `EvictWhenIdle`. Idle processes exit within **2 s**. Active windows, pending commits and in-flight vision tasks finish first, then skip the warm period. The explicit `crisp pressure` command retains forced eviction.
3. **Active** — Capture overlay, pins, history, or editing open. Snapshot buffers are unmapped immediately when their last consumer finishes.

### 3.4 Hotkey Capture Sequence (Overlapped Latency Hiding)
1. Agent receives registered hotkey (or CLI/Wayland IPC trigger).
2. Agent immediately snapshots **frontmost app identity** (PID, bundle ID / exe, window handle), pointer position, and display topology *before* any UI launches.
3. Agent starts screen capture AND wakes/spawns `crisp ui` **concurrently** (on macOS via `posix_spawn` from the signed app bundle, with startup activation disabled).
4. `crisp ui` initializes hidden, unfocused overlay windows.
5. Agent materializes snapshot into read-only shared memory (`~4 ms` P95 on 5K) and transfers the handle over private IPC; releases OS capture buffer immediately.
6. `crisp ui` draws the frozen frame and shows the non-activating overlay windows. It takes keyboard focus only for interactions that require it, such as text annotation with an IME.

---

## 4. 5K 60/120 Hz Capture Renderer & CPUI Integration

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
- **Capture color.** Use sRGB for the screenshot, magnifier, annotation colors, pins and PNG export. On macOS, request sRGB directly from ScreenCaptureKit to match CPUI's standard sRGB `IOSurface`. Colors outside the sRGB gamut can lose saturation on capture. The UI rejects snapshots with a different declared encoding. Secure PNG exports contain sRGB pixel values and omit profiles and source metadata.
- **Secure redaction.** Drag a `RedactBox` to cover part of the selection. The independent mask palette starts at black and accepts six-digit sRGB values. Preview and paint the exact chosen color at full opacity. The adjacent Mosaic and Gaussian Blur modes provide cosmetic effects only.
- **Optional local detection.** Only the explicit `action:pii` command can send `DetectPii` from the capture editor. Require a committed selection at least 2 × 2 physical pixels. A hover candidate or an implicit drawing canvas cannot authorize recognition. Match the overlay request and display generation. The agent forwards a tightly packed read-only crop, excluding row padding and all off-selection pixels. `PiiOnly` returns normalized boxes without OCR strings or preserved labels. Reject replies for an old selection. Round outwards, clip to the selection and count only the masks committed. Use the color selected when the scan started. Empty results leave undo and redo unchanged.
- **History and export.** Validate and charge `Command::AddBatch` before changing the document. The entire scan has one undo step, one scene revision and one damage set including affected filter halos. Undo removes the suffix in reverse order and redo restores its original IDs and painter order. Copy and save irreversibly flatten enabled masks into fresh pixels, regenerate thumbnails, remove overlapping OCR and strip sensitive metadata.

### 4.3 CPUI 0.5.0 and remaining local extensions

The [patch guide](../patches/README.md) records the source pins and the reasons for each remaining `[patch.crates-io]` override.

| Area | Upstream support | Crisp integration |
|---|---|---|
| **P1. Disjoint custom damage** | `CustomArea::damage` accumulates changes across layout passes. Upstream coalesces nearby changes and repairs up to 16 disjoint rectangles using buffer age. | Submit each edit once. Use the physical `PixelRect` from `Frame::damage_rect()` to restrict tile work. Rotate page-backed buffers for the 5K pixel oracle. |
| **P2. Surface teardown** | CPUI handles native `Destroyed` events. The Apple presenter clears and detaches its `CALayer` with animations disabled and drops the `IOSurface` pool. | Keep AppKit window animations disabled for nonactivating panels in winit. |
| **P3. Non-activating host** | Standard window roles and focus controls cover ordinary application windows. | Suppress startup activation, create true macOS nonactivating panels, persist Win32 `WS_EX_NOACTIVATE` and `WS_EX_TOOLWINDOW` and support Wayland layer-shell overlays and panels. |
| **P4. Fast BGRA drawing** | `Frame::bgra_opaque` reads padded BGRA rows and ignores the source alpha byte. | The local `Frame::bgra_premultiplied` shares that path and blends pins at the selected opacity without a full-size staging buffer. |

Crisp routes file dragging through CPUI on macOS and Windows and through `crisp-platform` on Linux.

### 4.4 Desktop actions and capability checks

The [Winc 0.4.0 source map](design/winc.md) links the reference layout, painting and input code to each native surface. In `crisp-ui`, [theme.rs](../crates/crisp-ui/src/theme.rs) derives panel, separator, hover, selection and action colors from four palettes. [Control styles](../crates/crisp-ui/src/theme/controls.rs), [switch painting](../crates/crisp-ui/src/theme/switch.rs) and [icon metrics](../crates/crisp-ui/src/theme/icons.rs) share CPUI’s input, focus and accessibility handling. CPUI uses a single rounded hit region for each navigable row. Only content and separators receive the 14-point inset. An active navigation row keeps its fill on pointer entry. Labeled controls omit duplicate tooltips. Shortcut rows reveal inline Edit and, for a customized command, Reset on hover. Navigation and search use the centered Winc icon grid, physical pixel placement and independent stroke weights. Icon-only actions retain accessible names and a 500 ms pointer delay. Switches and segmented controls interpolate one indicator over 150 ms with cubic ease-out and respect reduced motion. Document color samples stay independent of the action palette.

Settings search keeps all categories visible. Results reuse the original preference controls and group matches by page. Entering a query must never initiate a service probe, device connection or permission prompt. Opening a matching shortcut forwards the query to the scoped command list. Escape clears settings search when no composition, recording or popup owns the key. In About, the version string itself copies the build version. Permission feedback must update the existing control without inserting extra text into the layout.

The [interactive prototype](design/crisp.html) and [window guide](design/README.md) describe the Winc layout and interaction states. The native CPUI windows use the same actions across toolbar buttons, menus and shortcuts. Settings lets users reorder all 27 capture controls and assign each to the toolbar, the overflow menu or neither. Hiding a control keeps its shortcut available.

On macOS, ordinary windows request focus after becoming visible, including on a cold UI start. History accepts search input immediately. Capture overlays, pins and recording controls stay nonactivating. Hovering a capture target gives only its panel keyboard input for Escape, Tab and the temporary snap toggle, even when the monitor is the sole candidate. A repaint alone never requests focus. Opening a file picker explicitly hands text input to AppKit. Keep the capture panel floating while its Save PNG sheet is open. The sheet inherits the panel’s level and must stay visible above the foreground application. On Windows and Linux the separate chooser takes precedence over the canvas until it closes. In a menu-less accessory process, standard editing shortcuts route through the native responder chain for the duration of the picker. No global keyboard listener is involved.

Desktop launch opens **Clipboard History**. On first launch, show setup with monitoring paused. After the agent acknowledges Finish or Skip, replace the setup window with history. Skipping leaves monitoring paused. A walkthrough opened from Settings returns to General. Reopening the app focuses the existing clipboard window or the unfinished setup. Explicit `crisp agent` startup stays in the background.

Press `Cmd+L` or `Ctrl+L` in Clipboard History to open the optional **launcher**. It shares the history window and keeps the list and selection. A centered two-by-two grid offers capture, clipboard, scrolling capture and recording. Read the configured global shortcuts from the agent for the keycaps. The clock button below the grid opens recent captures on demand. The gallery follows history changes while open. Escape returns one level at a time and releases the thumbnails when leaving the gallery.

The agent supplies up to six recent, unexpired PNG captures by creation time, independent of clipboard search, favorites and use count. Reuse bounded thumbnails when available. Vault entries have no on-disk thumbnails. Reopen by event ID after validating capture membership and send the full image through the existing read-only snapshot channel. Never substitute a new item at the old list position. Fresh captures hide the launcher before acquisition.

Settings, onboarding, clipboard history, the launcher, Collage and recording preview share the Winc window controls. On macOS, the first native button begins 20 points from the left. AppKit supplies the spacing, and the trailing edge of the group determines where toolbar content may start. On Windows and Linux, minimize, maximize or restore and close measure 28 × 28 with a 2-point gap and 12 points of inset. All three platforms center the controls 26 points below the top. On a maximized window the control hit areas extend to the top. An outer close button also reaches the screen corner. The close button uses the normal close handler, including confirmation for unexported recordings. The maximize button registers for Windows Snap Layouts. Blank header space handles dragging and double-click, while edge and corner drags resize the window. Full screen hides the controls. Capture overlays, pins and floating tools keep their own controls.

The [workspace](../crates/crisp-ui/src/theme/workspace.rs) places a 40-point toolbar inside the main card. History and the launcher keep 6 points of frame color around the card. Expanding History creates a second card for the sidebar with a 6-point gap. Standalone Settings and setup fill the window. Each card corner normally has a 10-point radius. Where it lies inside a native arc, subtract the margin from that arc's radius, retaining at least half the radius. macOS reports the four radii independently. Windows reports 8 points when DWM accepts rounding, returning zero on maximized, arranged or fullscreen windows. The opaque sizing frame extends into the client by one physical pixel at the top for the native DWM shadow.

Linux uses square, opaque windows on both X11 and Wayland. Inset the two strokes by zero and one logical point respectively. Dim the outer stroke to 65% opacity on focus loss. Keep both on tiled windows and omit both when maximized or fullscreen. Capture overlays stay opaque on every backend.

The first Linux panel starts a Settings portal subscription in the disposable UI process. A separate private session bus connection reads `org.gnome.desktop.wm.preferences` → `button-layout` and listens for updates. This works independently of the Screenshot portal. Keep a single-sided layout in desktop order. Combine a split layout on the right in minimize, maximize, close order, respecting omitted buttons. An absent or unrecognized setting uses all three buttons on the right. Settings puts search at the top of its sidebar or below left-side controls. History keeps search in the title row. A thin inset border separates overlapping Linux windows. Window state follows the window manager or compositor, which may decline maximize or minimize requests.

- **Launch at login** is an opt-in, per-user registration. General settings and the CLI read the same LaunchAgent, HKCU Run value or XDG autostart item. `--autostart` joins the single-instance startup path without opening a window or changing clipboard preferences.
- **Local models** live outside the application. The [separate CPU engine](../tools/vision-pack/README.md) runs once per inference. Fetching the matching release asset and pinned weights requires an explicit installation request in Settings, the CLI or a first-use dialog. The host checks the compiled BLAKE3 pin before staging the installer. The installer checks the compressed and expanded SHA-256 hashes of Firefox translation resources, caps decompression by file size and publishes verified directories atomically. OCR assets arrive uncompressed. The model loader verifies the same bytes it passes to the runtime.
- **First-use OCR** checks for system support and existing packs before acting on a selection or pin. The check leaves custom adapters alone and never opens model files. In a packaged build, the user can install PP-OCRv5 and resume, cancel, or retry a failure. Settings and windows in the same UI process share one active OCR download. Each window owns its pending action, which it drops on dismissal without stopping the installer. The CLI tries the agent first, releases any temporary import before prompting, and only asks in an interactive terminal. On Unix the installer creates private directories (0700) even if it runs before the agent. QR scans, text translation and translation consent remain independent.
- **QR scanning** uses the built-in Rust decoder in the vision worker. The `QrFile` control message (129) carries a path to a user-selected PNG or the secure crop. An explicit scan bypasses OCR and additional barcode providers. Results stay local until the user copies one. Never open detected URLs automatically.
- **Recognition and translation** uses the same grouped rows as General. Refresh and focus return check local OCR and both managed translation directions while preserving edits. Always offline (`auto`) tries Apple Translation, a user-supplied adapter and then the managed Firefox/Bergamot pack. An older MarianMT installation can still handle a direction missing from the managed pack. The demo glossary remains available by explicit selection or as a fallback for an unconfigured noninteractive command. Opening Settings and refreshing translation status make no provider requests. Users install the OCR and translation packs independently. Selecting a service never installs a pack, and installation preserves the saved service.
- **First translation** offers Bilibili and Always offline when there is no saved configuration or explicit provider or pack override. The worker returns the caller’s bounded text, language and layout in `TranslationChoiceRequired` (130) before invoking a provider. The originating view owns the pending text. Cancelling drops it. `TranslateFirst` (131) saves the service without overwriting a concurrent choice and continues the translation. An explicit provider bypasses the prompt for one request. Unconfigured, noninteractive CLI calls use `auto` once. Settings distinguish an undecided profile from an explicit offline choice via `needs_choice`.
- **Offline setup** starts only after a real local translation requires a missing English ↔ Simplified Chinese direction. Code blocks and same-language text need no managed download. Adjacent prose lines with different detected languages keep separate boxes. The worker returns the original bounded input in `TranslationPackRequired` (132). The view asks for a separate installation decision even after saving Always offline. Only the direction identifier goes to the installer. After a successful installation the caller uses `TranslateWithProvider` pinned to `firefox` so concurrent settings changes cannot send pending text to a network service. Cancelling drops the pending input and keeps the saved service. The two directions share one engine. Each direction is verified and published atomically in its own model subdirectory.
- **Local translation** uses `fxtranslate` in the external engine to read pinned Bergamot int8 weights, a lexical shortlist and shared or separate SentencePiece vocabularies. Multiple paragraphs for the same managed direction share one load within a request. Code blocks stay out of the engine, placeholders are scoped to their own paragraph, and target-language text keeps its box. System and user-provided adapters still get the first opportunity on each applicable paragraph. The engine exits with the request.
- **Bilibili translation** requires confirmation on first use or an explicit service selection in Settings, the CLI or the agent environment. The existing Translate action uses local OCR for screenshots and sends only the text for translation to the fixed Index-Translate-9B HTTPS endpoint. The worker clears custom endpoint, model and credential settings when switching to Bilibili and ignores their environment overrides. Always offline never contacts this service.
- **Custom services** use a protocol menu with descriptive names, a user-supplied base URL, one masked API key field when needed and a model field when supported. Preserve gateway prefixes and append the selected route exactly once. The worker stores a complete translation endpoint so CLI configurations with custom routes can be preserved. Changing the address or protocol invalidates prior credentials. Save, clear and reset require an explicit Save. Preserve the draft on failure and refresh effective status after acknowledgment.
- **Translation credentials** travel only over the private UI → agent → vision channel. The write request (tag 126) redacts its debug output and rejects human-readable serialization. The worker writes a managed key into a new private directory, then atomically publishes its file reference in `translate.json`. On Unix the directory and file modes are `0700` and `0600`. Only retire a managed key after successful replacement. Preserve external key files. Saved references and effective environment overrides remain separate. An omitted setting preserves its value and an explicit empty field clears it.
- **Model lookup** is an explicit, read-only action. Opening or refreshing the model picker sends a dedicated request (tag 127) to the vision worker. Responses, Chat Completions and Messages use `GET <base>/models` with the selected protocol's authentication. Ollama uses `GET <base>/api/tags`. DeepL has no model field. A draft key is transient. A saved reference can be resolved only for the same provider and complete endpoint. Allow HTTPS and loopback HTTP, reject redirects and keep pagination on the same route. Send no OCR text or image. Limit the lookup to 10 seconds, 12 pages and 2,048 unique IDs. The reply (tag 128) contains IDs and a truncation flag. Show the current selection first when present. Search stays local, selecting changes the draft and dismissing the popover retires the list and request ID. Empty or unsupported lists leave manual entry available.
- **Shortcuts** share one command registry for defaults, editing, hints and dispatch. Settings groups commands by function. The command scope determines which window or selection bar receives a key. A hidden toolbar control remains bindable. Search fields own Delete and Backspace during editing.
  - A command has up to four bindings. The first is its primary hint. The wire and preference strings separate alternatives with ` || `, preserving existing single bindings. A space joins the strokes of a two-stroke window shortcut. The second stroke must arrive within five seconds. Global accelerators remain single-stroke OS registrations. On macOS, the stored token `MacCtrl` distinguishes physical Control from the historical cross-platform `Ctrl` alias for Command.
  - The Winc shortcut row expands from 34 to 108 points over 160 ms. A draft contains the retained keycaps and the pending recording. Save or Enter applies it, while canceling leaves the original bindings intact. Show conflicts before saving. Within a scope, transfer a conflicting binding on explicit save. Reject a conflict between global and window bindings. Keep the original set if OS registration fails.
  - The private UI session requests `ShortcutRecorder` (tag 124) during key search or editing. Temporarily yield registered accelerators to the focused recorder. Restore the saved set on exit, loss of focus or session teardown. Recording uses focused window input only.
- **Filter preview** uses the selected crop as the mosaic grid origin and blur sampling boundary. Resizing a selection also invalidates affected filter pixels inside the overlap. This keeps the visible result and the exported PNG aligned without adding crop commands to undo history.
- **Save PNG** in the editor or an image pin opens the system save dialog. On macOS the chooser is a sheet of the requesting window, even when another display is primary. The editor defaults to `Cmd+S` on macOS and `Ctrl+S` elsewhere. On Wayland only XDG toplevels can be exported as dialog parents. Lower a layer-shell overlay while the chooser is open and restore it on every return path. Cancel returns to the same document. Validate the absolute path and append `.png` if needed. Pass the selected destination to the agent as `SavePng(Some(path))`. Export flattened, sanitized pixels using an atomic write that refuses to replace an existing file. Close the editor only after the agent confirms the destination. Pins remain open and clear their save acknowledgment after two seconds without requiring pointer movement. Failed selection or export preserves edits for retry. CLI and internal exports may still use the default destination. For an `ImportPng` export, the agent waits for the matching editor to close before reporting success to the caller. This frees the editor for the next import. If the UI disconnects after the export completes, the caller still receives the saved result.
- **Region selection** uses signed physical pixels. The agent snapshots windows in front-to-back order before displaying the overlays. Use the first window under the cursor. Preserve the original window ID and full bounds when probing a window that spans displays. Clip the selection to the captured monitor.
  - **Smart** (default) uses sparse scans of the read-only BGRA frame to find nested panels, rounded cards and switches. It works without an accessibility provider. Verify both curved ends of a switch so its thumb stays inside the selected control. Check large layout containers against visible edges, and accept compact native controls even without a painted border. Discard candidates outside the frozen target and crossing rectangles. Merge nearly identical outlines when all four edges agree within two logical points, or four points for the inner and outer edges of a painted stroke. Prefer a native button over a centered focus ring that outlines its label. A late native result must preserve a parent explicitly selected with Tab.
  - **Windows only** offers just the frontmost window when available. **Off** leaves the canvas ready for manual selection. Neither mode queries native controls. Store the default in `UiControlsDto.snap_mode`. Older preferences and v1 messages without the optional suffix select Smart. `capture.toggle-snap` (default `U`) suspends or restores snapping for all monitors in the current capture. From Off it temporarily enables Smart.
  - **Interaction** retains the current bounds while the pointer stays inside, allows a smaller nested hit and falls back to containing ancestors on exit. `Tab` steps outward and `Shift+Tab` inward. Keep the chosen layer through small pointer movements and delayed responses. A click locks the visible suggestion. Dragging always starts at the pointer and supersedes pending detection. Only an explicit selection can authorize PII detection.
  - **Native refinement** runs off the UI thread after the pointer settles. Allow 60 ms for a probe and reject stale session IDs, expired results and answers received during a gesture. macOS checks an existing AX grant and verifies that the control belongs to the captured window. Windows checks visible child HWNDs and UI Automation under the target HWND. Linux uses the existing AT-SPI bus without starting services or reading text. Match the X11 window geometry, including scale. On Wayland only accept unambiguous screen coordinates. If unavailable, retain the pixel layers and any known window. No permission prompt is part of hover or manual selection.
- **Scrolling capture** starts as soon as the user selects a live region or invokes the action on an existing selection. The user scrolls the page. Crisp never sends input or asks for Accessibility for this operation. Measure content displacement in physical pixels, preserving blank document margins that later rows can occupy. Append or prepend only rows beyond the existing canvas. On Stop, sample once more before export to include the last partial movement. Cancel discards the job. Close the matching controls on completion, retain error reporting and open a completed GUI capture in the editor. Frame counts and output paths belong to the control protocol.
- **Recording** starts with a region, format, frame rate (15, 24, 30 or 60 fps) and countdown (0 or 3 seconds). The default is silent GIF at 30 fps with a 3-second countdown. GIF, APNG and WebP remain silent. Offer MP4 only for a usable encoder at the selected dimensions. The macOS package enables `hardware-mp4`. Windows can opt in at build time. Linux can opt in to `linux-ffmpeg` for external software H.264 encoding. Standard Windows and Linux packages enable `sync` only in addition to the default features.
- **Live capture overlays** keep the border, countdown and pause label outside the captured pixels, including during the transition to the first frame. Place the controls in a free strip outside the region when space allows. On Wayland with layer shell, anchor the two panels to the selected output in logical coordinates. A compositor can ignore a toplevel position and center it over the recording. On X11 without a compositor, omit the transparent viewfinder. Desktop tests decode the exported frames and check for overlays.
- **System audio** requires explicit opt-in, MP4, a usable output monitor and AAC encoding. Recheck capabilities at start. Switching to an animation clears the option. Never request the microphone. The media worker keeps 48 kHz stereo PCM on private disk storage. It closes capture on pause, resumes on the active video clock and trims both tracks together. A failed export retains the recording for retry. Audio previews use `RecordPreviewWithAudio` and offer only MP4 export. The preview plays images only. Existing `RecordPreviewReady` messages keep their silent format.
- **MP4 export** starts the audio track at the source timestamp of the first retained video frame on every attempt. On macOS, the offline writer prefers the track farther behind. If AVFoundation blocks it, feed the other writable input. Finish the first exhausted input so the remaining track can drain. Feed PCM in blocks of at most 1,024 stereo frames.
- **Unsaved work** requires explicit confirmation to discard a recording or clear the shelf. Closing an unexported preview follows the same rule as its discard button. Esc dismisses the confirmation. A pending export keeps the preview open. Clearing the shelf affects only the confirmed contents and preserves clipboard history.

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
- **Capture exports** keep the original lease through retries. Plain overlays use `OverlayCommit` (21). Presets that change the canvas and image pins use private `SnapshotCommit` (133). The agent checks the mapped generation and source crop, then recomputes the output dimensions from the padding and aspect preset. Pin provenance lives until the last editor or encoder releases the image. Recalled captures and edited pins inherit their original app and privacy restrictions. If the original event expires or is deleted, an explicit export can still finish without creating history or syncing the image. If a file save or copy succeeds but history fails, the UI confirms the output and reports the history error separately.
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

#### Clipboard History actions

Clipboard History opens at 448 × 480 logical pixels with a single list. Only the sidebar button, search field and window controls share the default header. The system keeps the descriptive window name. Text starts at the leading edge. Only images and colors have thumbnails. Hover for source and time. A click selects, a double-click copies the complete original by event ID and keeps the window open. Enter copies and closes on success. Right-click for item actions. Space opens a preview only when the key is free after text input, IME and popup handling. Below 550 points of available body width, the preview replaces the list. Otherwise the panes share the body. Wrap long strings within the preview. Esc backs out one level at a time and returns to the same row and scroll position.

The 44-point rail below the title bar keeps six labelled, clickable icons with tooltips for All, Images, Text, Favorites, Snippets and Paste queue. Expand it for labels, counts, tags and folders. Below 680 points the expanded rail occupies 164 points and collapses to icons when a group is chosen. Wider windows keep it open at 172–210 points. Show dates only when the rail is expanded and the preview is closed. The launcher and Settings (`Cmd+,` or `Ctrl+,`) use rebindable shortcuts. The FIFO queue retains its order and repeated events. Keep the body free of bottom bars.

The agent sends `HistoryChanged` after writes, organization changes, changes of monitoring state and expiry cleanup. The default list defers loading tags, folders and queue counts until needed. Keep the current page visible during refresh. When the new first page arrives, restore the current selection by event ID and, for repeated queue items, occurrence. Rebuild the visible range and retain the top event and its fractional scroll offset when the user has scrolled away from the beginning. At the beginning, keep new arrivals visible. Search at most one page beyond the previously loaded range. If the item disappears, reset the preview and select the first available row. A pending confirmation cannot move to another ID.

Clipboard History writes to the system clipboard. The user chooses the destination and invokes Paste there. Copying an entry must never activate another window, inject input into it, or request Accessibility permission.

- **Copy** keeps the panel open. **Copy & close** (`Enter` by default) closes it only after a successful write. A failed write keeps the selection available for retry. Color recognition is a preview. The primary action preserves the original representation, including RGB or HSL. Format tiles explicitly copy HEX, RGB, HSL or OKLCH and keep the preview open.
- For text entries, `Shift+Enter` copies plain text by default. Numbered shortcuts, snippets, and the paste queue follow the same clipboard-only rule.
- The paste queue shows each occurrence in FIFO order, including repeated entries. A search within the queue keeps that order. **Copy next** always targets the live head. The agent writes to the clipboard and acknowledges that head in one operation. Only a successful copy consumes an occurrence and closes the panel. An ordinary copy leaves the queue intact.
- `Cmd/Ctrl+1…9` addresses the first nine visible entries. Shift selects plain text. Register all 18 commands in the history scope for recording, conflict checks, dispatch and keycaps. Existing explicit overrides take precedence over newly added defaults. One keystroke can dispatch only one action.
- A preview can show up to 512 characters of original text or 16 KiB of transformed text. Indicate these limits and preserve the original. A transform is explicit. Ignore stale preview replies. For **Copy result**, send `CopyTransformed { event_id, transform }` to the agent, which reads the full source, applies the same transform and publishes the complete result with privacy restrictions intact. Never use the preview as a clipboard payload.
- Delete and Backspace edit the focused search field even when empty or during IME composition. Deleting a record requires confirmation against its original event ID. Esc cancels. A refresh must never substitute the current row for the confirmed event, even if the original disappears.
- The existing `HistoryActionDto::Paste` and `crisp clip paste` names refer to restoring clipboard contents. They do not authorize input into another app.

### 6.2 Ownership-Aware Smart Terminal Paste (Beating MSnip Safely)
macOS caches the result of `NSPasteboardItemDataProvider` after the first read, and Windows publishes `WM_RENDERFORMAT` data globally. Crisp uses **Ownership-Aware Foreground Clipboard Projection** to choose which formats to offer when the user pastes. It never logs global keystrokes or replays `Cmd/Ctrl+V`.

1. Hold an immutable logical screenshot + **clipboard ownership token/generation**.
2. Watch foreground app changes (`NSWorkspace.didActivateApplicationNotification` on macOS, `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` on Windows, `_NET_ACTIVE_WINDOW` on X11) and **only re-project while Crisp still owns the exact same clipboard generation** (zero risk of overwriting external user copies!).
3. Projection modes:
   - **`Terminal`** *(Ghostty, iTerm2, Terminal.app, Windows Terminal, Alacritty, Kitty, WezTerm, Claude Code / Codex CLI)* → Project `PNG + native image + plain-text temp PNG path` (preserves native image formats for CLI image-paste hotkeys while standard paste inserts the path; WSL path translation supported on Windows).
   - **`IDE Integrated Terminal`** *(Cursor / VS Code)* → Prefer lightweight optional extension (`tools/vscode` using `terminalFocus` + `sendText(path, false)`), or confirmed AX/UIA terminal focus; otherwise default safely to `ImageOnly`.
   - **`Chat / Browser / Editor / Unknown`** *(WeChat, Feishu, Slack, Chrome, Cursor Chat, unknown apps)* → Strictly **`ImageOnly`** (zero path leakage).
4. Lazily materialize temp PNGs in a private `0700` directory with random filenames and renewable 24-hour TTL.
5. Provide explicit **Copy Image** and **Copy Path** actions on all platforms, including restricted Wayland, so users can choose the clipboard format even when foreground detection lags.

### 6.3 Storage & Multilingual CJK Search (`crisp-history`)
- **Three Storage Tiers:**
  1. **SQLite (WAL mode, single writer, short read txns, 512 KiB–1 MiB bounded page cache):** Events, Ditto-style hierarchical Groups/Folders, Tags, Pins, Snippets, small text, native format descriptors.
  2. **Content-Addressed Blob Store (BLAKE3 dedup, atomic publish + orphan GC):** Full images, recordings, large clipboard payloads.
  3. **Disposable Cache.** Store up to 512 Unicode scalars and the first thumbnail reference in `event_previews` in the same transaction and vault as the event. Deletion cascades to the preview. A covering index reads native format names in item order without fetching inline clipboard data. Older v2 rows can still be read directly from derived representations. Large HTML on those rows can require additional temporary SQLite memory.
- **Hybrid CJK + Substring Search:**
  - Standard FTS5 tokenizer for words/identifiers **plus** CJK unigram/bigram indexing (solving FTS5 trigram's failure on 1–2 char Chinese queries like `图`, `截图`, `微信`) + optional trigram substring index.
  - Indexes OCR text **with normalized bounding boxes** so searching finds text *inside* historical screenshots and highlights the exact region on preview.
  - Apply image, text and queue filters before the page limit. The private UI uses `HistoryBrowse` (tag 134) for these scopes and retains `HistorySearch` (tag 28) for ordinary queries. Mixed image and text items appear under Images. A queue cursor tracks position because the same event can occur twice.
  - Keep the selected category when the user requests semantic search. The desktop sends `HistorySemantic` (tag 135) for Images, Text or Favorites. Apply the category and expiry filters before limiting each feature to 320 candidates, then rerank up to 512 events. Unfiltered requests retain the original `SemanticSearch` encoding.
  - Rank ordinary results by match quality, frequency and recency. Build a page one item at a time, resuming from the last accepted cursor when OCR matches fill the control frame. Unpaginated views can shorten format badges while retaining the event IDs. Copy always resolves the full event.
  - The private reader signals cancellation by session and request ID while the coordinator is querying SQLite. Closing the connection cancels its outstanding reads. A local encoding failure returns an error on that request without interrupting another editor.
  - When the local clock steps back by less than a second between writes, the agent ties the new entry's stored time with the prior entry. The descending event ID breaks the tie across search pages. Expiry rules and sync use the original observed time.

---

## 7. Full Feature Architecture (SnowShot + Ditto + MSnip + Beyond)

| Domain | Capabilities |
|---|---|
| **Capture** | Region (pixel nudge, aspect lock, magnifier, HEX/RGB/HSL/OKLCH color picker), ranked smart detection (display, available windows, pixel edges and optional native controls, locked once dragging), Full Monitor / All Monitors, Delayed capture, **Bidirectional Scrolling Capture** (coarse-to-fine displacement, fixed header/footer/scrollbar exclusion, multi-patch verification, disk-backed strips ≤128 MiB RAM) |
| **Annotation & Beautify** | Non-destructive vector scene: Select/Move/Resize/Delete, 100+ step command/delta Undo/Redo, Rect, Ellipse, Line, Arrow, Curved Arrow, Freehand Pen, Highlighter, CJK+IME Text, Numbered Steps, Mosaic, Gaussian Blur, Spotlight, **1-Click Local PII Redaction**, Crop, Rounded Corners, Watermark (tiled/badge), CleanShot-style Beautify backdrops/shadows, **Full-Screen Draw Canvas** |
| **Pins, Shelf & Collage** | Frameless always-on-top CPUI windows (`NSPanel` / `WS_EX_NOACTIVATE`), zoom, opacity, click-through, **Live Text selection & in-place translation over pins**, in-place re-annotation, multi-QR floating pills (URL / Wi-Fi password), `Cmd/Ctrl`-drag out PNG, pin text/code/color snippets, Pin workspace save/restore, **Notch-aware Top Staging Shelf**, **Multi-image Collage / Stitch / Split Studio** |
| **Clipboard Manager** | Unlimited persistent history, native format fidelity + format inspector, instant CJK/OCR search, Ditto tree Groups/Folders + Tags + Favorites + Snippets + Sequential Paste Queue, Copy & close (`Enter`), plain-text copy (`Shift+Enter` for text), Transform pipelines (trim, JSON format, URL/Base64, case), Smart Terminal Path Paste, opt-in encrypted P2P LAN Sync |
| **OCR & AI (`vision` worker)** | Apple Vision / WinRT OCR, built-in QR, optional other barcodes, on-demand PP-OCRv5 and Firefox/Bergamot, table → Markdown, math → LaTeX/SVG, in-place and side-by-side translation with code masking |
| **Recording (`media` worker)** | Live ink, LZ4 disk streaming, GIF / APNG / WebP, optional MP4 with opt-in system audio, lossless timeline trim |
| **Device sync (`sync` worker)** | Opt-in pairing and encrypted LAN or Tailscale transfer. Only one writer may hold a device's state directory. Release its lock explicitly on shutdown so a concurrently starting child cannot prevent an immediate restart. |
| **CLI & MCP** | `crisp capture`, `crisp pin`, `crisp clip`, `crisp ocr`, `crisp mcp` over agent IPC with **explicit per-capability authorization** (screen capture and clipboard history access separately gated; never silent unrestricted history access) |

---

## 8. Platform Capability Matrix (`Availability`)

On macOS, startup, capability refresh and Clipboard History never prompt for permission.
Selecting a permission in setup or Settings requests just that permission.
Let the first macOS prompt open its privacy pane, where Crisp must be listed.
Subsequent clicks link directly to that pane even after denial. Store only
whether a request was made. Recheck the OS on return or on an
explicit refresh. Opening the pane or dismissing a dialog cannot establish access.

Platform services report `Available`, `NeedsPermission`, `NeedsUserGesture`, `NeedsCompositorIntegration` or `Unsupported`. A probe may detect a portal even if the interactive command cannot use it. See the [feature matrix in Chinese](FEATURES.zh-CN.md) for entry points and package defaults. The Wayland columns group desktops by advertised protocols.

| Capability | macOS | Windows | Linux X11 | Wayland with capture protocols | Wayland with only a screenshot portal |
|---|---|---|---|---|---|
| Screen capture | ScreenCaptureKit, sRGB | GDI BitBlt | XRandR and MIT-SHM | `wlr-screencopy` or `ext-image-copy-capture` with an output source | Live capture unavailable. Use an existing PNG. |
| Fullscreen overlay | Borderless `NSPanel` per monitor | Borderless opaque Win32 | Borderless | Precise placement requires layer shell | No live capture overlay |
| Optional control snapping | Authorized AX | Child HWNDs and UI Automation | AT-SPI with frozen window bounds | AT-SPI with trusted screen coordinates | No live selection |
| Clipboard monitor | `NSPasteboard.changeCount` | `GetClipboardSequenceNumber` | XFixes | Data control or XWayland bridge | Data control or XWayland bridge |
| Global hotkeys | Carbon | `RegisterHotKey` | X11 grab | Desktop shortcut to `crisp capture --live` | Desktop shortcut to supported CLI actions |
| Terminal image paths | Foreground app or editor extension | Foreground app or editor extension | Active window or editor extension | Explicit Copy Path or editor extension | Explicit Copy Path or editor extension |
| MP4 and system output | Packaged H.264/HEVC, ScreenCaptureKit | Optional build, H.264/HEVC and WASAPI loopback | Optional FFmpeg H.264 build and PulseAudio output monitor | Same as X11 | Optional H.264 file encoding only |
| Offline OCR | Apple Vision or local pack | Probe WinRT OCR, local pack fallback | Local pack | Local pack | Local pack |
| Standard QR | Built in | Built in | Built in | Built in | Built in |
| Other barcodes | Apple Vision | Compatible adapter | Compatible adapter | Compatible adapter | Compatible adapter |
| Offline English ↔ Chinese sentences | Apple Translation or local pack | Local pack | Local pack | Local pack | Local pack |
| Bilibili online translation | Opt-in | Opt-in | Opt-in, curl | Opt-in, curl | Opt-in, curl |
| Background launch at login | User LaunchAgent | HKCU Run | XDG autostart | XDG autostart | XDG autostart |

The matrix describes platform support. Permissions & Diagnostics refreshes the installed OCR provider and OS permissions on entry and when focus returns. Setup checks only screen capture. Only macOS diagnostics offer the optional Accessibility grant for snapping to controls in other apps. Windows and Linux never show macOS permission buttons. The first explicit request per permission in each UI process uses the native prompt. A retry opens System Settings. Never persist a prompt flag across builds or treat a successful settings launch as a grant. Recheck on return and at short intervals for up to 90 seconds after a request. Stop on resolution or when the user leaves. Manual checks only read the OS state. Update permission controls in place. Never append an instruction, notice row or footer to the sidebar, setup or diagnostics. Keep the settings viewport fixed. Use a reserved header icon for details on request, the existing single-line keymap hint for shortcut conflicts and the fixed provider panel for translation errors.

A build without `vision` reports the missing component. The agent reports the actual clipboard service state to Settings and History. Distinguish unknown, active, paused, disabled and unavailable. Show the total only next to All in the sidebar. Show paused, disabled or unavailable states as read-only text in the header. Use transient overlays for action feedback so the content area keeps its full height. Keep the recording switch in Clipboard settings. Only a running service accepts pause or resume. A disabled feature must not be presented as a missing OS permission. The private UI channel distinguishes a disabled monitor from an unavailable backend (`ClipboardMonitorOffline`, tag 118). Keep tag 117 retired. The v1 scroll start message (tag 66) preserves its trailing zero byte and rejects requests for injected input.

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
├── patches/                   # remaining CPUI / cpui-render / winit extensions
├── release/
│   ├── common/                # preflight verifier, tests, icon generator
│   ├── macos/                 # Crisp.app bundle, LSUIElement, signing & Homebrew Cask template
│   ├── windows/               # portable ZIP script, Per-Monitor V2 manifest, Scoop & winget templates
│   └── linux/                 # tarball / AppImage scripts, desktop entry & AppStream metadata
└── tools/
    ├── desktop/               # native window interactions and prototype checks
    ├── sync/                  # two-agent loopback and cross-host checks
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

[Desktop acceptance](../tools/desktop/README.md) exercises the packaged Linux binary under X11 and Sway, the Windows executable on an isolated desktop and the macOS editor with a private fixture. Check file contents, clipboard generations, selection and process state. A synthetic fixture cannot certify live display capture. Wine cannot certify the native Windows display, clipboard or audio stack. Cross-host acceptance uses [two paired agents](../tools/sync/verify_peer.py) and checks payload integrity and listener teardown.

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
4. **Native Host & Color Accuracy (Patch P3/P4):** Mixed DPI, negative origins, macOS Spaces & fullscreen apps, CJK IME, sRGB captures on standard and wide-gamut displays, and Windows FP16 scRGB → SDR tone-mapping (≤1 physical pixel error, no unintended activation, ΔE00 ≤2 for in-gamut sRGB samples).
5. **Sustained Memory Reclamation:** 100 captures + 100 history opens + worker crash + memory-pressure eviction (≤2 s); verify native surfaces via `vmmap`/`footprint`/Task Manager/`smaps`.
6. Test **clipboard fidelity and smart paste** with Ghostty, iTerm2, Windows Terminal, Alacritty, Claude Code, Codex CLI, Cursor/VS Code, WeChat, Slack, Feishu, Chrome and competing clipboard managers. Verify that copying a history entry updates the clipboard while the destination text stays unchanged until the user pastes. Check that projection preserves external copies and never exposes paths to chat apps.
7. **Scale & Secure Export:** 100k multilingual FTS5 benchmark, 5120×28000 scrolling stitch (≤128 MiB), secure-redaction export verification (zero original redacted pixels, OCR text, or metadata).

### Phase 1 — Daily-Driver MVP
- Region, monitor, window, and delayed capture with pixel nudge, magnifier, and color picker.
- Core annotations (rect, ellipse, arrow, pen, text + CJK IME, mosaic, blur, solid redaction), undo/redo, copy, save, basic pin.
- Persistent text, image, file, HTML, and RTF clipboard history with instant CJK search, plain-text copy, privacy blocklist, expiry, and pause toggle.

### Phase 2 — Beat Ditto & MSnip
- Full native clipboard format fidelity, format inspector, Ditto tree groups, tags, favorites, snippets, sequential clipboard copies and cross-platform drag-out.
- Ownership-aware Smart Terminal Path Paste + lightweight VS Code/Cursor extension.
- Pin superpowers: Live Text selection, in-place translation, in-place re-annotation, multi-QR floating pills, click-through, workspace save/restore.
- Offline OCR (`vision` worker), manual opaque redaction with optional selection-only PII detection, Table → Markdown/TSV, Top Staging Shelf, reversible Beautify presets.

### Phase 3 — Beat SnowShot
- Manual bidirectional scrolling capture with disk-backed stitching.
- Full-screen draw canvas and multi-image Collage / Stitch / Split Studio.
- Screen recording with live ink, LZ4 disk streaming, GIF/APNG/WebP, optional MP4 and system output, and lossless timeline trim.
- Opt-in encrypted P2P LAN Sync (`sync` worker) + permission-scoped CLI & MCP integration.

### Phase 4 — Unrivaled Differentiation
- Unified cross-linked timeline (capture → edit → pin → OCR → clipboard reuse).
- Search text *inside* historical screenshots with highlighted bounding-box jump.
- User-configurable local action pipelines & context-aware paste rules.
- Optional Math → LaTeX (zero-WebKit native preview) and local semantic search.
- Published, reproducible cross-platform benchmark suite comparing Crisp against SnowShot, Ditto, and MSnip.
