# Crisp — Agent Engineering Guide & Architecture Invariants

> **Crisp** is a cross-platform (**macOS / Windows / Linux**) native screenshot and clipboard manager written in Rust with **CPUI 0.5.0** (pure CPU-rendered immediate-mode UI, zero GPU context, zero WebView).
>
> **Mission:** Deliver the lowest resident memory footprint, fullest feature set, and fastest interaction of any desktop screenshot + clipboard tool — decisively beating **SnowShot**, **Ditto**, and **MSnip**.
>
> Full architecture specification lives in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md), reproducible release measurements in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md), Phase 0 native host probes in [`docs/SPIKES.md`](docs/SPIKES.md), and scoped renderer patches in [`patches/README.md`](patches/README.md).

---

## 1. Non-Negotiable Product Pillars

1. **True Whole-Process-Tree Memory Reclamation:** Never let UI heaps, font caches, or 5K surfaces permanently ratchet memory. Measure and report the **entire live process tree** (`agent + ui + workers`) using attributable memory (`phys_footprint` on macOS, Private Working Set on Windows, PSS/USS on Linux) alongside RSS.
2. **Predictable First-Frame Capture Latency:** Overlap screen acquisition in the resident agent with UI startup/wake; keep UI warm briefly after use and evict aggressively on idle or memory pressure.
3. **Ditto-Grade Clipboard Fidelity + Trustworthy Smart Paste:** Preserve native OS formats faithfully, honor every privacy/exclusion marker independently, and project terminal paths safely with zero global keylogging and zero path leakage into chat apps.
4. **Honest Platform Capabilities:** Every OS capability reports `Availability` (`Available | NeedsPermission | NeedsUserGesture | NeedsCompositorIntegration | Unsupported`) with a working fallback (especially across Wayland compositors).

---

## 2. Process Topology & Three-Tier Lifecycle

Ship **one multi-call executable `crisp`** (`≤ 8 MiB` stripped per native arch):

```text
crisp                             → start agent or activate existing instance
crisp agent                       → native resident daemon (tray, hotkeys, capture, clipboard, SQLite, IPC)
crisp ui                          → open Clipboard History or first-run setup via the agent
crisp ui --interactive            → disposable CPUI process (overlay, editor, pins, history, shelf, collage, settings)
crisp worker vision               → native OS OCR / external signed OCR packs, QR/barcode, PII, table-to-MD, translate
crisp worker media                → LZ4 disk-spool recording, live ink, lossless trim, GIF/APNG/WebP, optional HW MP4
crisp worker sync                 → opt-in encrypted LAN-first + Tailscale clipboard sync
crisp capture | recall | history  → lightweight CLI triggers over agent IPC
crisp clip | pin | ocr | translate | prefs | sync | mcp | status | ping | pressure | shutdown
```

### Feature & Packaging Rules
- **Cargo defaults:** `default = ["vision", "media"]`; `sync`, `hardware-mp4` and `linux-ffmpeg` are optional Cargo features.
- **Official prebuilt release packages** (`release/{macos,windows,linux}/build_*`) default to `CRISP_RELEASE_FEATURES=sync,hardware-mp4` on macOS and `sync` on Windows and Linux so users get opt-in encrypted sync out of the box with **zero** runtime memory or listeners until explicitly enabled — while every platform executable stays **≤ 8 MiB**.

