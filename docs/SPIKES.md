# Phase 0 capture and overlay measurements

Measured 2026-12-28 on Mac17,9, Apple M5 Pro arm64, 15 CPUs, 24 GiB RAM,
macOS 27.3 (26C62), rustc 1.101.0 (4fe83d837 2026-12-22). The primary
display was online but asleep, 5120×2880 at 2×, 144 Hz, sRGB. All benchmark
binaries used the default release profile with thin LTO, opt-level z, one
codegen unit, panic abort and stripping. These measurements used CPUI 0.4.3
and winit 0.30.13. See the [original source pins](https://github.com/KiritoXDone/crisp/blob/27db03c5bf0efce1e9c2c63921c78207e245a1ad/patches/README.md)
and the [current patch guide](../patches/README.md).

## Reproduction

Run in the workspace root. The signed native tests repeatedly show real panels
on the desktop and require a logged-in WindowServer session. The tests use
synthetic pixels unless explicitly invoking the screen capture command.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo fmt --all -- --check
cargo check --workspace --all-targets
cargo check --no-default-features
cargo check --all-features
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check --workspace --all-targets --target x86_64-pc-windows-gnu
cargo check --workspace --all-targets --target x86_64-unknown-linux-gnu
release/macos/build_app.sh
app=target/release/Crisp.app/Contents/MacOS/crisp
CRISP_OVERLAY=verify-fixture "$app" ui
python3 -B -u tools/benchmarks/handoff.py --cooldown
cargo build --release -p crisp-ui --example spike345
/usr/bin/time -l target/release/examples/spike345
python3 -B -u tools/benchmarks/spike345_macos.py --cycles 100 --launches 100
python3 -B -u tools/benchmarks/spike345_pressure.py
```

Formatting, all checks, Clippy, the build, plist validation and strict ad hoc
signature verification passed. Workspace tests passed 35/35 with zero ignored
(8 lifecycle, 7 core, 6 IPC, 5 platform, 3 overlay, 6 renderer integration).
The downstream tests exercise the path dependencies through CPUI. Cargo does
not run the vendored crates' own test suites as workspace members. The two
cross targets were compile-checked only.

The stripped core was **3,348,048 bytes (3.1929 MiB)** against 8 MiB. The
signed executable was 3,328,704 bytes (3.1745 MiB). The build stages a local
ad hoc bundle with identifier `com.kiritoxdone.crisp`, minimum macOS 14 and
`LSUIElement`. Rebuilding with a different identity may require new TCC approval.

## Screen access and transport

`CRISP_OVERLAY=verify "$app" ui` reported `crisp: screen capture: NeedsPermission`
and exited without requesting access. On a permitted machine this command
captures every participating display using ScreenCaptureKit, paints each
panel once and exits. Use `CRISP_OVERLAY=capture "$app" ui` for interaction.
Drag to select, drag a handle to resize, use Pen for freehand and use Close
or secondary click to dismiss. The standard UI also provides a capture button.

The standalone coordinator starts the receiver before acquiring the first
display. It transfers validated read-only mappings, waits for all displays
before showing them and checks the release acknowledgments. The signed
`verify-fixture` smoke test exercised that same route with one synthetic
display, 68.405 ms from spawn through mapping and one panel painted. The
existing agent command `crisp capture` and managed UI still use their original
synthetic lifecycle protocol. Root dispatch and agent sources were outside
the scope of this work.

For 100 synthetic 5K agent handoffs, including the first, allocation to
mapping took **3.182417 / 3.487959 / 4.295541 ms** (median / P95 / maximum).
The P95 budget is 8 ms. Including verification of every byte and release took
6.782813 / 7.559792 / 8.565625 ms. 100 leases were mapped and released,
zero remained. Agent/UI open FD counts were 7/4 after both 1 and 100 captures.
Each active snapshot has one shared backing of 56.25 MiB.

## CPU frame results

The 5K benchmark uses CPUI layout and paint with three rotating page-backed
buffers. It updates the selection diagonally, samples the loupe, moves the
toolbar and appends a stroke segment each frame. Timing covers scene changes,
damage, age repair and paint. Full redraw and pixel comparison run outside
the timed interval. This measures CPU rendering independently of presentation.

| Metric | Result | Limit |
| --- | --- | --- |
| Timed frames | 120 | ≥100 |
| Ordinary full redraws | 0 | 0 |
| All pixels matched full redraw | 123/123 including 3 initial fills | All |
| Frame median / P95 / maximum | 0.783292 / **0.961333** / 2.518916 ms | P95 ≤6 ms at 120 Hz, ≤12 ms at 60 Hz |
| Deadline misses at 8.33 and 16.67 ms | 0/120 each | ≤1% each |

The single benchmark process held a source, three rotating targets and one
reference (281.25 MiB total mapped pixel capacity). Its peak footprint was
298,877,576 bytes (285.0319 MiB), maximum RSS 307,576,832 bytes (293.3281 MiB).

## Lifecycle and pressure

The following samples sum `footprint -p PID -f bytes --noCategories` and
`ps` RSS across each full live Crisp tree. The harness checks the PID set
and also runs `vmmap -summary PID`. RSS can count shared pages more than once.
There were no workers or active snapshot leases in these idle samples.

| Managed synthetic capture | Processes | phys_footprint MiB | RSS MiB | Footprint budget MiB |
| --- | --- | ---: | ---: | ---: |
| Cold | Agent | 2.1098 | 7.7500 | ≤12 |
| Warm after 100 | Agent + managed UI | 4.2351 | 15.3438 | ≤28 |
| 60 seconds later | Agent | 2.1879 | 8.0156 | ≤16 |
| Growth | Agent | 0.0781 | 0.2656 | ≤4 |

A separate signed agent started 100 distinct managed UI processes. Each
completed a synthetic capture, then exited cleanly on the pressure command.
Timings include the CLI round trip. Median was 7.126354 ms, P95 8.431792 ms,
maximum **9.744084 ms** against 2,000 ms. No lease or failed exit remained.
Full tree footprint / RSS in MiB was 2.1098 / 7.5938 cold, 4.4226 / 15.6406
warm on launch 100 and 2.4066 / 8.2500 after eviction. These measurements
exercise injected pressure. No system-wide memory stress was induced.

## Signed native host and teardown

An external NSWorkspace observer identified 100/100 launches of the signed
UI, recorded **zero activation events** and sampled **zero regular activation
policies**. The observer requires an acknowledgment for each exact PID before
the test continues. Each probe checked accessory policy, foreground PID and
a visible non-key NSPanel with the nonactivating, all Spaces and fullscreen
auxiliary flags. No focus transfer to Crisp was observed. These checks provide
evidence about Dock behavior. The asleep screen prevented visual inspection
of individual compositor frames for a flash.

The first 99 launches each opened and closed one panel. The last launch
ran 100 consecutive cycles in one process with no children. The probe read
the color-space tag back from the live CALayer's IOSurface for every cycle,
alternating Display P3 and sRGB in this historical run. The current probe
checks the standard sRGB tag on every cycle. The synthetic 5K source used a
56.25 MiB mapping. The native surface was another 56.25 MiB while visible.

| Signed UI sample | phys_footprint MiB | RSS MiB | Peak footprint MiB | vmmap IOSurface |
| --- | ---: | ---: | ---: | --- |
| Before first panel | 10.0319 | 27.3750 | 10.0475 | None |
| Open 1 | 125.5320 | 148.1094 | 125.5789 | 1 × 56.2M |
| Closed 1 | 13.3757 | 34.9062 | 125.8914 | None |
| Open 5 | 126.2195 | 148.8281 | 126.2664 | 1 × 56.2M |
| Closed 5 | 13.6569 | 35.1875 | 126.2664 | None |
| Open 100 | 126.5476 | 149.2188 | 126.6883 | 1 × 56.2M |
| Closed 100 | 13.9694 | 35.6094 | 126.6883 | None |

Samples were taken 100 ms after the close acknowledgment. Growth in this
live AppKit process was 3.9376 MiB from startup and 0.5937 MiB between the
first and last close. An earlier experiment found accumulated backing stores
and display links from AppKit window animations while the display was asleep.
Disabling those animations for nonactivating panels eliminated that growth
pattern. The synthetic open request through layer confirmation, including
fixture construction and probe I/O, took 20.081876 ms median, 23.805584 ms P95.

## Remaining release gates

* Real screen acquisition, its TCC attribution and the full capture peak
  (≤320 MiB) still need an authorized display. The measured UI-only peak
  was 126.6883 MiB. Neither the managed handoff nor panel animation test
  establishes real hotkey-to-visible P95 (warm ≤65 ms, cold ≤180 ms) or
  genuine cold-cache latency (≤600 ms).
* Mixed-scale and negative-origin descriptors, FP16 scRGB reference patches,
  monotonic grayscale, sRGB/P3 UI conversion and surface tagging were checked
  in the original build. Current captures request sRGB at acquisition.
  Physical mixed-display positioning (≤1 px), Spaces transitions, CJK IME and
  optical color accuracy (ΔE00 ≤2 for in-gamut sRGB samples) still need
  interactive hardware validation.
* The Windows and Linux adapters expose display topology and host policies.
  Real capture and foreground app lookup are implemented on macOS. Wayland
  reports the portal gesture requirement. Other unimplemented capabilities
  remain unavailable. App identity uses the localized application name for
  the title, without requesting accessibility permissions.
* Lifecycle tests cover child loss with a live lease and suspended-child
  cancellation. History-window churn and production worker crashes are
  outside this implementation. Search and scrolling budgets belong to later
  spikes.
