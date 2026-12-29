# Crisp

Crisp is a native screenshot and clipboard manager built in Rust with [CPUI](https://cpui.io). One executable runs the resident agent, interactive UI, CLI, MCP adapter and disposable workers. The agent owns SQLite. Ordinary profiles open lazily on the first history operation or image projection that needs saved rules. The UI requests history over private IPC. See the [architecture specification](docs/ARCHITECTURE.md) for the process model, privacy rules and release budgets.

## Start the agent

Use Rust 1.89 or newer. The default macOS build also needs Swift and a macOS 26 or newer SDK. Run these commands from the repository root. Keep the agent running and use a second shell with the same `PATH` and runtime settings for client commands.

```sh
export PATH="$HOME/.cargo/bin:$PWD/target/release:$PATH"
cargo build --release
crisp agent
```

Running `crisp` alone starts the agent or activates the existing instance. The default agent runs without windows. Use `crisp ping` to check connectivity, `crisp status` for process and lease counters, `crisp pressure` to exercise memory-pressure eviction and `crisp shutdown` to stop the agent and its children. The warm idle timeout defaults to 25 seconds. Set it with `crisp agent --warm-idle-ms 350` or `CRISP_WARM_IDLE_MS`. The flag takes precedence.

### macOS app and tray

Double-click `Crisp.app` in Finder to start the agent with its menu bar icon and global shortcuts. Opening the app again brings up Clipboard History. To build and launch the app from a shell, use the following commands. The build uses an ad hoc signature by default.

```sh
packaging/macos/build_app.sh
codesign --verify --deep --strict target/release/Crisp.app
open target/release/Crisp.app
```

From the CLI, `crisp agent` and the unbundled `crisp` start headless. Use `crisp agent --tray` to opt into the menu bar. An existing headless agent can open history but stays headless. Run `crisp shutdown` before opening the app to switch modes. Setting `CRISP_RUNTIME_DIR` disables automatic tray startup even inside the bundle.

The tray registers **Cmd+Option+A** for a region, **Cmd+Option+S** for the primary display and **Cmd+Option+V** for history. Use the menu if another app owns a shortcut. For live capture, grant Screen Recording access to the running app. If access is missing, choose **Settings & Permissions...** in the menu bar and click **Open Privacy Settings**, or click **Grant Screen Recording...** in the launcher. Crisp rechecks access when you return. The macOS integration uses ScreenCaptureKit, the native pasteboard and Apple Vision. Support for native services on Windows and Linux depends on the platform backend. The agent reports unavailable services.

### Data and isolation

- The data directory defaults to `~/Library/Application Support/Crisp` on macOS, `%LOCALAPPDATA%\Crisp` on Windows and `$XDG_DATA_HOME/crisp` or `~/.local/share/crisp` on Linux. Override it with `--data-dir PATH` or `CRISP_DATA_DIR`, in that order.
- Use `crisp agent --no-clipboard` or `CRISP_NO_CLIPBOARD=1` to disable clipboard access. A normal macOS agent monitors the general pasteboard.
- Set `CRISP_RUNTIME_DIR` for a separate private endpoint. On Unix, choose a short, user-owned directory with mode `0700`. On Windows this setting namespaces the local user-only named pipe. Unless overridden, data goes under `$CRISP_RUNTIME_DIR/data`. Isolated agents disable clipboard access by default. Only macOS supports a private named pasteboard through `CRISP_PASTEBOARD_NAME`. Leave it unset on Windows and Linux, and use `--no-clipboard` to explicitly disable system clipboard access.

### Encrypted history

Start the agent with `--vault` and exactly one of `CRISP_VAULT_PASSPHRASE_FILE` or `CRISP_VAULT_PASSPHRASE`. Supply a nonempty UTF-8 passphrase, preferably generated and stored in a private file. Trailing line endings are stripped. For example, with an existing credential file, run the following.

```sh
CRISP_VAULT_PASSPHRASE_FILE="$HOME/.config/crisp/vault-key" crisp agent --vault
```

The agent unlocks a separate `vault` directory at startup and stores encrypted database snapshots and blobs. Starting without the flag uses the original plain history. There is no automatic migration or password recovery. Vault mode omits file-based history thumbnails. Saved images, temporary paste paths, sync identity and paired devices remain outside the vault.

## Capture, OCR and floating pins

```sh
crisp capture --live
crisp capture --live --mode monitor
crisp capture --live --mode all
crisp capture --live --mode delay-ms 1500
crisp capture --file input.png --action save
crisp recall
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
```

Live capture defaults to `region`. The interactive host receives read-only display snapshots. Confirm an edit to copy the image, copy a PNG path, save, pin or run OCR. The agent consumes the flattened private PNG before acknowledging the edit. `capture --file` takes an existing PNG through the same export protocol without reading the screen. Its actions are `copy`, `path`, `save`, `pin` and `ocr`. The default save destination is the data directory's `captures` folder. Use the returned `pin_id` to close a floating pin.

`recall [OFFSET]` reopens a stored PNG capture in the editor without reading the live screen. Offset 0 (the default) selects the newest, 1 selects the previous capture, and 255 is the maximum. Expired events, clipboard images and standalone pins are skipped. Opening a capture leaves history unchanged.

The editor offers regions and window selection, annotation layers, filters, crop, backgrounds and redaction. Blur and mosaic are cosmetic. Use secure redaction to flatten the covered pixels before export. Check automatic PII matches before sharing. When OCR cannot locate a value precisely, Crisp covers the full text span, which may include the label. `draw` opens a full-screen ink surface. Open pins keep the UI alive. Saving a named workspace stores its history references, text, zoom, opacity and the last window geometry reported by the host. Restore opens surviving pins alongside current windows. Positioning depends on the window system.

`pin --file PATH` opens a card for an existing regular file. You can drag the file, reveal it or copy its path. File cards are temporary references and stay out of history and saved workspaces. Closing a card with `pin --close ID` leaves the source file untouched.

`crisp ocr` returns JSON with recognized text and boxes, barcodes, sensitive fields and table extraction. It sends the PNG to the agent for processing in the offline vision worker and leaves history unchanged. The editor's OCR action records the sanitized capture with searchable text and boxes when history is enabled.

`crisp ui` opens the standalone CPUI launcher. It shows screen capture availability and offers region capture, recall, screen translation, whiteboard, history, shelf, collage and settings. If the agent is unavailable, start it and retry the action in the same launcher. The agent starts `ui --interactive` for overlays, pins and history. Plain `crisp capture` runs a synthetic 5120 × 2880 BGRA8 transport probe with the headless `ui --managed` child. Neither internal child mode needs to be started manually.

### Appearance and editor tools

```sh
crisp prefs
crisp prefs --theme dark --cards --hide-tool pen --hide-tool blur
crisp prefs --theme system --list
```

`prefs` prints the current settings as JSON. Set the theme to `system`, `light` or `dark`, and use `--cards` or `--list` for history. Repeat `--hide-tool NAME` with toolbar labels such as `arrow`, `pen` and `blur`. Select stays visible. Use `crisp settings` to show a hidden tool again.

The agent loads `ui_prefs.json` from the data directory when an interactive UI starts or a client requests preferences. Updates apply to open windows and persist across restarts. Reading or changing preferences alone starts no UI and opens no history database. Appearance settings remain outside the vault.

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

### Organize, search and paste in order

```sh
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
```

Use the IDs returned by your own history. `folders` lists folders. Use `folders move 42 -` to unfile an item, `folders delete 2` to delete a folder, `tags remove 42 review` to remove a tag and `snippets remove 42` to remove a shortcut. Both `list` and `search` accept tag and folder filters. Search indexes short CJK terms and OCR spans. Semantic search ranks a bounded set of local lexical matches with TF-IDF and a small bilingual synonym list. The format inspector shows native formats, and the timeline follows stored provenance links.

The queue allows repeats. Pop restores the next item to the clipboard before removing it. `transform` returns a preview up to 16 KiB and preserves the source. The eleven names are `trim`, `plain-text`, `json-pretty`, `json-minify`, `url-encode`, `url-decode`, `base64-encode`, `base64-decode`, `uppercase`, `lowercase` and `title-case`.

### Local rules and the terminal bridge

```sh
crisp settings
crisp clip rules set notes copy-text '*invoice*' 'tag:billing|folder:Invoices|expire:86400'
crisp clip rules set shots capture '*' 'tag:screen'
crisp clip rules set words ocr '*review*' 'transform:trim|tag:review'
crisp clip rules set keep-image paste 'com.example.*' image-only
crisp clip rules
crisp clip rules remove notes
crisp clip path --json
```

Rules run after privacy checks. `set` replaces a rule by ID. Append `off` to save it disabled. Patterns are case insensitive and `*` matches any sequence. `copy` or `copy-text` matches text, `ocr` matches the editor's OCR output, and `copy-image` and `capture` match the source application. Join actions with `|` to tag, file, set expiry in seconds, transform derived text, `pin` or materialize an owned image with `copy-path`. A `paste` rule matches the destination and takes one of `transform:KIND`, `image-only` or `terminal`. Terminal projection still requires a recognized terminal.

The [VS Code and Cursor extension](extensions/vscode) uses `clip path --json` on a terminal-focused gesture. It returns only `{"path":"/absolute/file.png"}` while Crisp owns the current image generation. A stale or missing owner gives a nonzero exit with no path on stdout. The command leaves the global clipboard unchanged. Set `crisp.binaryPath` to the local executable or expose `crisp` on the extension host's `PATH`. The default gesture is Cmd+Option+Shift+V on macOS or Ctrl+Alt+Shift+V elsewhere.

### Shelf, collage and split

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
```

The shelf stages history items by ID. Bare `collage` opens the studio. A collage made from history thumbnails uses preview resolution. Supply original PNGs for full resolution. Layouts include horizontal and vertical strips (`h` and `v`), a two-column grid and a left-hand hero in `bento`. Backdrops include `Transparent`, `Sunset`, `Ocean`, `Slate`, `Emerald`, `CleanLight` and `CleanDark`. Total decoded input is limited to 128 MiB. Vertical cuts divide width and horizontal cuts divide height. Numbered outputs start at `slice-0001.png`. Choose new filenames for exports.

### PDF and batch PNG export

```sh
crisp pdf report.pdf --page a4 first.png second.png
crisp pdf scroll.pdf --split-height 1800 tall.png
crisp batch-export previews --scale-percent 50 first.png second.png
crisp batch-export thumbnails --max-dim 256 first.png second.png
```

The agent writes an image-only PDF 1.4 in input order. Use `--page fit` (the default, 144 dpi), `a4` or `letter`. With one PNG, `--split-height N` starts a new page every N pixels and keeps the final partial page. Supply up to 256 static PNGs totaling at most 128 MiB decoded. Transparent pixels are composited over white. Choose a new file in an existing directory. The agent publishes the finished PDF atomically and refuses existing files and links.

`batch-export` writes metadata-free PNGs in input order, starting at `batch-0001.png`. Choose one of `--scale-percent 1` through `100` or `--max-dim N` to cap the longest edge without enlarging small images. Omit both for original dimensions. Each of up to 256 inputs may use 128 MiB decoded. The agent stages the batch before publishing and never replaces existing outputs.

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

## Vision, scrolling capture and media

The default features are `vision` and `media`. The vision worker exits after 25 idle seconds by default. Pressure and shutdown also stop it. Use `crisp math 'x² + y² = z²' --svg` for LaTeX and a locally rendered SVG.

### Translation

```sh
crisp translate status
crisp translate zh 'Hello `cargo test` world' --side-by-side
crisp translate --provider glossary en '截图'
crisp translate --live
```

Text and pin OCR produce structured blocks and Markdown. Fenced code stays local through the matching closing fence or the end of the input. Inline code, identifiers, paths and URLs are masked and restored after translation. Quote paths that contain spaces or escape each space with a backslash. A missing or duplicated placeholder fails the request. With `--live`, drag over text to preview a translation. OCR runs locally and the crop stays out of history. Live translation requires native capture and OCR support, plus Screen Recording access on macOS.

**Offline by default.** `auto` tries installed Apple Translation languages on macOS 15+, then an installed Bergamot pair, then the bundled 12-entry English–Chinese glossary. The glossary copies unknown words unchanged. An explicit provider runs alone. Use `--provider apple` to check a specific pair. For `NeedsUserGesture`, download languages under System Settings → General → Language & Region → Translation Languages.

**Opt-in HTTP providers.** Choosing one sends masked text to that endpoint, including OCR text from live and pin translations. A one-off `--provider` leaves preferences unchanged. Each of these examples selects a persistent default.

```sh
crisp translate config --provider ollama --model llama3.2
crisp translate config --provider openai --endpoint http://127.0.0.1:1234/v1/chat/completions --model local-model
crisp translate config --reset --provider openai --api-key-env OPENAI_API_KEY --model gpt-4o-mini
crisp translate config --provider deepl --api-key-file "$HOME/.config/crisp/deepl.key"
crisp translate config --reset
```

Ollama defaults to `http://127.0.0.1:11434/api/chat`, OpenAI to `https://api.openai.com/v1/chat/completions`, and DeepL to `https://api-free.deepl.com/v2/translate`. Supply a full endpoint without credentials or query parameters. Only loopback OpenAI-compatible servers can omit the key. Remote endpoints require HTTPS unless you explicitly set `"allow_insecure_http": true` in `translate.json`. HTTPS uses NSURLSession, WinHTTP or the system `curl` on Linux.

The worker reloads `<data_dir>/translate.json` for each request. Config writes are atomic (Unix mode `0600`). Use a private key file (`chmod 600`) or an environment variable name. Changing the endpoint clears saved key references. Switching away from an HTTP provider also clears its endpoint and model. Set overrides in the **agent's** environment before launch using `CRISP_TRANSLATE_PROVIDER`, `CRISP_TRANSLATE_ENDPOINT`, `CRISP_TRANSLATE_MODEL`, `CRISP_TRANSLATE_API_KEY`, `CRISP_TRANSLATE_API_KEY_FILE` or `CRISP_TRANSLATE_PACK_DIR`. The raw key stays out of preferences and status. Status checks English → Simplified Chinese offline support and HTTP configuration readiness without contacting servers.

**Optional Bergamot offline pack.** Install a trusted executable adapter and models in `<data_dir>/packs/translate/` or use `crisp translate config --pack-dir PATH`. Place this `manifest.json` at the pack root.

```json
{"schema":1,"name":"bergamot","binary":"bergamot-cli","models_dir":"models","pairs":[["en","zh"],["zh","en"]]}
```

Use an `.exe` on Windows. Paths must stay inside the pack. An optional `binary_blake3` field pins the executable to a 64-digit hex digest. Crisp hashes the adapter as it copies it into a private temporary directory and runs the staged copy. The temporary filesystem must allow execution. The adapter reads one JSON line with `source`, `target`, `text` and `models_dir`, writes `{"translated":"…"}` and exits within 20 seconds. It must preserve tokens such as `[[CRISP_0]]`. Select `--provider bergamot` to require that pack.

### Live jobs

```sh
crisp scroll start 100 100 960 720
crisp scroll status
crisp scroll stop
crisp record start webp region.webp 24 100 100 960 720
crisp record status
crisp record stop --trim 100 -
```

Use physical desktop coordinates `X Y WIDTH HEIGHT` within one display. The region can start at a negative coordinate. A worker acquires frames into a reusable mapping and reports progress to the agent and floating controls. One live job or frame export runs at a time. Grant Screen Recording access for live jobs. A permission or backend error leaves file-based jobs available.

Scroll the target manually with overlapping views. `scroll start X Y WIDTH HEIGHT --auto` also requests wheel injection. If input access is denied or unavailable, retry without `--auto`. If alignment fails or scrolling stalls, continue manually and stop explicitly. The stitcher tracks motion in either direction, excludes fixed elements and writes strips to disk. Stop returns the PNG path under `captures` in the data directory.

### Animation and video exports

```sh
crisp media gif preview.gif 100 a.png b.png c.png
crisp media apng animation.png 100 a.png b.png c.png --trim 100 270
crisp media webp animation.webp 100 a.png b.png c.png
crisp worker media apng standalone.png 100 a.png b.png
```

Supply a new output path, positive frame duration in milliseconds and up to 4,096 equal-size PNGs. `media` asks the agent to launch a one-shot worker. Direct `worker media` accepts the same arguments without an agent. The LZ4 disk spool supports lossless timeline trimming before encoding. `--trim START_MS END_MS` selects frames starting at or after the start and before the exclusive end. The last frame can be shortened. Use `-` for either open endpoint. GIF uses palette colors and merges frames that round to the same centisecond. APNG and WebP support lossless image data. WebP allows up to 8,388,608 pixels per frame and 16,384 pixels per side to bound encoder memory.

Build with `cargo build --release --features hardware-mp4` for optional `h264` and `hevc` MP4 output. These video-only formats need a supported macOS hardware encoder and even frame dimensions. Unsupported codecs return an error. The formats accepted by `record start FORMAT OUTPUT FPS X Y WIDTH HEIGHT` match the file exporter.

## Optional Tailscale and LAN sync

Build and run the agent and CLI with `cargo build --release --features sync` on both devices. The default build returns `Unsupported`. Each session starts disabled. Only `crisp sync enable` starts listeners and LAN discovery. `crisp sync disable`, memory pressure and agent shutdown stop the worker. Identity, pins and verified routes persist under `sync`.

1. Run `crisp sync enable` on both devices. Check `crisp sync status` for all explicit private LAN and Tailscale listeners. Crisp prefers port 41738, uses an ephemeral port on busy interfaces, and falls back to loopback only when no private interface is available.
2. Run `crisp sync accept` on A. Within 25 seconds, run `crisp sync pair 192.168.1.20:41738` on B using A's actual endpoint.
3. Compare all six SAS digits independently. If they match, run `crisp sync confirm CHALLENGE_ID yes` on each device using its own returned challenge ID. Start both confirmations before waiting for either to finish. Use `no` to reject.
4. Inspect ordered routes and the last authenticated path with `crisp sync peers`. Use the paired device's 64-digit hex ID for these commands.

```sh
crisp sync probe DEVICE_ID
crisp sync route add DEVICE_ID 192.168.1.25:41738
crisp sync route remove DEVICE_ID 192.168.1.25:41738
crisp sync unpair DEVICE_ID
```

Transfers try direct LAN first, fall back to Tailscale, then retry LAN after 20 seconds or a fresh hint. A probe checks every route against the pinned identity without sending clipboard content. LAN announcements and local Tailscale status provide hints only. Unpaired Tailscale hosts have an all-zero placeholder ID.

Set `CRISP_SYNC_BIND_ADDRS` to a comma-separated list of explicit endpoints when starting the agent to override automatic binding. It takes precedence over the single `CRISP_SYNC_BIND`. Wildcard, public, link-local and mapped addresses are rejected. Set `CRISP_SYNC_DISCOVERY=0` to suppress LAN announcements (default destination `239.255.73.83:41739`, TTL 1), or `CRISP_SYNC_TAILSCALE=0` to skip CLI discovery. Networks that block multicast can still pair by address. `CRISP_SYNC_LAN_TIMEOUT_MS` and `CRISP_SYNC_LAN_RETRY_MS` tune the 600 ms LAN connection deadline and 20 s recovery interval.

While enabled, eligible new copies can travel to paired peers in encrypted sessions. Supported formats include UTF-8 plain text, HTML, RTF and PNG with an 8 MiB automatic transfer limit. Saving a capture, running OCR or opening a pin alone keeps it local. A copied screenshot sends its image without its temporary path. Remote copies carry peer provenance and are filtered for echoes. History exclusions and sync exclusions are checked separately. Pausing the monitor also suspends clipboard exchange. This is live, best-effort clipboard exchange with no historical backfill.

## Verification

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo check --no-default-features
cargo check --all-features
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo clippy --workspace --all-targets --no-default-features -- -D warnings
cargo test --workspace
cargo test --workspace --all-features
cargo test --no-default-features
node --test extensions/vscode/extension.test.js
cargo check --workspace --all-targets --target x86_64-pc-windows-gnu
cargo check --workspace --all-targets --target x86_64-unknown-linux-gnu
cargo build --release
packaging/macos/build_app.sh
codesign --verify --deep --strict target/release/Crisp.app
```

Cross-checks require the corresponding Rust targets and target C toolchains for bundled SQLite and BLAKE3. The macOS end-to-end suite uses a private runtime and named pasteboard, a generated vision fixture and an interactive PNG export. Run it in a graphical session with the Xcode command line tools installed.

Windows and Linux cross-checks cover compilation. Native clipboard support depends on the platform backend. The macOS integration tests also exercise the real extension provider when Node is installed. Sync tests pair isolated agents with private pasteboards. The dual-interface test runs when local LAN and Tailscale IPv4 interfaces are available and contacts only this host.

Release tags must match the full Cargo workspace version, including any prerelease suffix. For `vX.Y.Z` and `vX.Y.Z-rc.1`, both macOS bundle version fields use `X.Y.Z` and the Windows assembly version uses `X.Y.Z.0`. Tags with a suffix publish as GitHub prereleases.

## Reproduce the release benchmarks

```sh
python3 -B -u benchmarks/suite.py
```

On macOS this builds the locked default release, verifies the signed app and runs the 100-capture handoff test with cooldown, the 5K renderer, 100,000-event history search, document redaction, 5120 × 28000 stitching and 120-frame 1080p media workloads. It prints JSON and Markdown and updates `target/release/benchmarks.json` and only the marked macOS section of the [published measurements and budget comparison](benchmarks/REPORT.md). Close other heavy workloads first. Reproduction uses synthetic inputs. Competitor figures in the report are architecture references only.

Run `python3 -B -u benchmarks/handoff.py --runs 100 --cooldown` for the transport test alone. The macOS probe starts a private agent, includes the first capture, and reports the median and nearest-rank P95. The agent starts its clock just before shared-memory allocation, after initiating any UI spawn. `handoff_ns` ends on receipt of `SnapshotMapped` after descriptor, backing, generation and boundary pixel checks. `release_ns` also includes a full byte comparison, unmapping and receipt of `SnapshotReleased`. The CLI waits for release. These times exclude CLI startup, native screen acquisition and visible rendering.

The probe sums process-tree `phys_footprint` from `footprint` and RSS from `ps`, checks `vmmap` summaries and counts open descriptors with `lsof`. The gate fails if the counts do not stabilize or if either process retains more open descriptors after the last capture than after the first. The optional cooldown waits 60 seconds for the default idle policy to return to the agent alone.

## License

Crisp is licensed under the **MIT + NO ANTHROPIC License (MITNA-1.0)** (`LicenseRef-MITNA-1.0`). See [LICENSE](LICENSE) for the full terms.
