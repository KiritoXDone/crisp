# Crisp desktop regression tests

Use an isolated desktop for native input tests. Each driver creates a new profile. Do not run two tests against the same desktop at the same time. Keep the application installed on your workstation separate from the binary under test.

| Check | What must succeed | Evidence |
|---|---|---|
| [Linux desktop](linux_smoke.sh) | Finish setup, verify automatic updates, direct snippet filtering from the icon rail, external additions and removals, single-click selection, double-click copy, Space preview, Esc, the context menu and selection through a reorder, copy a repeated queue item by number after an external enqueue, advance the FIFO queue while filtered, retain the edit on cancellation and write failure, save the exact crop, reopen a moved export from history, and restart paused | Screenshots, decoded crop, worker and driver logs |
| [Windows desktop](windows-smoke.ps1) | Verify clipboard exclusions, automatic history updates, single-click selection, double-click copy, group filtering and copy-and-close. Capture with the registered hotkey, draw black and custom masks, undo and redo, cancel, refuse to replace an existing file, then save a 512 × 288 PNG through the native chooser. Record and export a separate 320 × 180 GIF | Win32 log, Windows Imaging Component and System.Drawing pixel comparisons |
| [macOS editor](macos_smoke.py) | Reopen the same edit after cancellation. Run the keyboard check on an unlocked test desktop to exercise first-picker focus, Escape, a chosen directory and Return | ImageIO pixel comparison, editor lease and picker logs |
| [macOS auto snap](macos_snap.m) | Select an AppKit card without Accessibility and a focused button with Accessibility. Cancel and reopen the save sheet over the foreground app. | Independent ScreenCaptureKit sample compared with the clipboard or file PNG |
| [Linux recording](linux_audio_smoke.py) | Decode video and audio across a pause, trim, retry, and loss of the source. A white frame or a silent track fails the test | Per-frame timing and RGB, stereo samples, active monitor and output checks |
| [Prototype](design.test.cjs) | Exercise shortcut scopes, clipboard actions, layout and capability changes in the offline HTML | Node test output |
| [Paired agents](../sync/verify_peer.py) | Pair, transfer a PNG, reject unwanted transfers, unpair, and close listeners | Reported byte count and endpoint checks |

## Model picker and partial scroll regressions

```sh
cargo test --locked -p crisp-ui --test winc_workbench model_picker
cargo test --locked -p crisp-vision --test models
cargo test --locked -p crisp --bin crisp interactive_settings
cargo test --locked -p crisp --bin crisp scroll_stop_includes
```

The first test drives CPUI offscreen. It covers opening the picker, local search, keyboard and pointer selection, dismissing stale replies, retry and manual entry. The HTTP tests use local TCP servers with disposable credentials. The settings integration test exchanges frames over the actual private UI, agent and vision channels. It verifies that lookup works without writing the draft. No cloud account is needed.

The scroll test queues Stop immediately after Start in a disposable worker and checks the decoded PNG. CI uses deterministic rows. To replay real captures, use three lossless PNGs from the same static document at one scale. Capture the initial viewport as `start.png`, scroll by one third of its height and capture `third.png`. Capture the whole range independently as `full-third.png`. Keep the width and upper-left page origin unchanged for the reference and exclude live cursors and scrollbars. Use a viewport height divisible by three.

```sh
CRISP_QA_SCROLL_SAMPLES=/absolute/path/to/captures cargo test --locked -p crisp --bin crisp scroll_stop_includes -- --nocapture
```

This verifies frame handling, IPC, stitching and PNG output. Record desktop screen acquisition and input coverage separately. The replay file input exists only in test builds.

## Linux

Use a non-root Ubuntu 22.04 or 24.04 session with no running Crisp agent. The desktop tests need the default socket to enable the real clipboard service. They check it before starting and run their own Xvfb, D-Bus, Openbox or Sway, home directory and clipboard. The Sway client connects directly to Wayland. The outer X server supplies its virtual keyboard and pointer.

