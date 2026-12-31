# Crisp CLI & Protocol Reference

Complete command-line, isolation, encrypted vault, MCP, offline translation, recording, and encrypted sync reference for Crisp. For a concise overview, see [`README.md`](../README.md) or [`README.zh-CN.md`](../README.zh-CN.md).

## Data Isolation & Encrypted Vault

- **Data directory:** Defaults to `~/Library/Application Support/Crisp` on macOS, `%LOCALAPPDATA%\Crisp` on Windows, and `$XDG_DATA_HOME/crisp` or `~/.local/share/crisp` on Linux. Override with `--data-dir PATH` or `CRISP_DATA_DIR` (flag takes precedence).
- **Disable clipboard monitoring:** `crisp agent --no-clipboard` or `CRISP_NO_CLIPBOARD=1`.
- **Isolated runtime:** Set `CRISP_RUNTIME_DIR` for a separate private endpoint (on Unix, use a short user-owned `0700` directory; on Windows, this namespaces the current-user-only named pipe). Unless overridden, data is placed under `$CRISP_RUNTIME_DIR/data` and isolated agents disable system clipboard access by default. macOS also supports a private named pasteboard via `CRISP_PASTEBOARD_NAME`.
- **Encrypted history (`--vault`):** Start the agent with `--vault` and exactly one of `CRISP_VAULT_PASSPHRASE_FILE` or `CRISP_VAULT_PASSPHRASE` (nonempty UTF-8 passphrase; trailing line endings stripped):

```sh
CRISP_VAULT_PASSPHRASE_FILE="$HOME/.config/crisp/vault-key" crisp agent --vault
```

Vault mode unlocks a separate `vault` directory storing encrypted database snapshots and blobs (`ChaCha20-Poly1305`), with no automatic migration or password recovery and without file-based history thumbnails. Saved images, temporary paste paths, UI preferences, sync identity, and paired devices remain outside the vault.

## Capture, Recall, Pins, Whiteboard & Preferences

```sh
crisp capture --live
crisp capture --live --mode monitor
crisp capture --live --mode all
crisp capture --live --mode delay-ms 1500
crisp capture --file input.png --action save   # copy | path | save | pin | ocr | qr
crisp recall                                   # offset 0..255
crisp recall 1
crisp ocr input.png
crisp qr input.png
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
crisp prefs --theme dark --hide-tool pen --hide-tool blur
crisp prefs --theme system
crisp prefs --snap smart         # smart (default), window or off
```

- `capture --file` runs an existing PNG through the export protocol (`copy`, `path`, `save`, `pin`, `ocr`, `qr`) without reading the screen. Plain `crisp capture` runs the synthetic `5120 × 2880` BGRA8 transport probe against headless `ui --managed`.
- `recall [OFFSET]` reopens stored PNG captures (`0..255`), skipping expired events, clipboard images, and standalone pins without modifying history.
- `prefs --snap smart` enables visible-edge detection and optional desktop control bounds. Use `window` for the frontmost window alone or `off` for manual selection. The default Smart mode omits `controls.snap_mode` in JSON so existing profiles keep working. In a region capture, `U` switches snapping for that capture only. `Tab` and `Shift+Tab` cycle through available layers. Dragging always selects a custom region.
- Open pins keep the UI process alive; file cards (`pin --file`) stay out of history and saved workspaces and never modify the source file on close.
- UI preferences persist in `ui_prefs.json` without starting the UI or opening SQLite. Use `crisp settings` to switch themes (**Night Flight**, **Daylight**, **Rice Paper**, **Distant Hills**), language (**English** / **简体中文**), and visible toolbar tools/actions.

## Clipboard Organization, Rules & VS Code / Cursor Bridge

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
- `clip queue pop` (alias `clip queue next`) copies the first live item and removes one occurrence only after the clipboard write succeeds. A failed write leaves it queued for retry. Ordinary copies, including `clip paste 42`, leave the queue unchanged.
- `transform` returns a preview up to 16 KiB while preserving the source (`trim`, `plain-text`, `json-pretty`, `json-minify`, `url-encode`, `url-decode`, `base64-encode`, `base64-decode`, `uppercase`, `lowercase`, `title-case`).
- Rules execute after privacy checks. Triggers include `copy` / `copy-text`, `ocr`, `copy-image`, `capture`, and `paste`; append `off` to store disabled.
- The [VS Code / Cursor extension](../tools/vscode) calls `crisp clip path --json` on a terminal-focused gesture (**Cmd+Option+Shift+V** on macOS, **Ctrl+Alt+Shift+V** elsewhere), returning `{"path":"/absolute/file.png"}` only while Crisp owns the active image generation without touching the global clipboard.

