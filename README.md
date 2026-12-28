# Crisp

Crisp is a native screenshot and clipboard manager built in Rust with [CPUI](https://cpui.io). One executable runs the resident agent, interactive UI, CLI, MCP adapter and disposable workers. The agent owns SQLite and opens it on the first history operation. The UI requests history over private IPC. See the [architecture specification](docs/ARCHITECTURE.md) for the process model, privacy rules and release budgets.

## Start the agent

Use Rust 1.89 or newer. Run these commands from the repository root. Keep the agent running and use a second shell with the same `PATH` and runtime settings for client commands.

```sh
export PATH="$HOME/.cargo/bin:$PWD/target/release:$PATH"
cargo build --release
crisp agent
```

Running `crisp` alone starts the agent or activates the existing instance. The default agent runs without windows. Use `crisp ping` to check connectivity, `crisp status` for process and lease counters, `crisp pressure` to exercise memory-pressure eviction and `crisp shutdown` to stop the agent and its children. The warm idle timeout defaults to 25 seconds. Set it with `crisp agent --warm-idle-ms 350` or `CRISP_WARM_IDLE_MS`. The flag takes precedence.

### macOS app and tray

To run the app with a menu bar icon, stop any existing agent first. The bundle build uses an ad hoc signature by default.

```sh
packaging/macos/build_app.sh
codesign --verify --deep --strict target/release/Crisp.app
open target/release/Crisp.app --args agent --tray
```

You can also run `crisp agent --tray` directly. The tray registers **Cmd+Option+A** for a region, **Cmd+Option+S** for the primary display and **Cmd+Option+V** for history. Use the menu if another app owns a shortcut. Live capture requires Screen Recording access for the running app in System Settings. Missing permission produces an error. The macOS integration uses ScreenCaptureKit, the native pasteboard and Apple Vision. Support for native services on Windows and Linux depends on the platform backend. The agent reports unavailable services.

### Data and isolation

- The data directory defaults to `~/Library/Application Support/Crisp` on macOS, `%LOCALAPPDATA%\Crisp` on Windows and `$XDG_DATA_HOME/crisp` or `~/.local/share/crisp` on Linux. Override it with `--data-dir PATH` or `CRISP_DATA_DIR`, in that order.
- Use `crisp agent --no-clipboard` or `CRISP_NO_CLIPBOARD=1` to disable clipboard access. A normal macOS agent monitors the general pasteboard.
- Set `CRISP_RUNTIME_DIR` for a separate private endpoint. On Unix, choose a short, user-owned directory with mode `0700`. On Windows this setting namespaces the local user-only named pipe. Unless overridden, data goes under `$CRISP_RUNTIME_DIR/data`. An isolated agent disables clipboard access unless you supply a private `CRISP_PASTEBOARD_NAME` on macOS.

## Capture, OCR and floating pins

```sh
crisp capture --live
crisp capture --live --mode monitor
crisp capture --live --mode all
crisp capture --live --mode delay-ms 1500
crisp capture --file input.png --action save
crisp ocr input.png
crisp pin input.png
crisp pin --text "Remember this"
crisp pin --close 42
```

Live capture defaults to `region`. The interactive host receives read-only display snapshots. Confirm an edit to copy the image, copy a PNG path, save, pin or run OCR. The agent consumes the flattened private PNG before acknowledging the edit. `capture --file` takes an existing PNG through the same export protocol without reading the screen. Its actions are `copy`, `path`, `save`, `pin` and `ocr`. The default save destination is the data directory's `captures` folder. Use the returned `pin_id` to close a floating pin.

`crisp ocr` returns JSON with recognized text and boxes, barcodes, sensitive fields and table extraction. It sends the PNG to the agent for processing in the offline vision worker and leaves history unchanged. The editor's OCR action records the sanitized capture with searchable text and boxes when history is enabled.

`crisp ui` opens the standalone CPUI launcher. The agent starts `ui --interactive` for overlays, pins and history. Plain `crisp capture` runs a synthetic 5120 × 2880 BGRA8 transport probe with the headless `ui --managed` child. Neither internal child mode needs to be started manually.

## Clipboard and history

```sh
crisp history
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
```

`history` opens the history window. Use an event ID from the JSON list or search results in place of `42`. `fav` and `pin` toggle history flags. `prune` removes expired entries. `paste` restores native formats to the clipboard, or plain text with `--plain`. Paste into the destination yourself. Crisp never replays global keystrokes.

The monitor skips paused, concealed, transient and locally excluded items and blocked password managers. Cloud exclusions are independent of local history. Automatic path projection only updates a clipboard generation still owned by Crisp. Recognized terminals can receive a temporary PNG path alongside image formats. Chat apps, browsers and unknown targets get image formats only. `clip path` explicitly requests the path for an image. Temporary PNGs use a private `tmp-pngs` directory with a 24-hour expiry policy.

## MCP over stdio

Configure an MCP client to launch `crisp` with argument `mcp` and the same runtime directory as the running agent. The adapter accepts newline-delimited JSON-RPC 2.0 with `initialize`, `tools/list` and `tools/call`. The agent checks the tool name on every call. Only `crisp_status` is available by default. A denied tool returns `PermissionDenied` (JSON-RPC code `-32001`).

| Tool | Required grant | Arguments |
| --- | --- | --- |
| `crisp_status` | None | Empty object |
| `crisp_capture` | `capture` | Optional `mode` of `region`, `monitor` or `all`. Opens an interactive overlay and returns status counters. |
| `crisp_history_search` | `history` | `query` and optional `limit`, `substring`, `favorites` |
| `crisp_ocr` | `ocr` | Absolute PNG `path` outside agent storage and private exports |

Grants apply to all MCP clients of this agent and reset on shutdown. Only the local control CLI can change them. Replace `history` below with `capture` or `ocr` to manage those capabilities separately. Grant OCR only to clients you trust to select local PNG files.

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

## Workers and features

The default build enables `vision` and `media`. `crisp worker vision [--idle-ms N]` receives leased snapshots from the agent. It exits after the negotiated idle period, on pressure or on shutdown. `crisp media apng animation.png 100 first.png second.png` starts a one-shot `crisp worker media` process. Supply equal-sized PNG frames, a positive frame duration in milliseconds and a new output path. The worker spools frames to disk and exits after export.

Build with `--features sync` to enable the opt-in `crisp worker sync` entry point. Its `--device-id` mode reads a 32-byte public key from stdin and writes the binary device ID. It does not start a network listener or pair devices automatically.

## Verification

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo check --no-default-features
cargo check --all-features
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo test --workspace --all-features
cargo test --no-default-features
cargo check --workspace --all-targets --target x86_64-pc-windows-gnu
cargo check --workspace --all-targets --target x86_64-unknown-linux-gnu
cargo build --release
python3 benchmarks/handoff.py --runs 100 --cooldown
```

Cross-checks require the corresponding Rust targets and target C toolchains for bundled SQLite and BLAKE3. The macOS end-to-end suite uses a private runtime and named pasteboard, a generated vision fixture and an interactive PNG export. Run it in a graphical session with the Xcode command line tools installed.

The macOS probe starts a private agent, includes the first capture, and reports the median and nearest-rank P95. The agent starts its clock just before shared-memory allocation, after initiating any UI spawn. `handoff_ns` ends on receipt of `SnapshotMapped` after descriptor, backing, generation and boundary pixel checks. `release_ns` also includes a full byte comparison, unmapping and receipt of `SnapshotReleased`. The CLI waits for release. These times exclude CLI startup, native screen acquisition and visible rendering.

The probe sums process-tree `phys_footprint` from `footprint` and RSS from `ps`, checks `vmmap` summaries and counts open descriptors with `lsof`. The optional cooldown waits 60 seconds for the default idle policy to return to the agent alone.