```sh
sudo apt-get install --no-install-recommends dbus-x11 python3-pil python3-dbus python3-gi zenity fonts-dejavu-core \
    fonts-noto-cjk xvfb xauth xdotool x11-utils x11-xserver-utils libxkbcommon-x11-0 \
    openbox xclip xcompmgr hsetroot sway swaybg wl-clipboard grim gir1.2-gtk-3.0 at-spi2-core libatk-adaptor
archive=$(release/linux/build_tarball.sh)
pkg=$(mktemp -d)
tar -xzf "$archive" -C "$pkg"
bash tools/desktop/linux_smoke.sh x11 "$pkg/bin/crisp"
bash tools/desktop/linux_smoke.sh x11-composited "$pkg/bin/crisp"
bash tools/desktop/linux_smoke.sh wayland "$pkg/bin/crisp"
bash tools/desktop/linux_smoke.sh wayland-2x "$pkg/bin/crisp"
```

For auto snap, run the targeted suite in the same isolated desktop. It opens an actual GTK application with an unbordered button inside a rounded card. It checks the hover outlines, layer cycling, temporary toggle, drag override, persistence across restart and cancellation. It then disables AT-SPI for the test process and verifies the visual fallback. The decoded clipboard PNG must match every pixel of the live region captured immediately before each test.

```sh
for backend in x11 wayland wayland-2x; do
    bash tools/desktop/linux_smoke.sh "$backend" "$pkg/bin/crisp" "target/desktop-qa/snap/$backend" snap
done
```