## Shelf, Collage, Image Splitting, PDF & Batch PNG Export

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

## MCP Server over stdio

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

## Background launch at login

```sh
crisp autostart status
crisp autostart enable
crisp autostart disable
```

The switch in General settings controls the same per-user entry. Login starts Crisp in the background, leaves an existing instance alone and keeps History closed. Registration uses a macOS LaunchAgent, Windows HKCU Run or a Linux XDG desktop file. Desktop policies can separately block a registered entry. The setting is independent of clipboard recording. For a portable install, enable it from the intended permanent location.

## QR scanning and local models

```sh
crisp qr image.png
crisp ocr image.png
crisp capture --file image.png --action ocr
crisp models status
crisp models install ocr
crisp models install en-zh  # English → Simplified Chinese
crisp models install zh-en  # Simplified Chinese → English
crisp models install translate  # Both directions
crisp models install all --from /path/to/offline-cache
crisp translate --provider bergamot zh 'The train will arrive tomorrow.'
```

- Standard QR decoding is built into every vision build and needs no OCR model. Use the More menu on an explicit capture selection or image pin, or run `qr` on a PNG. Results contain payloads and locations. Scanning does not follow links or copy without an explicit action. Other barcode formats depend on Apple Vision or a compatible adapter.
- Crisp tries Apple Vision or an available Windows OCR engine first. Linux uses a local pack. If an OCR request needs a missing pack, a packaged build offers to install PP-OCRv5 for Chinese and English (about 20.5 MiB plus the engine). Enter `y`, `yes` or `是` to install and retry the same request. Press Enter to cancel. Redirecting any standard stream disables the prompt. Scripts get an error with the `crisp models install ocr` command.
- Install the OCR model or either Bergamot direction in Settings or via `models install`. Use `translate` for both directions or `all` for both plus OCR. The `en-zh` and `zh-en` entries report each direction. With one installed, `translate` shows `NeedsUserGesture` until both are ready. Selecting a provider never installs a pack. Installing a pack preserves the saved provider. `models status` reports managed packs independently of available OS services.
- Online setup gets the pinned native engine from GitHub, OCR files from Hugging Face and Firefox translation files from Mozilla. The `--from` option requires a local cache and never falls back to the network. Inference runs locally. See the [pack guide](../tools/vision-pack/README.md) for data paths, sources, developer builds and offline transfer.