### Lifecycle Rules
- **Cold Idle (`agent` only):** Zero CPUI, zero font caches, zero capture buffers.
- **Warm Idle (`agent + ui`):** `crisp ui` stays warm for **25 s** after the last visible window/pin closes, retains **zero** full-resolution capture buffers, and exits within **≤ 2 s** under OS memory pressure (`DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` / `CreateMemoryResourceNotification` / Linux PSI). Visible windows, pins and work in progress stay active. OS pressure sends `EvictWhenIdle` and skips the remaining warm period once idle. Only manual `crisp pressure` forces eviction.
- **Workers:** `vision` exits after **25 s** idle; `media` exits immediately upon job completion; `sync` runs only while sync is enabled and exits when disabled/stopped. Heavy third-party runtimes (e.g., ONNX PaddleOCR / Bergamot) ship as separately installed external packs, never linked into the core binary.
- **Hotkey Capture Sequence (macOS/Win/Linux):**
  1. Agent catches hotkey/CLI trigger and immediately snapshots frontmost app identity (PID, bundle ID/exe, window handle), cursor, and monitor topology.
  2. Agent starts screen capture AND wakes/spawns `crisp ui` **concurrently** (macOS: `posix_spawn` inside signed `Crisp.app` with `LSUIElement=true`, startup activation suppressed).
  3. Agent materializes pixels into read-only shared memory (`~3–4 ms` P95 on 5K), hands off descriptor + handle over private IPC, and immediately drops OS acquisition buffers.
  4. UI draws frozen frame, shows non-activating overlay(s), and takes keyboard focus only when actively editing (e.g., text IME).

---

## 3. Workspace Layout & Hard Dependency Boundaries

Root `Cargo.toml` is a **pure virtual workspace** (`default-members = ["crates/crisp"]`), aligned with Winc's top-level minimalism:

```text
crisp/
├── Cargo.toml                     # pure virtual workspace root + profiles + [patch.crates-io]
├── crates/
│   ├── crisp/                     # multi-call executable (src/{main.rs,agent/,cli/,workers/}, tests/, build.rs)
│   ├── crisp-core/                # IDs, formats, geometry, privacy, Availability (zero OS/UI/DB deps)
│   ├── crisp-ipc/                 # versioned Envelope, BoundedVec postcard framing, shm handles & leases
│   ├── crisp-platform/            # OS traits + macos/, windows/, linux/ (X11/Wayland), tray, focus, scroll
│   ├── crisp-history/             # SQLite WAL, BLAKE3 blobs, hybrid CJK FTS5, retention, ChaCha20 vault
│   ├── crisp-clipboard/           # multi-format engine, Wayland/X11/macOS/Win backends, smart terminal projection
│   ├── crisp-capture/             # capture sessions, ranked window detection, disk-backed bidirectional stitcher
│   ├── crisp-document/            # non-destructive AnnotationDocument, 256px BGRA tile LRU, secure redaction export
│   ├── crisp-ui/                  # Winc-styled CPUI host, 5K overlays, pins, history, shelf, collage, settings
│   ├── crisp-vision/              # Apple Vision, Windows WinRT OCR, signed external packs, QR, PII, tables, translate
│   ├── crisp-media/               # live recording, live ink, LZ4 spool & lossless trim, GIF/APNG/WebP, opt HW MP4
│   └── crisp-sync/                # paired-device X25519 + ChaCha20-Poly1305 multi-route LAN / Tailscale sync
├── docs/
│   ├── ARCHITECTURE.md            # full architectural specification
│   ├── BENCHMARKS.md              # reproducible macOS & Linux ARM64 VM release measurements
│   ├── SPIKES.md                  # Phase 0 native capture, overlay, teardown & pressure measurements
│   └── site/                      # static GitHub Pages website (deployed by .github/workflows/pages.yml)
├── patches/                       # remaining CPUI / cpui-render / winit extensions
├── release/
│   ├── common/                    # verify_release.py, test_verify_release.py, icons/generate.py
│   ├── macos/                     # build_app.sh, Info.plist, AppIcon.icns, homebrew/crisp.rb
│   ├── windows/                   # build_zip.ps1, crisp.exe.manifest, crisp.rc/.ico, scoop/, winget/
│   └── linux/                     # build_tarball.sh, build_appimage.sh, .desktop, .svg, AppStream metainfo
└── tools/
    ├── desktop/                   # isolated GUI and prototype regression tests
    ├── sync/                      # paired-agent acceptance tests
    ├── benchmarks/                # suite.py, handoff.py, test_benchmarks.py, spike345_* harnesses
    └── vscode/                    # lightweight VS Code / Cursor integrated-terminal path paste extension
```

