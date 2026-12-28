# Crisp — Agent Engineering Guide & Architecture Invariants

> **Crisp** is a cross-platform (**macOS / Windows / Linux**) native screenshot and clipboard manager written in Rust with **CPUI 0.4.3** (pure CPU-rendered immediate-mode UI, zero GPU context, zero WebView).
>
> **Mission:** Deliver the lowest resident memory footprint, fullest feature set, and fastest interaction of any desktop screenshot + clipboard tool — decisively beating **SnowShot**, **Ditto**, and **MSnip**.
>
> Full specification and empirical M5 Pro measurements live in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md). Read it before making cross-cutting architectural changes.

---

## 1. Non-Negotiable Product Pillars

1. **True Whole-Process-Tree Memory Reclamation:** Never let UI heaps, font caches, or 5K surfaces permanently ratchet memory. Measure and report the **entire live process tree** (`agent + ui + workers`) using attributable memory (`phys_footprint` on macOS, Private Working Set on Windows, PSS/USS on Linux) alongside RSS.
2. **Predictable First-Frame Capture Latency:** Overlap screen acquisition in the resident agent with UI startup/wake; keep UI warm briefly after use and evict aggressively on idle or memory pressure.
3. **Ditto-Grade Clipboard Fidelity + Trustworthy Smart Paste:** Preserve native OS formats faithfully, honor every privacy/exclusion marker independently, and project terminal paths safely with zero global keylogging and zero path leakage into chat apps.
4. **Honest Platform Capabilities:** Every OS capability reports `Availability` (`Available | NeedsPermission | NeedsUserGesture | NeedsCompositorIntegration | Unsupported`) with a working fallback (especially across Wayland compositors).

---

## 2. Process Topology & Three-Tier Lifecycle

Ship **one default multi-call executable `crisp`** (`≤ 8 MiB` stripped per native arch):

```text
crisp                        → start agent or activate existing instance
crisp agent                  → native resident daemon (tray, hotkeys, capture, clipboard, SQLite, IPC)
crisp ui                     → disposable CPUI process (overlay, editor, pins, history, shelf, collage)
crisp worker vision          → native OS OCR, QR/barcode, PII redaction, table-to-Markdown
crisp worker media           → hardware H.264/HEVC recording, live ink, LZ4 GIF/APNG/WebP, trim
crisp worker sync            → opt-in encrypted LAN P2P sync (excluded from default core build)
crisp capture | clip | mcp   → lightweight CLI & permission-scoped MCP client over agent IPC
```

### Lifecycle Rules
- **Cold Idle (`agent` only):** Zero CPUI, zero font caches, zero capture buffers.
- **Warm Idle (`agent + ui`):** `crisp ui` stays warm for **25 s** after the last visible window/pin closes, retains **zero** full-resolution capture buffers, and exits within **≤ 2 s** under OS memory pressure (`DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` / `CreateMemoryResourceNotification` / Linux PSI). Open pins count as active UI.
- **Workers:** `vision` exits after **25 s** idle; `media` and `sync` exit immediately upon job completion. Heavy third-party runtimes (e.g., ONNX PaddleOCR for Linux/Win) ship as separately signed optional packs, never linked into the default core binary.
- **Hotkey Capture Sequence (macOS/Win/Linux):**
  1. Agent catches hotkey/CLI trigger and immediately snapshots frontmost app identity (PID, bundle ID/exe, window handle), cursor, and monitor topology.
  2. Agent starts screen capture AND wakes/spawns `crisp ui` **concurrently** (macOS: `posix_spawn` inside signed `Crisp.app` with `LSUIElement=true`, startup activation suppressed).
  3. Agent materializes pixels into read-only shared memory (`~4 ms` P95 on 5K), hands off descriptor + handle over private IPC, and immediately drops OS acquisition buffers.
  4. UI draws frozen frame, shows non-activating overlay(s), and takes keyboard focus only when actively editing (e.g., text IME).

---

## 3. Workspace Layout & Hard Dependency Boundaries

