<p align="center">
  <img src="./release/linux/crisp.svg" alt="Crisp" width="128" />
</p>

<h1 align="center">Crisp</h1>

<p align="center">
  <strong>C</strong>PUI · <strong>R</strong>ust · <strong>I</strong>nstant · <strong>S</strong>nip &amp; <strong>P</strong>aste
</p>

<p align="center">
  A lighter, faster, native screenshot and clipboard manager built with Rust and CPUI.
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

Crisp is a cross-platform native screenshot and clipboard manager written in Rust with [CPUI](https://github.com/DEEIX-AI/cpui) (pure CPU-rendered immediate-mode UI — zero GPU context, zero WebView). One stripped executable (`≤ 8 MiB`) runs the resident agent, disposable interactive UI, CLI, permission-scoped MCP server, and on-demand workers. When you finish a capture or close a window, the UI process exits after a short warm window and returns memory to the operating system instead of ratcheting RAM upward.

What **Crisp** stands for:

- **C — CPUI**: Pure CPU-rendered immediate-mode UI with zero GPU context and zero WebView bloat.
- **R — Rust**: Native multi-role process architecture (`agent` / `ui` / `worker`) in a single `≤ 8 MiB` binary with deterministic whole-process-tree memory reclamation.
- **I — Instant**: Zero-copy read-only shared-memory handoff, 5K 120 Hz dirty-region redraw, and millisecond CJK + OCR history recall.
- **S — Snip**: 5K region, window, and multi-monitor capture, bidirectional scrolling stitch, screen recording, non-destructive annotation, OCR, and irreversible PII redaction.
- **P — Paste**: Full-format clipboard history, hybrid CJK search, ownership-aware smart terminal path paste, and hover-reveal floating pins.

### Release builds

[CI run 52474789247](https://github.com/KiritoXDone/crisp/actions/runs/52474789247) at `514823a` measured the stripped release executables. All three fit the **8 MiB** limit with `--features sync` built in. Sync stays off until you enable it.

| Platform and packaging guide | Release archive | Executable size |
| --- | --- | ---: |
| [macOS arm64](release/macos/README.md) | `Crisp-macos-arm64.tar.gz` | 5.85 MiB (5.87 MiB ad hoc signed) |
| [Windows x86_64](release/windows/README.md) | `crisp-windows-x86_64.zip` | 7.05 MiB |
| [Windows arm64](release/windows/README.md) | `crisp-windows-arm64.zip` | ≤ 8 MiB (CI gated) |
| [Linux x86_64](release/linux/README.md) | `crisp-linux-x86_64.tar.gz` | 7.82 MiB |
| [Linux aarch64](release/linux/README.md) | `crisp-linux-aarch64.tar.gz` | ≤ 8 MiB (CI gated) |

### macOS benchmarks

The synthetic benchmarks used an Apple M5 Pro (Mac17,9, 24 GiB, macOS 27.3) and a separate stripped release build with full LTO, size optimization and the default `vision` and `media` features. Idle memory includes the entire live process tree.

| Measure | Result | Budget |
| --- | ---: | ---: |
| Cold idle (`agent` only, `phys_footprint` / RSS) | 2.25 MiB / 9.53 MiB | ≤ 12 MiB |
| Warm idle (`agent + ui`, 25 s TTL, `phys_footprint` / RSS) | 4.58 MiB / 19.02 MiB | ≤ 28 MiB |
| After 100 captures + 60 s cooldown (`phys_footprint` / RSS) | 2.36 MiB / 9.91 MiB (+0.11 MiB footprint) | ≤ 16 MiB (≤ 4 MiB growth) |
| 5K (`5120 × 2880`) shared-memory handoff (P95) | 3.16 ms | ≤ 8 ms |
| 5K offscreen selection drag at 60 / 120 Hz (CPU frame P95) | 0.75 ms (0 misses, 0/120 full redraws) | ≤ 12 / 6 ms |
| 100,000-event hybrid CJK + OCR search (worst warm / cold P95) | 7.67 ms / 7.64 ms | ≤ 25 ms |
| `5120 × 28000` scrolling stitch peak (standalone `phys_footprint` / RSS) | 58.17 MiB / 58.72 MiB (0 errors) | ≤ 128 MiB |

The [benchmark report](docs/BENCHMARKS.md) also covers a Linux ARM64 VM. Windows and Linux x86_64 builds and tests passed in CI. Live desktop smoke testing is ongoing on both platforms. See the [architecture guide](docs/ARCHITECTURE.md) for the process model, privacy invariants and release budgets.

## Features

**[v0.1.0 highlights](CHANGELOG.md#interface-and-desktop-polish)**

- **Winc two-pane Clipboard History** pairs a visual-first feed (`46×34` thumbnails, date grouping, unified `Groups` popover) with a content-first preview card. Manual inline text transforms never auto-mutate stored clips.
- **Top Staging Shelf** shows real image thumbnails (including `CF_DIB`/`DIBV5`/`BMP` clipboard images outside Vault mode) for direct drag-out or Collage.
- **Streamlined capture capsule** defaults to 8 core tools + 6 core actions (zero `⋯` duplication), with Settings toggles for all 13 annotation tools and extended quick actions.

| Area | Capabilities |
| --- | --- |
| Capture | Region, window, monitor, all-display, and delayed capture over read-only shared memory (`ScreenCaptureKit` on macOS, X11 MIT-SHM / wlroots layer-shell on Linux, Win32/DXGI on Windows); reopen any of the last 256 captures via `recall` without re-reading the screen |
| Annotation & Redaction | Non-destructive vector layers (arrows, shapes, freehand ink, highlighter, CJK IME text, step counters, blur/mosaic, crop, backdrops, watermarks) with `Shift` 1:1 / 15° snapping, double-click commit, 4-format color picker (`HEX` / `RGB` / `HSL` / `OKLCH`), full-screen whiteboard (`draw`), and irreversible **Secure Redaction** with local PII detection that flattens covered pixels, scrubs original OCR text, and regenerates thumbnails on export |
| Floating Pins | Frameless hover-reveal image, text, and temporary file cards with zoom, opacity, click-through, keyboard controls (`+`/`-`/`0`, `[`/`]`, `Cmd/Ctrl+S`, `Esc`), `Alt`-hold pixel eyedropper, drag-out, and named pin workspaces (`save` / `restore`) |
| Clipboard & History | Ditto-grade multi-format storage backed by SQLite WAL and BLAKE3 content-addressed blobs (macOS `NSPasteboard`, Windows Win32, Linux native Wayland `ext-data-control`/`zwlr-data-control` + X11 `XFixes`); hybrid CJK unigram/bigram + word FTS5 and OCR span search; `Cmd/Ctrl+1..9` instant paste, nested folders, tags, snippets, paste queue, format inspector, provenance timeline, 11 text transforms, and local automation rules |
| Smart Terminal Paste | Ownership-aware foreground clipboard projection with zero global keylogging: recognized terminals receive a private 24 h temp PNG path alongside image formats, while chat apps and browsers strictly receive images only; includes a lightweight [VS Code / Cursor extension](tools/vscode) |
| Privacy & Vault | Independently honors local history exclusions, cloud/sync exclusions, concealed/transient markers (`org.nspasteboard.*`, Windows exclusion formats, Linux `x-kde-passwordManagerHint`), and blocked password managers; optional `--vault` mode encrypts database snapshots and blobs at rest (`ChaCha20-Poly1305`) |
| Vision & Translation | Offline vision worker for native OCR with bounding boxes (Apple Vision on macOS, `Windows.Media.Ocr` on Windows, optional `BLAKE3`-pinned external OCR/barcode packs on Linux/Windows), QR/barcodes, PII detection, table-to-Markdown, LaTeX/SVG math rendering, and code-preserving screen/text translation (offline Apple Translation, optional Bergamot packs, bundled glossary, plus opt-in Ollama / OpenAI-compatible / DeepL) |
| Scrolling, Recording & Studio | Bidirectional disk-backed scrolling stitch (`≤ 128 MiB` RAM), region recording with live ink and lossless LZ4 timeline trimming to GIF / APNG / WebP (plus optional hardware H.264/HEVC MP4 on macOS), Top Staging Shelf, Collage Studio (`h` / `v` / `grid` / `bento`), image splitting, multi-page PDF, and batch PNG export |
| Interface | Pure CPU-rendered Winc-inspired UI with `cpui-icons`, four built-in themes (**Night Flight**, **Daylight**, **Rice Paper**, **Distant Hills**, plus `System`), English and Simplified Chinese localization, and customizable toolbars |
| MCP & Sync | Permission-scoped MCP server over stdio (`crisp_status` by default, `capture`, `history` and `ocr` granted explicitly per session) and opt-in encrypted clipboard sync with LAN preference and Tailscale failover |

## Platforms

| Platform | Requirements | Installers & Packages |
| --- | --- | --- |
| macOS | macOS 14+ runtime (macOS 26+ SDK & Swift for default source builds), Apple silicon | Drag-to-Applications DMG (`release/macos/build_dmg.sh`), ad hoc signed `Crisp.app` (`release/macos/build_app.sh`), portable `.tar.gz`, Homebrew Cask |
| Linux | x86_64 or ARM64, glibc (Ubuntu 24.04+), X11 or Wayland | Debian/Ubuntu `.deb` (`release/linux/build_deb.sh`), Fedora/RHEL/openSUSE `.rpm` (`release/linux/build_rpm.sh`), portable `.AppImage` (`release/linux/build_appimage.sh`), `.tar.gz` |
| Windows | Windows 10/11 x86_64 or ARM64, MSVC toolchain & Windows SDK | Per-user Inno Setup installer (`Crisp-Setup-{x86_64,arm64}.exe`, `release/windows/build_installer.ps1`), portable `.zip` (`release/windows/build_zip.ps1`), Scoop & winget manifests |

See the [changelog](CHANGELOG.md) for release notes and [GitHub Releases](https://github.com/KiritoXDone/crisp/releases) for published installers, portable archives, and `SHA256SUMS.txt`.

### macOS App & Menu Bar Tray

Double-click `Crisp.app` in Finder to start the agent with its menu bar icon and global shortcuts. Opening the app again brings up Clipboard History. To build and launch the signed bundle from a shell (ad hoc signed by default):

```sh
release/macos/build_app.sh
codesign --verify --deep --strict target/release/Crisp.app
open target/release/Crisp.app
```

From the CLI, `crisp agent` and the unbundled `crisp` start headless. Pass `crisp agent --tray` to opt into the menu bar. An existing headless agent can open history while staying headless; run `crisp shutdown` before opening `Crisp.app` to switch modes. Setting `CRISP_RUNTIME_DIR` disables automatic tray startup even inside the bundle.

The menu bar registers **Cmd+Option+A** (region capture), **Cmd+Option+S** (primary display), and **Cmd+Option+V** (clipboard history). For live capture, grant Screen Recording access via **Settings & Permissions... → Open Privacy Settings** in the menu bar or **Grant Screen Recording...** in the launcher; Crisp rechecks access when you return.

## Command Line

Start the resident agent in one shell (or open `Crisp.app`), then invoke client commands from any shell sharing the same `PATH` and runtime directory:

```sh
crisp agent                               # start headless resident agent (25 s warm UI TTL)
crisp ui                                  # open standalone CPUI launcher
crisp capture --live                      # interactive region capture (or --mode monitor|all|delay-ms N)
crisp recall                              # reopen latest stored capture in the editor (recall 1 for previous)
crisp history                             # open Clipboard History workbench
crisp clip search 截图 --limit 10          # hybrid CJK + OCR history search
crisp clip paste 42                       # restore native formats to clipboard (add --plain for plain text)
crisp pin input.png                       # open floating pin (or --text "..." / --file report.pdf)
crisp ocr input.png                       # offline OCR, barcodes, PII, and table extraction (JSON)
crisp translate --live                    # drag over screen text for live code-preserving translation
crisp prefs --theme dark --cards          # configure appearance (system|light|dark, --cards|--list, --hide-tool)
crisp status                              # inspect agent/UI PIDs, leases, and last handoff timing
crisp shutdown                            # stop the agent and all children cleanly
```

Running `crisp` with no arguments starts the agent or activates the existing instance. Use `crisp ping` to check connectivity, `crisp pressure` to exercise memory-pressure eviction, and `crisp agent --warm-idle-ms 350` (or `CRISP_WARM_IDLE_MS`) to tune the warm UI timeout.

<details>
<summary>Data isolation &amp; encrypted vault</summary>

- **Data directory:** Defaults to `~/Library/Application Support/Crisp` on macOS, `%LOCALAPPDATA%\Crisp` on Windows, and `$XDG_DATA_HOME/crisp` or `~/.local/share/crisp` on Linux. Override with `--data-dir PATH` or `CRISP_DATA_DIR` (flag takes precedence).
- **Disable clipboard monitoring:** `crisp agent --no-clipboard` or `CRISP_NO_CLIPBOARD=1`.
- **Isolated runtime:** Set `CRISP_RUNTIME_DIR` for a separate private endpoint (on Unix, use a short user-owned `0700` directory; on Windows, this namespaces the current-user-only named pipe). Unless overridden, data is placed under `$CRISP_RUNTIME_DIR/data` and isolated agents disable system clipboard access by default. macOS also supports a private named pasteboard via `CRISP_PASTEBOARD_NAME`.
- **Encrypted history (`--vault`):** Start the agent with `--vault` and exactly one of `CRISP_VAULT_PASSPHRASE_FILE` or `CRISP_VAULT_PASSPHRASE` (nonempty UTF-8 passphrase; trailing line endings stripped):

```sh
CRISP_VAULT_PASSPHRASE_FILE="$HOME/.config/crisp/vault-key" crisp agent --vault
```

Vault mode unlocks a separate `vault` directory storing encrypted database snapshots and blobs, with no automatic migration or password recovery and without file-based history thumbnails. Saved images, temporary paste paths, UI preferences, sync identity, and paired devices remain outside the vault.

</details>

<details>
<summary>Capture, recall, pins, whiteboard &amp; preferences</summary>

```sh
crisp capture --live
crisp capture --live --mode monitor
crisp capture --live --mode all
crisp capture --live --mode delay-ms 1500
crisp capture --file input.png --action save   # copy | path | save | pin | ocr
crisp recall                                   # offset 0..255
crisp recall 1
crisp ocr input.png
crisp pin input.png
crisp pin --file report.pdf
crisp pin --text "Remember this"
crisp pin --close 42
crisp pin workspace save desk
crisp pin workspace list
crisp pin workspace restore desk
crisp draw
crisp draw close
crisp settings
crisp prefs
crisp prefs --theme dark --cards --hide-tool pen --hide-tool blur
crisp prefs --theme system --list
```

- `capture --file` runs an existing PNG through the export protocol (`copy`, `path`, `save`, `pin`, `ocr`) without reading the screen. Plain `crisp capture` runs the synthetic `5120 × 2880` BGRA8 transport probe against headless `ui --managed`.
- `recall [OFFSET]` reopens stored PNG captures (`0..255`), skipping expired events, clipboard images, and standalone pins without modifying history.
- Open pins keep the UI process alive; file cards (`pin --file`) stay out of history and saved workspaces and never modify the source file on close.
- UI preferences persist in `ui_prefs.json` without starting the UI or opening SQLite. Select stays visible in the editor toolbar; use `crisp settings` to switch between all four themes (**Night Flight**, **Daylight**, **Rice Paper**, **Distant Hills**), language (**English** / **简体中文**), and hidden tools.

</details>

<details>
<summary>Clipboard organization, rules &amp; VS Code / Cursor terminal bridge</summary>

```sh
crisp clip status
crisp clip list --limit 20
crisp clip search 图
crisp clip search 截图 --substring --favorites --limit 10
crisp clip paste 42
crisp clip paste 42 --plain
crisp clip path 42
crisp clip fav 42
crisp clip pin 42
crisp clip delete 42
crisp clip prune
crisp clip pause
crisp clip resume

# Folders, tags, snippets, semantic ranking, transforms & paste queue
crisp clip folders create Projects
crisp clip folders create Screenshots 1
crisp clip folders move 42 2
crisp clip tags add 42 review
crisp clip list --folder 2 --tag review
crisp clip snippets set 42 shot
crisp clip snippets
crisp clip formats 42
crisp clip timeline 42
crisp clip semantic "screen capture" --limit 10
crisp clip transform 42 json-pretty
crisp clip queue enqueue 42
crisp clip queue status
crisp clip queue pop
crisp clip queue clear

# Local automation rules
crisp clip rules set notes copy-text '*invoice*' 'tag:billing|folder:Invoices|expire:86400'
crisp clip rules set shots capture '*' 'tag:screen'
crisp clip rules set words ocr '*review*' 'transform:trim|tag:review'
crisp clip rules set keep-image paste 'com.example.*' image-only
crisp clip rules
crisp clip rules remove notes
crisp clip path --json
```

- `paste` restores native formats (or plain text with `--plain`) without ever replaying global keystrokes. Temporary PNGs live in a private `tmp-pngs` directory with a 24-hour expiry policy.
- `transform` returns a preview up to 16 KiB while preserving the source (`trim`, `plain-text`, `json-pretty`, `json-minify`, `url-encode`, `url-decode`, `base64-encode`, `base64-decode`, `uppercase`, `lowercase`, `title-case`).
- Rules execute after privacy checks. Triggers include `copy` / `copy-text`, `ocr`, `copy-image`, `capture`, and `paste`; append `off` to store disabled.
- The [VS Code / Cursor extension](tools/vscode) calls `crisp clip path --json` on a terminal-focused gesture (**Cmd+Option+Shift+V** on macOS, **Ctrl+Alt+Shift+V** elsewhere), returning `{"path":"/absolute/file.png"}` only while Crisp owns the active image generation without touching the global clipboard.

</details>

<details>
<summary>Shelf, collage, image splitting, PDF &amp; batch PNG export</summary>

```sh
crisp shelf add 42
crisp shelf
crisp shelf remove 42
crisp shelf clear

crisp collage
crisp collage horizontal strip.png a.png b.png
crisp collage 'grid;gap=8;padding=12;radius=6;backdrop=Ocean' grid.png a.png b.png
crisp collage bento hero.png a.png b.png c.png
crisp split strip.png 2 vertical slices

crisp pdf report.pdf --page a4 first.png second.png
crisp pdf scroll.pdf --split-height 1800 tall.png
crisp batch-export previews --scale-percent 50 first.png second.png
crisp batch-export thumbnails --max-dim 256 first.png second.png
```

- Collage supports `h` / `horizontal`, `v` / `vertical`, `grid`, and `bento` layouts with `Transparent`, `Sunset`, `Ocean`, `Slate`, `Emerald`, `CleanLight`, and `CleanDark` backdrops (128 MiB decoded input limit).
- `pdf` writes an atomic image-only PDF 1.4 (`--page fit|a4|letter`, optional `--split-height N`, up to 256 static PNGs / 128 MiB decoded) and refuses to overwrite existing files or links.
- `batch-export` stages metadata-free PNGs (`batch-0001.png`, ...) with optional `--scale-percent 1..100` or `--max-dim N` without enlarging smaller images.

</details>

<details>
<summary>MCP server over stdio</summary>

Configure an MCP client to launch `crisp mcp` with the same runtime directory as the running agent. The adapter speaks newline-delimited JSON-RPC 2.0 (`initialize`, `tools/list`, `tools/call`). Only `crisp_status` is enabled by default; denied calls return `PermissionDenied` (`-32001`).

| Tool | Required grant | Arguments |
| --- | --- | --- |
| `crisp_status` | None | Empty object |
| `crisp_capture` | `capture` | Optional `mode` (`region`, `monitor`, or `all`) |
| `crisp_history_search` | `history` | `query` and optional `limit`, `substring`, `favorites` |
| `crisp_ocr` | `ocr` | Absolute PNG `path` outside agent storage and private exports |

Grants apply per running agent session and reset on shutdown; only the local control CLI can change them:

```sh
crisp mcp grant history
crisp mcp <<'RPC'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"example","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"crisp_history_search","arguments":{"query":"截图","limit":5}}}
RPC
crisp mcp revoke history
```

</details>

<details>
<summary>Translation, math &amp; optional Bergamot offline packs</summary>

```sh
crisp math 'x² + y² = z²' --svg
crisp translate status
crisp translate zh 'Hello `cargo test` world' --side-by-side
crisp translate --provider glossary en '截图'
crisp translate --live

# Persistent HTTP provider configuration (opt-in)
crisp translate config --provider ollama --model llama3.2
crisp translate config --provider openai --endpoint http://127.0.0.1:1234/v1/chat/completions --model local-model
crisp translate config --reset --provider openai --api-key-env OPENAI_API_KEY --model gpt-4o-mini
crisp translate config --provider deepl --api-key-file "$HOME/.config/crisp/deepl.key"
crisp translate config --reset
```

- **Offline by default:** `auto` tries Apple Translation (macOS 15+), then an installed Bergamot pack, then the bundled 12-entry English–Chinese glossary. Fenced code blocks remain local; inline code, identifiers, paths, and URLs are masked and restored.
- **Opt-in HTTP providers:** Config is saved atomically (`0600`) in `<data_dir>/translate.json` without persisting raw API keys. Remote endpoints require HTTPS unless `"allow_insecure_http": true` is explicitly set. Agent launch env overrides: `CRISP_TRANSLATE_PROVIDER`, `CRISP_TRANSLATE_ENDPOINT`, `CRISP_TRANSLATE_MODEL`, `CRISP_TRANSLATE_API_KEY`, `CRISP_TRANSLATE_API_KEY_FILE`, `CRISP_TRANSLATE_PACK_DIR`.
- **Optional Bergamot offline pack:** Place a trusted executable adapter, models, and `manifest.json` in `<data_dir>/packs/translate/` (or set `--pack-dir PATH`):

```json
{"schema":1,"name":"bergamot","binary":"bergamot-cli","models_dir":"models","pairs":[["en","zh"],["zh","en"]]}
```

Optional `binary_blake3` pins a 64-hex-digit digest; Crisp hashes and stages the binary into a private temp directory before execution.

</details>

<details>
<summary>Scrolling capture, live recording &amp; animation / video exports</summary>

```sh
# Live desktop jobs (physical coordinates X Y WIDTH HEIGHT within one display)
crisp scroll start 100 100 960 720
crisp scroll start 100 100 960 720 --auto
crisp scroll status
crisp scroll stop

crisp record start webp region.webp 24 100 100 960 720
crisp record status
crisp record stop --trim 100 -

# File-based exports (up to 4,096 equal-size PNGs; lossless LZ4 spool + timeline trim)
crisp media gif preview.gif 100 a.png b.png c.png
crisp media apng animation.png 100 a.png b.png c.png --trim 100 270
crisp media webp animation.webp 100 a.png b.png c.png
crisp worker media apng standalone.png 100 a.png b.png
```

Build with `cargo build --release --features hardware-mp4` for optional `h264` and `hevc` MP4 output on supported macOS hardware encoders (even frame dimensions required).

</details>

<details>
<summary>Optional LAN-first &amp; Tailscale clipboard sync (<code>--features sync</code>)</summary>

All three official release packages include sync, disabled by default. When building from source, pass `cargo build --release --features sync` on both devices (default source builds report `Unsupported`).

1. Run `crisp sync enable` on both devices, then inspect `crisp sync status` to view all explicit private LAN and Tailscale listeners (Crisp prefers port `41738`, falls back to an ephemeral port on busy interfaces, uses loopback only if no private NIC is available, and never binds `0.0.0.0` or `::`).
2. On device A run `crisp sync accept`; within 25 seconds run `crisp sync pair <ADDR>` on device B using device A's reported endpoint. Both peers automatically learn each other's LAN and Tailscale routes after mutual authentication.
3. Independently compare all six SAS digits, then confirm on both devices using each prompt's 16-hex-character `challenge_id`: `crisp sync confirm <CHALLENGE_ID> yes` (or `no` to reject). Start both confirmations before waiting for either to finish.
4. Inspect ordered routes and the active authenticated path, probe live LAN/Tailscale reachability, or manage manual routes and trust using the peer's 64-hex-character `DEVICE_ID`:

```sh
crisp sync peers
crisp sync probe DEVICE_ID
crisp sync route add DEVICE_ID 192.168.1.25:41738
crisp sync route remove DEVICE_ID 192.168.1.25:41738
crisp sync unpair DEVICE_ID
crisp sync disable
```

- **LAN-first → Tailscale failover &amp; automatic LAN recovery:** Transfers try direct LAN first (`600 ms` connect deadline), automatically fail over to Tailscale when LAN is unreachable (keeping Tailscale sticky during the `20 s` cooldown to avoid repeated stalls), and automatically promote back to LAN once the cooldown expires or a fresh LAN discovery hint arrives.
- **Discovery never grants trust:** Optional LAN multicast announcements (`239.255.73.83:41739`, TTL 1) and local `tailscale status --json` provide reachability hints only. Spoofed hints are rejected by X25519 public-key pinning before any clipboard data is read or sent.
- **Tuning overrides:** `CRISP_SYNC_BIND_ADDRS` (comma-separated explicit endpoints; overrides `CRISP_SYNC_BIND`), `CRISP_SYNC_DISCOVERY=0`, `CRISP_SYNC_TAILSCALE=0`, `CRISP_SYNC_LAN_TIMEOUT_MS`, and `CRISP_SYNC_LAN_RETRY_MS`.

Eligible new copies (UTF-8 plain text, HTML, RTF, PNG up to 8 MiB) sync live in encrypted sessions while honoring independent sync-exclusion markers, suppressing echoes across route failovers, and omitting temporary image paths.

</details>

## Building from Source

Crisp builds with Rust 1.89 or newer (`edition = "2024"`). On macOS, the default `vision` build also requires Swift and a macOS 26+ SDK for the Apple Translation bridge.

```sh
export PATH="$HOME/.cargo/bin:$PWD/target/release:$PATH"
cargo build --release
crisp agent
```

Optional Cargo features:
- Default features: `vision`, `media`
- `--features hardware-mp4`: adds macOS hardware H.264 / HEVC MP4 encoding
- `--features sync`: enables opt-in paired-device encrypted LAN / Tailscale sync
- `--no-default-features`: minimal core agent + UI + clipboard + capture build

## Development

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo check --workspace --all-targets --no-default-features
cargo check --workspace --all-targets --all-features
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --workspace --all-features
node --test tools/vscode/extension.test.js
python3 -B -u tools/benchmarks/suite.py              # reproduce macOS release benchmarks
python3 -B -u tools/benchmarks/handoff.py --runs 100 --cooldown
```

Crisp uses a three-tier process model: a thin native resident `agent` (owning tray, hotkeys, capture acquisition, SQLite, privacy rules, and IPC), a disposable pure-CPU `ui` process (`CPUI` + `winit`, auto-evicting after 25 s idle or ≤ 2 s under OS memory pressure), and short-lived `vision` / `media` / `sync` workers. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for full invariants and the scoped `CPUI` / `winit` patch set in `patches/`.

The workspace is split into crates by responsibility:

| Crate | Responsibility |
| --- | --- |
| `crisp-core` | IDs, formats, geometry, privacy policies, lifecycle config, and `Availability` |
| `crisp-ipc` | Versioned `postcard` framing, private sockets/pipes, and read-only shared-memory leases |
| `crisp-platform` | OS traits and native backends for macOS, Windows, X11, and Wayland (capture, tray, hotkeys, drag-out, memory pressure) |
| `crisp-history` | SQLite WAL storage, BLAKE3 blobs, hybrid CJK FTS5 search, retention, and `ChaCha20-Poly1305` vault encryption |
| `crisp-clipboard` | Multi-format clipboard engine, ownership tokens, privacy rules, and smart terminal path projection |
| `crisp-capture` | Capture sessions, ranked window detection, and disk-backed bidirectional scrolling stitcher |
| `crisp-document` | Non-destructive `AnnotationDocument`, `256×256` BGRA tile LRU cache, and irreversible secure redaction export |
| `crisp-ui` | Pure CPU-rendered CPUI host, per-monitor 5K overlays, floating pins, history workbench, shelf, collage, and settings |
| `crisp-vision` | Native OCR, QR/barcode, PII redaction, table-to-Markdown, LaTeX math, and pluggable translation adapters |
| `crisp-media` | Live recording, live ink, LZ4 disk spool with lossless timeline trim, GIF/APNG/WebP, and optional hardware MP4 |
| `crisp-sync` | Opt-in paired-device encrypted LAN / Tailscale clipboard exchange (`--features sync`) |
| `crisp` | Single multi-call executable dispatching `agent`, `ui`, `worker`, CLI, and MCP modes |

Release tags must match the full Cargo workspace version, including any prerelease suffix (e.g., `vX.Y.Z` or `vX.Y.Z-rc.1`).

Before tagging, run the offline preflight with Python 3.9+ and Bash. It checks versions, manifests, scripts, icons and release notes. Published archive hashes are filled in separately.

```sh
python3 -B release/common/test_verify_release.py
python3 release/common/verify_release.py --tag v0.1.0
```

## Links

- [Architecture Specification](docs/ARCHITECTURE.md)
- [Release Benchmarks](docs/BENCHMARKS.md)
- [CPUI](https://github.com/DEEIX-AI/cpui)
- [Winc](https://github.com/DEEIX-AI/Winc)
- [Rust](https://www.rust-lang.org)

## License

Crisp is licensed under the **[GNU General Public License, version 3](LICENSE)** or (at your option) any later version (`GPL-3.0-or-later`). See [LICENSE](LICENSE) for the full terms.