### Hard Dependency Invariants (Enforce Strictly!)
- `crisp-core` and `crisp-document` MUST NOT depend on `cpui`, `cpui-render`, `rusqlite`, or OS windowing APIs.
- `crisp agent` code paths MUST NOT require initializing CPUI, HarfRust, Skrifa, inference runtimes, or video encoders. Keep `vision`, `media`, and `sync` cleanly feature-gated.
- `crisp-ui` NEVER opens SQLite directly; `crisp agent` owns persistent storage, retention, thumbnail generation, and privacy enforcement.
- Large capture buffers (e.g., 56.25 MiB 5K snapshots) MUST use OS page-backed allocations (`mmap`/`munmap`, `VirtualAlloc`/`VirtualFree`, or shared memory mappings) — NEVER ordinary heap `Vec<u8>` that stays trapped in allocator free lists.
- Pixel buffers NEVER travel through JSON, Base64, or control messages.
- Keep `Cargo.lock` lean: avoid adding dependencies or duplicating crate versions that threaten the `≤ 8 MiB` per-platform executable budget (especially Linux x86_64).

---

## 4. IPC & Shared-Memory Transport Contract (`crisp-ipc`)

- **Control Channel:** Inherited private Unix `socketpair` (macOS/Linux) / authenticated current-user-only Named Pipe (Windows) for child processes; separate per-user endpoint for CLI/MCP triggers.
- **Framing:** Fixed little-endian header (`Envelope { version: u16, kind: u16, request_id: u64, session_id: u64, payload_len: u32 }`) + single-pass `BoundedVec` `postcard` payload, strict **1 MiB** max control message size.
- **Pixel Handoff:**
  - macOS: unlinked POSIX shared memory (`shm_open` + `shm_unlink`), read-only FD via `SCM_RIGHTS` (future: `IOSurfaceCreateXPCObject` / transferred Mach rights — never global IDs).
  - Windows: unnamed `CreateFileMappingW`, read-only duplicated handle.
  - Linux: sealed `memfd_create`, read-only FD via `SCM_RIGHTS`.
- **Safety:** Validate dimensions, stride, checked byte arithmetic, mapping size, generation, and peer identity on every message. Process death automatically releases outstanding leases; reject stale generations.

---

## 5. 5K Rendering, Winc UI & Scoped CPUI/winit Patches (`patches/`)

- **Overlay Architecture:** One **opaque, borderless CPUI window per participating monitor** (canvas, handles, magnifier, OKLCH/HEX/RGB/HSL color picker, toolbar, and CJK IME in the same window). Reserve transparency (`WS_EX_LAYERED` on Windows) for pins and small utility HUDs — never 5K capture overlays.
- **Tiled Scene Pipeline:** Stable background revision + disjoint strip symmetric-difference damage on selection drag + `256×256` physical-pixel BGRA tile LRU (`256 KiB`/tile) + explicit source revision for Blur/Mosaic + raw pointer history preserved for freehand strokes.
- **CPUI 0.5.0 and remaining patches** (see [`patches/README.md`](patches/README.md))
  - **P1 — Disjoint Custom Damage** uses upstream `CustomArea::damage` and `Frame::damage_rect()`. Submit each edit once across layout passes. Preserve disjoint regions of up to 16 rectangles with buffer-age repair (`0/120` full redraws on 5K selection drag).
  - **P2 — Deterministic Surface Teardown** uses upstream native destruction handling, `CALayer` detach with disabled animations and `IOSurface` pool release. Keep the winit policy that disables nonactivating panel animations.
  - **P3 — Non-Activating Host Policy:** Startup activation suppression + genuine macOS `NSPanel` (`NSNonactivatingPanelMask`, `CanJoinAllSpaces | FullScreenAuxiliary`); Win32 `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`; Wayland `wlr-layer-shell` surface path; Linux omits `wayland-csd-adwaita` and gates `accesskit_unix` behind `linux-a11y`.
  - **P4 — Fast BGRA Blit** uses upstream `Frame::bgra_opaque` and local `Frame::bgra_premultiplied` for translucent pins. Use sRGB for capture, preview, picking, pins and export. Request sRGB from ScreenCaptureKit and use CPUI's standard sRGB `IOSurface`. Keep Windows FP16 scRGB → SDR tone-mapping in `crisp-platform`.
  - **Size & Ergonomics Refinements:** `Container::place_dyn` trampoline, type-erased `Runner<Box<dyn App>>` event loop, `cpui_icons` re-export, and `Alt/Option` modifier propagation for pin controls.