## Translation, Math & Optional Bergamot Offline Packs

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
crisp translate config --provider responses --endpoint https://gateway.example/v1/responses --model my-model --api-key-env TRANSLATE_KEY
crisp translate config --provider messages --endpoint https://gateway.example/v1/messages --model my-model --api-key-env TRANSLATE_KEY
crisp translate config --provider deepl --api-key-file "$HOME/.config/crisp/deepl.key"
crisp translate config --reset
```

- **First translation** in the screenshot editor, Quick Translate, a pin or an interactive terminal recommends Bilibili. Confirm to send only the text for this and future translations, or pick Always offline. Crisp remembers the choice and resumes the current request. Cancelling leaves the choice open and sends nothing. You can also choose a service in Settings → Translation. Existing settings, including a saved `auto`, take precedence.
- **Terminal and scripts** — With all three standard streams connected to terminals, type `1` for Bilibili or `2` for Always offline. Return alone cancels. A redirected command with no configured service uses local translation for that request and leaves the first-use decision open. Once a service is saved, scripts use it too. Use `--provider auto` to require local translation for one command. A one-off `--provider` never saves a preference. The `needs_choice` field in `crisp translate status` distinguishes a pending choice from a saved `auto`.
- **Always offline** (`auto`) tries Apple Translation (macOS 15+), then a configured local adapter, then the managed Firefox/Bergamot direction. If a usable local model is missing, a terminal offers the matching download (English → Simplified Chinese 35.0 MiB, reverse 47.6 MiB) plus the engine if needed. Enter `y`, `yes` or `是` to install it and translate the original text locally. Return cancels setup and preserves the offline preference. Redirected commands with a saved offline choice report the install command without waiting for input. The limited glossary is available explicitly as `--provider glossary` and as a fallback for unconfigured scripts. Fenced code blocks remain local. Crisp masks inline code, identifiers, paths and URLs, then restores them.
- **Bilibili** is an optional online service. To send a single sample without changing the saved provider, run `crisp translate --provider bilibili zh 'The train leaves at noon.'`. For subsequent translations, save Bilibili (free) in Settings → Translation or run `crisp translate config --provider bilibili`. Run `crisp translate config --provider auto` to return to local translation. Resetting the configuration also saves Always offline. The capture menu keeps one Translate action. Image translation requires local OCR and sends only the text to [Index-Translate-9B](https://github.com/bilibili/Index-Translate/blob/main/inference/llm/call_api.py). The HTTPS endpoint and model are fixed. Crisp sends no API key and needs no local translation pack. Linux requires `curl`. An available status indicates local readiness. It does not probe the service or guarantee uptime or free access.
- **Custom services** use a complete `--endpoint` in the CLI. The desktop form takes a base URL such as `https://gateway.example/v1` and appends the protocol route. Both `responses` and `messages` require a model. Use the model field for a manual ID or open the picker to query the current connection. Responses, Messages and Chat Completions look up `/models` under the base URL. Ollama uses `/api/tags`. Opening Settings or running `translate status` leaves the model service untouched.
- **Credentials** can be supplied to the CLI by environment variable name or private file path. The desktop form accepts a masked API key. Saving writes the key to a separate private file and stores only a reference in `<data_dir>/translate.json`. Unix file permissions are `0600`. Moving to another endpoint requires a new key. The desktop form requires HTTPS for remote services and allows loopback HTTP. A legacy config can explicitly set `"allow_insecure_http": true` for translation. Model lookup always requires HTTPS outside loopback.
- **Agent launch overrides** include `CRISP_TRANSLATE_PROVIDER`, `CRISP_TRANSLATE_ENDPOINT`, `CRISP_TRANSLATE_MODEL`, `CRISP_TRANSLATE_API_KEY`, `CRISP_TRANSLATE_API_KEY_FILE` and `CRISP_TRANSLATE_PACK_DIR`.
- **Bergamot** (`--provider bergamot`) uses the installed pack in `packs/bergamot` unless a custom adapter is present. The **Bergamot · Chinese ↔ English** setting (`--provider firefox`) bypasses custom adapters and the OS. A saved `marian` preference is accepted as an alias for `firefox`. The `auto` and `firefox` modes can reuse a previous MarianMT installation when its direction has no Bergamot model. No new operation downloads MarianMT.
- **Custom offline pack** lets you point Crisp at your own adapter. Place a trusted executable adapter, models and `manifest.json` in `<data_dir>/packs/translate/` or set `--pack-dir PATH`. The manifest identifies the adapter and its language pairs.

```json
{"schema":1,"name":"bergamot","binary":"bergamot-cli","models_dir":"models","pairs":[["en","zh"],["zh","en"]]}
```

Optional `binary_blake3` pins a 64-hex-digit digest; Crisp hashes and stages the binary into a private temp directory before execution.

## Scrolling Capture, Live Recording & Animation / Video Exports

```sh
# Live desktop jobs (physical coordinates X Y WIDTH HEIGHT within one display)
crisp scroll start 100 100 960 720
# Scroll the page yourself. The last partial movement is captured on stop.
crisp scroll status
crisp scroll stop

crisp record start webp region.webp 24 100 100 960 720
crisp record status
crisp record stop --trim 100 -

# Opt in to system output for this recording only.
crisp record start h264 region.mp4 30 100 100 960 720 --audio --preview
crisp record pause
crisp record resume
crisp record stop
# Use the returned timestamps and duration. This example assumes at least 2 s.
crisp record export h264 trimmed.mp4 0 2000

# File-based exports (up to 4,096 equal-size PNGs; lossless LZ4 spool + timeline trim)
crisp media gif preview.gif 100 a.png b.png c.png
crisp media apng animation.png 100 a.png b.png c.png --trim 100 270
crisp media webp animation.webp 100 a.png b.png c.png
crisp worker media apng standalone.png 100 a.png b.png
```