```text
crisp/
├── Cargo.toml                 # workspace root + multi-call core binary
├── src/
│   ├── main.rs                # mode dispatch (agent / ui / workers / cli / mcp)
│   ├── agent/                 # resident lifecycle, IPC server, coordinator
│   ├── cli/                   # CLI client & permission-scoped MCP adapter
│   └── workers/               # vision, media, sync entrypoints
├── crates/
│   ├── crisp-core/            # IDs, formats, geometry, privacy, Availability
│   ├── crisp-ipc/             # versioned Envelope, postcard framing, shm handles & leases
│   ├── crisp-platform/        # OS traits + macos/, windows/, x11/, wayland/
│   ├── crisp-history/         # SQLite WAL, BLAKE3 blobs, hybrid CJK FTS5, retention/encryption
│   ├── crisp-clipboard/       # multi-format engine, ownership tokens, smart terminal projection
│   ├── crisp-capture/         # capture sessions, ranked detection, bidirectional stitching
│   ├── crisp-document/        # non-destructive AnnotationDocument, 256px tiles, secure export
│   ├── crisp-ui/              # CPUI host, per-monitor overlay, pins, history, Top Shelf, collage
│   ├── crisp-vision/          # OCR, QR, PII redaction, table-to-MD, translation adapters
│   ├── crisp-media/           # recording, live ink, LZ4 GIF/APNG/WebP, lossless trim
│   └── crisp-sync/            # optional paired-device encrypted LAN sync
├── extensions/vscode/         # lightweight VS Code / Cursor integrated-terminal paste bridge
├── packaging/{macos,windows,linux}/
├── benchmarks/
├── tests/
└── docs/ARCHITECTURE.md
```

### Hard Dependency Invariants (Enforce Strictly!)
- `crisp-core` and `crisp-document` MUST NOT depend on `cpui`, `cpui-render`, `rusqlite`, or OS windowing APIs.
- `crisp agent` code paths MUST NOT require initializing CPUI, HarfRust, Skrifa, inference runtimes, or video encoders. Keep `vision`, `media`, and `sync` cleanly feature-gated (`sync` off by default).
- `crisp-ui` NEVER opens SQLite directly; `crisp agent` owns persistent storage, retention, and privacy enforcement.
- Large capture buffers (e.g., 56.25 MiB 5K snapshots) MUST use OS page-backed allocations (`mmap`/`munmap`, `VirtualAlloc`/`VirtualFree`, or shared memory mappings) — NEVER ordinary heap `Vec<u8>` that stays trapped in allocator free lists.
- Pixel buffers NEVER travel through JSON, Base64, or control messages.

---

## 4. IPC & Shared-Memory Transport Contract (`crisp-ipc`)

- **Control Channel:** Inherited private Unix `socketpair` (macOS/Linux) / authenticated current-user-only Named Pipe (Windows) for child processes; separate per-user endpoint for CLI/MCP triggers.
- **Framing:** Fixed little-endian header (`Envelope { version: u16, kind: u16, request_id: u64, session_id: u64, payload_len: u32 }`) + `postcard` payload, strict **1 MiB** max control message size.
- **Pixel Handoff:**
  - macOS: unlinked POSIX shared memory (`shm_open` + `shm_unlink`), read-only FD via `SCM_RIGHTS` (future: `IOSurfaceCreateXPCObject` / transferred Mach rights — never global IDs).
  - Windows: unnamed `CreateFileMappingW`, read-only duplicated handle.
  - Linux: sealed `memfd_create`, read-only FD via `SCM_RIGHTS`.
- **Safety:** Validate dimensions, stride, checked byte arithmetic, mapping size, generation, and peer identity on every message. Process death automatically releases outstanding leases; reject stale generations.

---

## 5. 5K Rendering & Scoped CPUI/winit Patch Plan (P1–P4)