- **Winc UI Surface Invariants (`crisp-ui`):**
  - Four Winc themes (`Daylight`, `RicePaper`, `NightSail`, `DistantHills`) with bilingual (`en` / `zh-CN`) UI.
  - Keep the native windows, [interactive prototype](docs/design/crisp.html), [design guide](docs/design/README.md) and [architecture](docs/ARCHITECTURE.md) in sync.
  - **Window controls** follow Winc. Center native macOS traffic lights and the 28-point Windows and Linux buttons at y = 26. History and the launcher use the Winc 40-point toolbar inside a 6-point frame. Standalone settings and setup fill the window. Keep Linux outer corners square. Keep the window buttons together. Honor a single-sided Linux Settings portal order and group a split layout on the right. Route close through the native close handler.
  - **Desktop launch** opens Clipboard History after first-run setup is acknowledged. Explicit agent mode stays in the background. Keep the launcher optional within the clipboard window. Reopen recent screenshots by their original capture event IDs.
  - **Clipboard History** opens as a searchable 448 × 480 single-column list. Click to select and double-click to copy the full original without closing. Keep the window name available to the OS and assistive technology. Only show the sidebar button, search and window controls in the default header. The collapsed 44-point rail keeps all six category icons clickable. Expand it for labels, counts, tags and folders. Space on a focused list or Preview in the context menu opens Content and Info, replacing the list in narrow windows or sharing the body in wider windows. Esc returns to the same row and scroll position. Wrap long strings. Apply transforms only on request. Preserve original color values unless the user explicitly selects a conversion. Copy the full result from the agent using the event ID and transform. Refresh automatically on agent changes and preserve selection by event ID across reordering.
  - **Shortcuts** share one scoped command registry for settings, conflict detection, dispatch and hints, including all 18 numbered copy commands. While a search field has focus, Delete and Backspace edit the field even when empty.
  - **Destructive actions** require explicit confirmation for deleting a history entry, clearing the staging shelf or discarding an unexported recording. Esc cancels confirmation. A refreshed list must never redirect deletion to another item.
  - **Capture toolbar** defaults to 8 tools and 6 actions. Each item can be reordered, moved to `⋯` or hidden while remaining bindable. For GUI PNG saves, use the system picker and keep edits until the agent confirms the chosen destination.
  - **Capabilities** reflect the running build, service and permissions. Keep scrolling capture manual and stitch the observed motion without input injection. Region selection never requires Accessibility. Only macOS diagnostics offer optional control snapping access. Record silently by default. Offer system output only for MP4 after checking the audio source and encoders. Never select microphone input or silently discard a requested audio track. Keep pause, trim and retry on the video timeline.
  - **Top Staging Shelf** displays bounded agent-provided PNG thumbnails for direct drag-out and Collage.
- *Linux `DragOut`:* Implemented in `crisp-platform` (X11 XDND / Wayland `wl_data_device.start_drag`).

---

## 6. Clipboard, Search, Smart Paste, Sync & Security Invariants