MP4 requires even frame dimensions and a usable encoder. Build and run the agent with the same features as the CLI.

| System | Cargo feature | MP4 video | Source for `--audio` |
|---|---|---|---|
| macOS | `hardware-mp4` (packaged) | Native H.264 or HEVC | ScreenCaptureKit with screen and system audio permission |
| Windows | `hardware-mp4` (optional build) | Media Foundation H.264 or HEVC, subject to hardware support | WASAPI loopback on the playback device |
| Linux | `linux-ffmpeg` (optional build) | System `/usr/bin/ffmpeg` with libx264 | Local PulseAudio or PipeWire-Pulse playback monitor |

For Linux audio, install the PulseAudio development headers before building, for example `libpulse-dev` on Ubuntu. Runtime support requires libpulse, an output monitor and AAC encoding. The external encoder uses a fixed system path. Standard Linux and Windows packages ship the animation formats.

Audio is off by default. `--audio` records system output only and is rejected for GIF, APNG and WebP. Pausing excludes both tracks. A recording with audio can only be exported to MP4. The preview shows video frames without playing audio.

An idle preview keeps the unsaved recording on private temporary storage while the session remains connected. After two idle seconds, the worker releases its full-size frame buffers and rebuilds them on the next seek or export. If export fails, retry with another filename or run `crisp record discard` to release the session.

## Optional LAN-First & Tailscale Clipboard Sync (`--features sync`)

Official release packages include sync compiled in, disabled by default. When building from source, pass `cargo build --release --features sync` on both devices (default source builds report `Unsupported`).

1. Run `crisp sync enable` on both devices, then inspect `crisp sync status` to view all explicit private LAN and Tailscale listeners (Crisp prefers port `41738`, falls back to an ephemeral port on busy interfaces, uses loopback only if no private NIC is available, and never binds `0.0.0.0` or `::`).
2. On device A run `crisp sync accept`; within 25 seconds run `crisp sync pair <ADDR>` on device B using device A's reported endpoint. Both peers automatically learn each other's LAN and Tailscale routes after mutual authentication.
3. Independently compare all six SAS digits, then confirm on both devices using each prompt's 16-hex-character `challenge_id`: `crisp sync confirm <CHALLENGE_ID> yes` (or `no` to reject). Start both confirmations before waiting for either to finish.
4. Manage routes and trust using the peer's 64-hex-character `DEVICE_ID`:

```sh
crisp sync peers
crisp sync probe DEVICE_ID
crisp sync route add DEVICE_ID 192.168.1.25:41738
crisp sync route remove DEVICE_ID 192.168.1.25:41738
crisp sync unpair DEVICE_ID
crisp sync disable
```

- **LAN-first → Tailscale failover & automatic LAN recovery:** Transfers try direct LAN first (`600 ms` connect deadline), automatically fail over to Tailscale when LAN is unreachable (keeping Tailscale sticky during the `20 s` cooldown), and automatically promote back to LAN once the cooldown expires or a fresh LAN discovery hint arrives.
- **Discovery never grants trust:** Optional LAN multicast announcements (`239.255.73.83:41739`, TTL 1) and local `tailscale status --json` provide reachability hints only. Spoofed hints are rejected by X25519 public-key pinning before any clipboard data is read or sent.
- **Tuning overrides:** `CRISP_SYNC_BIND_ADDRS`, `CRISP_SYNC_DISCOVERY=0`, `CRISP_SYNC_TAILSCALE=0`, `CRISP_SYNC_LAN_TIMEOUT_MS`, and `CRISP_SYNC_LAN_RETRY_MS`.

## Packaging & Release Preflight

Platform packaging guides live under [`release/macos/README.md`](../release/macos/README.md), [`release/linux/README.md`](../release/linux/README.md), and [`release/windows/README.md`](../release/windows/README.md). Before tagging a release matching the Cargo workspace version (`vX.Y.Z`), run the offline preflight:

```sh
python3 -B release/common/test_verify_release.py
python3 release/common/verify_release.py --tag v0.3.0-rc.1
```