- **Overlay Architecture:** One **opaque, borderless CPUI window per participating monitor** (canvas, handles, magnifier, color picker, toolbar, and CJK IME in the same window). Reserve transparency (`WS_EX_LAYERED` on Windows) for pins and small utility HUDs — never 5K capture overlays.
- **Tiled Scene Pipeline:** Stable background revision + disjoint strip symmetric-difference damage on selection drag + `256×256` physical-pixel BGRA tile LRU (`256 KiB`/tile) + explicit source revision for Blur/Mosaic + raw pointer history preserved for freehand strokes.
- **Required Upstreamable Patches (`[patch.crates-io]` until merged into `DEEIX-AI/cpui`):**
  - **P1 — Disjoint Custom Damage:** Caller-provided dirty rects on `CustomArea`; decompose overlapping strips into disjoint spans before merging; expand bounded region from 3 to ~16 disjoint rects while preserving buffer-age repair (fixes `region.rs` 4 px overlap → 64% full-screen redraw regression).
  - **P2 — Deterministic Surface Teardown:** Call `set_occluded(true)`, clear native layer/surface refs, and unmap buffers across every close/destroy path (fixes 56.25 MiB `IOSurface` retention on macOS).
  - **P3 — Non-Activating Host Policy:** Skip startup `activateIgnoringOtherApps` in winit macOS adapter; genuine macOS `NSPanel` (`NSNonactivatingPanelMask`, `CanJoinAllSpaces | FullScreenAuxiliary`); persist Windows `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` inside winit's extended-style generator; Wayland `wlr-layer-shell` surface creation path.
  - **P4 — Fast BGRA Blit & Display Color:** Stride-aware opaque BGRA row-copy fast path on `Frame`; source-matching `CGColorSpace` (Display P3) on macOS `IOSurface` (zero P3 color flash); Windows FP16 HDR → SDR tone-mapping on capture.
- *Linux `DragOut`:* CPUI 0.4.3 supports macOS & Windows only; implement Linux X11 XDND / Wayland `wl_data_device.start_drag` in `crisp-platform`.

---

## 6. Clipboard, Search, Smart Paste & Security Invariants

- **Data Model:** Separate `HistoryEvent` (id, timestamp, origin, source_app, privacy_policy, provenance) from `NativeRepresentation[]` (registered format names, item order, transfer semantics, blob ref) and `DerivedRepresentation[]` (searchable text, portable HTML/plain text, thumbnail, OCR spans + bounding boxes).
- **Hybrid CJK Search (SQLite FTS5):** Word tokenizer **+** CJK unigram/bigram indexing (NEVER trigram-only, which breaks 1–2 char Chinese queries like `图`, `截图`, `微信`) + optional trigram + OCR span bbox index + keyset pagination + bounded SQLite page cache (`512 KiB–1 MiB` resident).
- **Smart Terminal Path Paste:** Use **Ownership-Aware Foreground Clipboard Projection** — NEVER per-reader delayed rendering (macOS caches `NSPasteboardItemDataProvider` after first read) and NEVER global keylogging or speculative `Cmd/Ctrl+V` replay.
  - Re-project ONLY while Crisp still owns the exact clipboard generation token.
  - `Terminal` (Ghostty, iTerm2, Terminal.app, Windows Terminal, Alacritty, Kitty, WezTerm, Claude Code/Codex CLI): project `PNG + native image + plain-text temp PNG path` (private `0700` dir, random name, 24h TTL, WSL path translation on Win).
  - `Cursor / VS Code` integrated terminal: prefer optional `extensions/vscode` (`terminalFocus` + `sendText(path, false)`) or confirmed AX/UIA focus; otherwise strictly `ImageOnly`.
  - `WeChat / Feishu / Slack / Chrome / Cursor Chat / Unknown`: strictly `ImageOnly` (zero path leakage).
  - Always provide explicit `Paste Image` and `Paste Path` actions everywhere.
- **Privacy & Secure Redaction:**
  - Honor local history exclusion and cloud/LAN sync exclusion separately (`ExcludeClipboardContentFromMonitorProcessing` vs `CanUploadToCloudClipboard=0`, `org.nspasteboard.ConcealedType` / `TransientType`).
  - Blur/Mosaic are cosmetic; **Secure Redaction** (including 1-click local PII detection) is reversible during edit, then **irreversibly flattens sanitized pixels, regenerates thumbnails, and strips original OCR text & sensitive metadata** on export.