- **Data Model:** Separate `HistoryEvent` (id, timestamp, origin, source_app, privacy_policy, provenance) from `NativeRepresentation[]` (registered format names, item order, transfer semantics, blob ref) and `DerivedRepresentation[]` (searchable text, portable HTML/plain text, thumbnail, OCR spans + bounding boxes).
- **Platform clipboard backends** use macOS `NSPasteboard`, Windows Win32 (`CF_DIB`/`CF_DIBV5` thumbnail decoding), and pure-Rust `#![forbid(unsafe_code)]` Wayland (`ext-data-control-v1` / `zwlr-data-control-v1`) with X11 (`XFixes` + `image/bmp`) fallback.
- **Clipboard History is copy-only.** The user pastes in the destination app. Never reactivate a previous window, inject input, or request Accessibility permission for clipboard history. This also applies to shortcuts, snippets, the queue, `HistoryActionDto::Paste` and `crisp clip paste`. Keep the native UI and design prototype consistent. Show the total only on the All row in the sidebar. Keep history free of bottom bars. Keep the header free of menus and the search field clear of unrelated actions. Open the launcher and settings with their scoped shortcuts. Keep item actions in the row context menu and preview toolbar. Put recording controls in Clipboard settings and show only exceptional recording states in the header. Use transient overlays for action feedback. **Copy** leaves the panel open. **Copy & close** closes it only after a successful write.
- **Hybrid CJK Search (SQLite FTS5):** Word tokenizer **+** CJK unigram/bigram indexing (NEVER trigram-only, which breaks 1–2 char Chinese queries like `图`, `截图`, `微信`) + optional trigram + OCR span bbox index + keyset pagination + bounded SQLite page cache (`512 KiB–1 MiB` resident).
- For **Smart Terminal Path Paste**, use **Ownership-Aware Foreground Clipboard Projection** to select clipboard formats. Never use per-reader delayed rendering, global keylogging or `Cmd/Ctrl+V` replay.
  - Re-project ONLY while Crisp still owns the exact clipboard generation token.
  - `Terminal` (Ghostty, iTerm2, Terminal.app, Windows Terminal, Alacritty, Kitty, WezTerm, Claude Code/Codex CLI): project `PNG + native image + plain-text temp PNG path` (private `0700` dir, random name, 24h TTL, WSL path translation on Win).
  - `Cursor / VS Code` integrated terminal: prefer optional `tools/vscode` (`terminalFocus` + `sendText(path, false)`) or confirmed AX/UIA focus; otherwise strictly `ImageOnly`.
  - `WeChat / Feishu / Slack / Chrome / Cursor Chat / Unknown`: strictly `ImageOnly` (zero path leakage).
  - Always provide explicit `Copy Image` and `Copy Path` actions that write to the system clipboard.
- **Privacy & Secure Redaction:**
  - Honor local history exclusion and cloud/LAN sync exclusion separately (`ExcludeClipboardContentFromMonitorProcessing` vs `CanUploadToCloudClipboard=0`, `org.nspasteboard.ConcealedType` / `TransientType`, and Linux `x-kde-passwordManagerHint` across X11 and Wayland).
  - Blur/Mosaic are cosmetic; **Secure Redaction** (including 1-click local PII detection) is reversible during edit, then **irreversibly flattens sanitized pixels, regenerates thumbnails, and strips original OCR text & sensitive metadata** on export.
- **Encrypted Multi-Route Sync (`crisp-sync`):**
  - Explicit unicast interface binding only (private LAN + Tailscale interfaces; NEVER `0.0.0.0`/`::`; zero listeners when disabled).
  - X25519 key pinning + 6-digit SAS pairing + ChaCha20-Poly1305 AEAD; LAN-first (`600 ms` probe) → automatic Tailscale failover with sticky cooldown → automatic LAN failback. Optional LAN discovery beacons are strictly untrusted hints.
- **Scrolling Capture:** Coarse-to-fine displacement + fixed header/footer/scrollbar exclusion + multi-patch verification + **disk-backed strips/tiles** (`≤ 128 MiB` incremental RAM regardless of length).
- **MCP Security:** Strictly a client adapter over agent IPC; screen capture and clipboard history reads require separate explicit user authorization.

---

## 7. Locked Release Acceptance Budgets

| Metric | macOS | Windows | Linux |
|---|---:|---:|---:|
| Stripped executable (per native arch, incl. `--features sync` in release bundles) | ≤ 8 MiB | ≤ 8 MiB | ≤ 8 MiB |
| Cold idle (headless agent only) | **≤ 12 MiB** | **≤ 16 MiB** | **≤ 16 MiB** |
| Warm idle (agent + UI, 25 s TTL) | **≤ 28 MiB** | **≤ 36 MiB** | **≤ 36 MiB** |
| 100 captures + 60 s cooldown (growth ≤ 4 MiB) | **≤ 16 MiB** | **≤ 20 MiB** | **≤ 20 MiB** |
| Single 5K SDR capture peak | ≤ 320 MiB | ≤ 320 MiB | ≤ 320 MiB |
| Single 5K SDR snapshot handoff P95 | ≤ 8 ms | ≤ 8 ms | ≤ 8 ms |
| Warm / Cold hotkey → visible selection P95 | ≤ 65 / 180 ms | ≤ 75 / 200 ms | ≤ 75 / 200 ms |
| Indexed search (100k multilingual entries) P95 | ≤ 25 ms | ≤ 25 ms | ≤ 25 ms |
| 60 / 120 Hz interactive CPU frame P95 | ≤ 12 / 6 ms | ≤ 12 / 6 ms | ≤ 12 / 6 ms |