To test the visible-edge detector against [Winc 0.4.0](https://github.com/DEEIX-AI/Winc/releases/tag/v0.4.0), optionally append the path to its Linux executable after `snap`. This selects Winc as the test application and disables the AT-SPI connection in the disposable session. With a clean Winc profile, verify the search field, highlighted sidebar row, settings card and both the track and thumb of the same switch. Both clicks must yield the entire switch at 32 × 18 or 64 × 36 physical pixels.

```sh
bash tools/desktop/linux_smoke.sh wayland-2x "$pkg/bin/crisp" target/desktop-qa/winc-2x snap /path/to/winc
```

The scripts retain evidence in `target/desktop-qa/linux/{x11,x11-composited,wayland}`. A third argument selects another evidence directory. All three sessions must allow title dragging, corner resizing and closing the active panel. Openbox also verifies the absence of an external frame, minimize, maximize, restore and double-click. Sway verifies that full screen hides the controls. The frame tests inspect all four corners against the desktop background for floating, maximized, tiled and fullscreen windows. X11 and Wayland must both keep opaque square corners. Floating and tiled windows show two strokes of one logical point each. The history test verifies the 6-point frame and the gap between the two cards after expanding the sidebar. A fixture on a separate session bus supplies GNOME's button layout and changes it while the real window is open. A single-sided layout keeps the desktop order. A split layout must group the controls on the right. The close button must remain clickable without restarting the UI.

Draw one black mask, enter a custom color through the palette and draw another mask. Undo must clear just the second mask. Redo must restore its color. On Sway 1.7, verify the chooser receives keyboard focus without a click. Cancel with Esc, then deliberately save to a read-only directory. The original selection, both masks and the editor process must survive. Decode the successful retry and compare every PNG pixel, including alpha and the edges of both masks. The launcher must still open that capture after its exported file has moved.

All three sessions also close and reopen setup, open Collage from the launcher, and record an off-centre region through the countdown. The driver clicks Pause, changes the desktop color, resumes and stops. It then closes the preview, cancels discard with Esc and saves the GIF. Decode every frame and require exactly the two expected solid colors in order. Check the red recording border and amber pause border outside the crop on Sway and composited X11. On plain X11 the border must be absent. The decoded GIF catches misplaced controls and a countdown that survives into the first recorded frame.

The additional `wayland-2x` run checks the clipboard frame, icon and label filters, search editing, preview navigation, double-click copy and recording path at 2880 × 1800 with 200% scaling. The same 320 × 180 logical selection must produce a 640 × 360 GIF.

Two opt-in tests need their own X server. The first reads both corners of the display into a buffer with padded rows. Missing capture access fails an explicit run. The second replaces the clipboard and checks large incremental transfers and ownership changes.

```sh
xvfb-run -a cargo test --locked -p crisp-platform --test frame capture_edges_into_reused_padded_rows -- --ignored --exact
xvfb-run -a cargo test --locked -p crisp-clipboard --lib linux::roundtrip_x11_direct_incr_and_foreign_ownership -- --ignored --exact
```

For system audio, install the target development headers **before** compiling. The test starts an isolated X11 session without a compositor and a local PulseAudio server with two virtual outputs. The default recording source is a decoy. A synthetic stereo signal changes channels while the desktop changes color during a pause. The test checks each decoded frame and 50 ms windows of decoded audio. Expected negative cases include an occupied path and a disconnected playback monitor. Run this check on Ubuntu 22.04 with FFmpeg 4.4 and on Ubuntu 24.04 with FFmpeg 6.1. Verify every video timestamp and the final trimmed packet duration against the preview timeline. A correct frame count alone can miss a shortened last frame.

```sh
sudo apt-get install --no-install-recommends ffmpeg libpulse-dev pulseaudio pulseaudio-utils xvfb x11-xserver-utils
cargo build -p crisp --features linux-ffmpeg --locked
python3 -B tools/desktop/linux_audio_smoke.py target/debug/crisp
```

## macOS

### Auto snap on an isolated desktop

Use an unlocked macOS guest with clipboard sharing off, one 1440 × 900 display at 1× and a fresh profile. Start the release app, allow screen recording and leave Accessibility off. Keep **Capture & markup → Auto snap** on **Smart**. Build the separate AppKit window with the same SDK as Crisp.

```sh
test_dir=$(mktemp -d)
clang -fobjc-arc -Wall -Wextra -Werror -framework Cocoa -framework ScreenCaptureKit \
  -framework CoreVideo -framework CoreMedia tools/desktop/macos_snap.m -o "$test_dir/macos-snap"
"$test_dir/macos-snap" --isolated-desktop card
```

Click the white card outside **Run** to activate the window. Wait for `READY` and keep the window unobstructed. Hover over **Run**, trigger region capture, and use Tab to reach the 460 × 300 card. Click and press Return. The helper checks all 138,000 pixels of the new clipboard PNG against a ScreenCaptureKit sample of its own window. It does not send any geometry to Crisp.

For the optional native control check, grant the guest copy of Crisp Accessibility and confirm **Permissions → Control snapping** shows **Allowed**. Choose a new path that does not already exist.

```sh
"$test_dir/macos-snap" --isolated-desktop button "$test_dir/button.png"
```

After activation and `READY`, start capture over the **Run** text. The first choice must match the printed button bounds. Tab steps to the enclosing card, a small pointer movement keeps the card selected, and Shift+Tab returns to the full button. The focus ring around the label must not add a layer. Click the button, press ⌘S and check that the sheet appears **above** the AppKit window. Press Esc and confirm the crop remains. Reopen the sheet, use ⌘⇧G to choose the folder, name the file `button.png` and press Return. The helper reads only the chosen PNG in file mode. A timeout, changed geometry, wrong dimensions or any mismatched pixel fails the check. Use `crisp status` to confirm the capture lease was released.

### Settings, Clipboard History and editor on the built-in display

With an external primary display and a separate, extended built-in screen, run

```sh
python3 -B tools/desktop/macos_panels.py
python3 -B tools/desktop/macos_panels.py --history
python3 -B tools/desktop/macos_panels.py --editor
```

Pass one or more of `light`, `dark`, `rice-paper` and `distant-hills` to limit the run.
The [driver](macos_panels.m) positions a hidden, click-through NSPanel before its first presentation. It fails if the panel would appear on the primary screen, the display layout changes or the test takes focus. It dispatches local AppKit events to the [native views](macos_panels.rs). No agent runs and no system hotkeys are registered.

The driver only reads its own CPUI surface. For History and Settings it also measures all three native AppKit buttons independently, checking the 20-point left inset and 26-point vertical center. The settings test checks all four themes. It checks navigation, pointer entry from the middle and both rounded ends, the inline Edit link and the full rounded highlight after 500 ms, pointer exit and the selected sidebar row. The `edit-link.png` frame isolates the inline action from the background check. It excludes the search caret and fading scrollbar from frame equality. Inspect PNGs under `target/desktop-qa/macos/settings/<theme>/`. The frames omit system window controls. This check does not exercise keyboard focus or the system save picker.

The history case presents the Chinese 448 × 480 picker on a 2× display. A local socket pair supplies synthetic entries and acknowledges Copy without accessing the system clipboard. The driver clicks the second row, double-clicks it, and verifies the selected row, one request for the original event and an open window. Inspect `target/desktop-qa/macos/history/`.

The editor case uses a synthetic image on a 2× built-in display. It clicks the redaction tool, switches to Mosaic, Gaussian blur and back, drags black, white and custom masks, then clicks the shield. Three fixture detections exercise exclusion, clipping and a fully contained hit. Local ⌘Z and ⇧⌘Z must remove and restore both accepted hits together. ImageIO checks the live selection interiors and every pixel of the sanitized PNG under `target/desktop-qa/macos/editor/`. The separate `native_redaction_worker_sees_only_the_selected_column_and_returns_no_ocr_text` integration test exercises Apple Vision.

### Editor on an isolated desktop

Use an AppKit session, the project SDK and Python 3. The editor driver is linked only into a dedicated Cargo profile. Its mouse events target its own window. The test uses a synthetic 1536 × 920 fixture, private data and IPC directories and an agent with clipboard monitoring off.

```sh
python3 -B tools/desktop/macos_smoke.py
python3 -B tools/desktop/macos_smoke.py --confirm
python3 -B tools/desktop/macos_smoke.py --keyboard
cargo run --locked -p crisp-ui --example interactive_probe
```

The first command decodes the CLI export with macOS ImageIO, opens **More → Save PNG** and cancels twice. Both cancellations must leave the editor alive with its capture and no new file. The other two picker checks require an unlocked, isolated session. Keep the terminal instructions visible alongside the dialog, or run the command over SSH from a second display.

- With `--confirm`, the driver cancels once. In the reopened picker, set the filename to `手动保存 01`. Use ⌘⇧G to select the temporary directory printed by the test, check the visible folder and click Save.
- With `--keyboard`, leave another application in front before the test starts. Without clicking, type `crispfocus` in the first picker. Wait for the driver to read it back, press Esc and wait for the second picker. Enter `crispfocus` again, choose the printed folder with ⌘⇧G and press Return to save. Exercise ⌘A and ⌘V with a disposable clipboard when checking native editing shortcuts.

Both confirmation modes require the chosen file at that exact path, compare all 1,413,120 pixels and check for a released capture. The driver never sets the name or directory on a running panel. AppKit can report the new values on its local proxy while still saving to the old destination. The profile and output directory are temporary. See `target/desktop-qa/macos/agent.log` for the panel trace.

For release acceptance, use a fresh Mac guest with clipboard sharing off. Install the signed bundle under test. Confirm setup prompts only after a click, deny screen recording once, then retry. Check that Crisp appears in the privacy list, grant screen recording, and leave Accessibility off. Reopen the app and type directly into clipboard search. With a known two-color background and a cold UI process, trigger a real capture, select a region and open ⌘S. Cancel, retry, check a filename collision against a disposable sentinel and save to a new filename. Repeat from a cold UI via **More → Save PNG**. Compare the pixels, the unchanged sentinel and the released lease. Record both colors with a pause, click the native close button, press Esc once and export. Check every decoded frame for the control bar or border.

Use the same desktop to check the link between settings and the editor. Try assigning **Save PNG** to ⌘Z and verify that Undo keeps its binding. Assign ⇧⌘S, move **Save PNG** from **More** to the toolbar, reorder it, hide it and restart the agent. Its button must be absent in both places. Confirm ⌘S leaves the editor open and ⇧⌘S saves the same pixels through the system picker. Keep OS notifications outside the known test region. A notification shadow changes the expected pixels.

In a disposable clipboard history, select a test entry and request deletion. Copy a different string from another process while the confirmation is open. Escape must cancel the pending deletion and **Copy** must still return the selected entry. Repeat with another incoming string and confirm deletion. Check by searching for each test string that only the original entry disappeared.

For MP4, export a silent recording and confirm it has no audio stream. In the guest, play a known stereo test signal with a distinct frequency on each channel. Enable system output, record several seconds with a pause and a background change, then trim both ends. Repeat for H.264 and HEVC when available. Decode the files and check every frame, increasing presentation timestamps, the 48 kHz stereo AAC signal on both sides of the pause and matching track durations. The automated four-second encoder regression also trims a silent lead-in and checks which channel is active at each end when FFmpeg is available. Short clips can finish before AVFoundation's input queues fill.

The window probe sends real host messages, including a memory-pressure hint during editing. Live ScreenCaptureKit capture, system audio permissions, multiple displays, sRGB accuracy on wide-gamut displays and input methods require an authorized desktop. Record those results independently. To check sample conversion and native MP4 encoders without reading the user's desktop, enable the optional output decoders and run the full tests.

```sh
CRISP_TEST_FFPROBE="$(command -v ffprobe)" CRISP_TEST_FFMPEG="$(command -v ffmpeg)" \
  cargo test --workspace --locked --all-features
```

## Windows

Use an unlocked, disposable Windows VM with one display, 100% scaling, at least 1024 × 768 pixels, no shared clipboard and no existing Crisp process. In a Visual Studio Developer PowerShell with C++ tools and the Windows SDK, point the script to the extracted package.

```powershell
.\tools\desktop\windows-smoke.ps1 -IsolatedDesktop -Exe .\package\crisp.exe
.\tools\desktop\windows-smoke.ps1 -IsolatedDesktop -Exe .\package\crisp.exe -RecordGif
```

Each invocation prints its own temporary directory with the log and exported file. History and Settings must retain opaque, resizable native windows. On a physical Windows 11 desktop, also check the DWM shadow, rounded corners, resizing and Snap Layouts, then maximize and restore. Microsoft [documents when corners remain square](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/ui/apply-rounded-corners), including in a VM and while snapped. The driver uses the Windows input APIs and a job object for cleanup. The PNG test covers a white area with black and a black area with `#1A7BCE`. The driver accepts the system replace prompt only for a fixture it creates in its fresh output directory. The original bytes, editor and both masks must survive the refused save. Both decoders must match every pixel and its alpha after retry. The CPUI workbench also tests a picker returning an explicit non-PNG extension, since some system pickers append `.png` automatically.

The GIF run changes the background only during pause, resumes, stops, cancels discard and exports. Both decoders must see white followed by black with no controls inside the frame. A Wine run checks compatibility with that environment. Record native MSVC, DPI, compositor, keyboard registration, clipboard and WASAPI results separately.

On an isolated Wine/Xvfb desktop use a standard PC keyboard layout. In Wine 12.0-rc3 the Xvfb multimedia layout assigned the same scan code (`0x21`) to F and F20, so Ctrl+F arrived as Ctrl+F20. With the XKB `pc+us` symbols the keys no longer collided. Check the layout if Delete opens a confirmation after Find. Keep the filter switch in the test so it exercises focus returning to search.

### Windows auto snap

Use an MSVC developer shell on a disposable desktop at 100% scaling with one 1440 × 900 display and no other Crisp process. The output directory must be new. The driver injects Win32 input, changes the clipboard, sets each snap mode and saves through the native picker. It samples the desktop before each hotkey and compares every pixel with the PNG decoded by Windows Imaging Component. The four crops cover a button selected over its label, a manual override, the whole window and a drag with snapping off. The ignored platform test checks a covered target HWND. Wine verifies the child-window fallback when UI Automation is incomplete. Report native UI Automation coverage separately.

```bat
cl /nologo /std:c++17 /utf-8 /EHsc /W4 /MT /Fe:snap.exe tools\desktop\windows-snap.cpp user32.lib gdi32.lib ole32.lib windowscodecs.lib
snap.exe --isolated-desktop C:\qa\crisp.exe C:\qa\new-output
cargo test --locked -p crisp-platform --test windows_snap -- --ignored --nocapture
```

## Offline prototype and sync

```sh
node --test tools/desktop/design.test.cjs
cargo build --locked -p crisp --features sync
python3 -B tools/sync/verify_peer.py target/debug/crisp
```

The design test uses a temporary profile in a locally installed Chromium browser. Set `CRISP_DESIGN_BROWSER` to override discovery. A skipped browser check supplies no visual evidence. The sync harness runs on a Mac with Swift. It defaults to two loopback agents. For a trusted Linux VM, follow the address and transport example at the top of the [script](../sync/verify_peer.py). Compare the distinct interface addresses in the report. Physical LAN discovery and Tailscale failover require separate acceptance.