- **Scrolling Capture:** Coarse-to-fine displacement + fixed header/footer/scrollbar exclusion + multi-patch verification + **disk-backed strips/tiles** (`≤ 128 MiB` incremental RAM regardless of length).
- **MCP Security:** Strictly a client adapter over agent IPC; screen capture and clipboard history reads require separate explicit user authorization.

---

## 7. Locked Release Acceptance Budgets

| Metric | macOS | Windows | Linux |
|---|---:|---:|---:|
| Stripped core binary (per native arch) | ≤ 8 MiB | ≤ 8 MiB | ≤ 8 MiB |
| Cold idle (agent only) | **≤ 12 MiB** | **≤ 16 MiB** | **≤ 16 MiB** |
| Warm idle (agent + UI, 25 s TTL) | **≤ 28 MiB** | **≤ 36 MiB** | **≤ 36 MiB** |
| 100 captures + 60 s cooldown (growth ≤ 4 MiB) | **≤ 16 MiB** | **≤ 20 MiB** | **≤ 20 MiB** |
| Single 5K SDR capture peak | ≤ 320 MiB | ≤ 320 MiB | ≤ 320 MiB |
| Single 5K SDR snapshot handoff P95 | ≤ 8 ms | ≤ 8 ms | ≤ 8 ms |
| Warm / Cold hotkey → visible selection P95 | ≤ 65 / 180 ms | ≤ 75 / 200 ms | ≤ 75 / 200 ms |
| Indexed search (100k multilingual entries) P95 | ≤ 25 ms | ≤ 25 ms | ≤ 25 ms |
| 60 / 120 Hz interactive CPU frame P95 | ≤ 12 / 6 ms | ≤ 12 / 6 ms | ≤ 12 / 6 ms |

---

## 8. Execution Roadmap (Phase 0 First!)

Do **not** jump ahead to full editor polish before **Phase 0 Spikes 1–5** pass their gates:

1. **Spike 1:** Signed multi-call lifecycle (100 launches, zero Dock flash, zero focus steal, TCC attribution, stripped core ≤ 8 MiB).
2. **Spike 2:** Real capture + shared-memory handoff (≤ 8 ms P95, zero leaked FDs/handles on cancel or crash).
3. **Spike 3:** Visible 5K overlay + P1/P2 patches (diagonal drag, magnifier, toolbar, triple-buffer rotation, zero full redraws on ordinary drags, 60/120 Hz budgets).
4. **Spike 4:** Native host + color accuracy + P3/P4 patches (mixed DPI, negative origins, Spaces/fullscreen, CJK IME, P3 & HDR ΔE00 ≤ 2).
5. **Spike 5:** Sustained memory (100 captures, 100 history opens, worker crashes, ≤ 2 s pressure eviction, verified with `vmmap`/`footprint`/Task Manager/`smaps`).
6. **Spike 6:** Clipboard fidelity + Smart Terminal Paste matrix (Ghostty, iTerm2, Windows Terminal, Alacritty, Claude Code, Codex, Cursor/VS Code, WeChat, Slack, Feishu, Chrome).
7. **Spike 7:** Scale & secure export (100k CJK FTS5 search, 5120×28000 scrolling stitch ≤ 128 MiB, secure-redaction export audit).

Then proceed: **Phase 1 (Daily-Driver MVP)** → **Phase 2 (Beat Ditto & MSnip)** → **Phase 3 (Beat SnowShot)** → **Phase 4 (Unrivaled Unified Intelligence & Published Benchmarks)**.

---

## 9. Development & Verification Standards

- **Toolchain:** Rust 1.89+ (`edition = "2024"`). Ensure `$HOME/.cargo/bin` is on `PATH`.
- **Required Checks Before Finishing Any Task:**
  ```bash
  cargo fmt --all -- --check
  cargo check --workspace --all-targets
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  ```
- **Unsafe Code:** Confine `unsafe` strictly to `crisp-platform`, `crisp-ipc`, and scoped OS interop modules; every `unsafe` block MUST have a concise `// SAFETY:` justification.
- **No Silent Degradation or Benchmark Cheating:** Report exact hardware, build profile, and full-process-tree memory when quoting numbers. Keep commits focused, clean, and well-tested.