*Current verified release runs live in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md). Note: macOS AppKit menu bar tray mode carries fixed OS AppKit/ColorSync overhead (~14 MiB) compared to the headless agent baseline (`2.25 MiB`); always report exact mode alongside numbers.*

---

## 8. Current Maturity & Remaining GA Gates

All Phase 0 spikes (1–7) and Phases 1–4 core features (through Wave 13) are implemented and verified across a five-target GitHub Actions CI matrix (`macos-15`, `ubuntu-24.04`, `ubuntu-24.04-arm`, `windows-latest`, `windows-11-arm`, all ≤ 8 MiB with `--features sync`).

Remaining gates before promoting from `v0.1.0-rc.1` preview to `v0.1.0` GA:
1. **Live Interactive Desktop Smoke Tests:** Verify TCC-authorized live ScreenCaptureKit 5K capture, sRGB color fidelity (ΔE00 ≤ 2 for in-gamut samples), multi-monitor/Spaces overlays, CJK IME editing, and smart terminal paste on real macOS, Windows, and Linux (X11 + Sway/Hyprland/KDE Wayland) graphical sessions.
2. **Cross-Machine Sync Verification:** Validate LAN UDP discovery, LAN → Tailscale failover, and automatic LAN recovery between two distinct physical hosts.
3. **Signed Distribution & Package Manager Backfill:** Optional Apple Developer ID signing + Notarization / Windows Authenticode signing, plus filling published release SHA-256 digests into `release/macos/homebrew/crisp.rb`, `release/windows/scoop/crisp.json`, and `release/windows/winget/KiritoXDone.Crisp.yaml`.
4. **Upstream Patch Retirement** — Contribute remaining host, control and renderer extensions to `DEEIX-AI/cpui` and `winit`. Remove each local override once upstream covers its remaining uses.

---

## 9. Development & Verification Standards

- **Toolchain:** Rust 1.89+ (`edition = "2024"`). Ensure `$HOME/.cargo/bin` is on `PATH`. On macOS, default `vision` builds require Swift and a macOS 26+ SDK.
- **Required Checks Before Finishing Any Task:**
  ```bash
  cargo fmt --all -- --check
  cargo check --workspace --all-targets --locked
  cargo check --workspace --all-targets --no-default-features --locked
  cargo check --workspace --all-targets --all-features --locked
  cargo clippy --workspace --all-targets --locked -- -D warnings
  cargo clippy --workspace --all-targets --no-default-features --locked -- -D warnings
  cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
  cargo test --workspace --locked
  node --test tools/vscode/extension.test.js
  python3 -B release/common/test_verify_release.py
  python3 -B release/common/verify_release.py
  python3 -B -m unittest discover -s tools/benchmarks
  ```
- **Release Size & Bundle Check (macOS):**
  ```bash
  release/macos/build_app.sh
  codesign --verify --deep --strict target/release/Crisp.app
  ```
- **Desktop regression checks:** Follow [tools/desktop/README.md](tools/desktop/README.md) for isolated, platform-specific tests. Distinguish actual desktop, compatibility layer, injected input and synthetic media results.
- **Unsafe Code:** Confine `unsafe` strictly to `crisp-platform`, `crisp-ipc`, and scoped OS interop modules; every `unsafe` block MUST have a concise `// SAFETY:` justification.
- **No Silent Degradation or Benchmark Cheating:** Report exact hardware, build profile, and full-process-tree memory when quoting numbers. Keep commits focused, clean, and well-tested.
