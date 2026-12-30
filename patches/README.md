# Pinned renderer sources

The base import contains the normalized crates.io manifests, source trees,
build script, readmes and license notices from the versions locked in
b0380ed. Examples, standalone tests, package caches and nested lockfiles are
omitted. Build through the workspace.

| Crate | Version | Upstream commit | crates.io SHA-256 |
| --- | --- | --- | --- |
| cpui | 0.4.3 | 1ae45c625a4f63c00e7c4814a406711393dda7bc | 0b3466031864764c2d591821e232f716909dae43a9414613b539726e42946acc |
| cpui-render | 0.4.3 | 1ae45c625a4f63c00e7c4814a406711393dda7bc | 522fc3fc1aad4958923f488980df9aeb12c99b725cd1add91ab55faf0629104d |
| winit | 0.30.13 | e9809ef54b18499bb4f2cac945719ecc2a61061b | a6755fa58a9f8350bd1e472d4c3fcc25f824ec358933bba33306d0b63df5978d |

## P1 · Custom damage

`CustomArea::damage` (on its element builder) takes local logical rectangles each
pass. Use a stable revision for the immutable source. The normal layout/hash
path still covers moves and replacements. A failed presentation invalidates
the next frame. The renderer subtracts intersections, joins full edges and
compacts only at 16 slots. Buffer ages still combine prior changes through
the same region. `Frame::damage_rect` exposes the actual physical repaint.
Workspace regression tests exercise the real CPUI paint callbacks.

## P2 · Surface lifetime

CPUI's Surface owns the occlusion transition, including failed opens, suspend,
native Destroyed, programmatic close and loop exit. Dropping the Apple presenter
clears CALayer contents, detaches it with animations disabled and releases the
IOSurface pool. Nonactivating panels also disable the AppKit window animation.
With a sleeping monitor, closing animations otherwise kept WindowServer backing
stores and display link threads alive across rapid open/close cycles. The other native presenters already drop their owned mappings.
Use the signed bundle cycle probe below to check both live and post-close memory.

## P3 · Host policies

Opt into `Options::nonactivating()` on startup and per window. macOS skips
both startup activation calls, uses accessory policy and constructs an NSPanel
with NonactivatingPanel, CanJoinAllSpaces and FullScreenAuxiliary. Delegate and
view retain the common NSWindow base. They share a monotonic window ID so a
queued Destroyed event from a closed overlay cannot target a new pin at the
same AppKit address. Win32 stores the policy in WindowFlags,
keeps TOOLWINDOW and shows with NOACTIVATE. Explicit editing gestures permit
keyboard input until focus loss, hide, click-through or release. On macOS
the panel becomes key without activating the accessory app. The panel prepares
its accessibility root before the first focus request. This lets AccessKit
finish creating its tree before AppKit asks for the focused element on a
cold launch. Ordinary
windows that request focus on show activate the accessory app, so the first
keystroke reaches the clipboard search or the recording preview. File dialogs use an asynchronous AppKit sheet attached
to the window that requested it, including on a secondary display. The
deferred callback checks that the parent is still visible. Menu-less hosts
supply the standard Edit shortcuts until the sheet is dismissed. On Win32 the
tool requests foreground permission directly without simulating keystrokes.
On macOS, live capture opts into one pointer sample after placement. AppKit
can omit the first motion event when a panel appears under a stationary
cursor. Only a panel containing that point receives the initial hover, so
Escape can dismiss the selection without activating the host. Imported
images, pins and recording controls do not opt in.
Display windows can supply a native physical origin, avoiding the ambiguity
of re-scaling a mixed-DPI desktop coordinate.
The CPUI app error type accepts I/O failures so a host can propagate platform
or transport errors through the existing run entry point.

An explicit position requested on the first frame overrides initial centering.
This keeps the recording controls outside the source when the window is shown.

On Wayland check `ActiveEventLoopExtWayland::supports_layer_shell`.
`Options::layer_overlay(output)` requests a separate SCTK layer role on an
optional native output, never a second role on an xdg surface. It is anchored
to all edges and ignores exclusive zones. The keyboard starts at None and
switches to OnDemand during editing. CPUI uses XDG when the compositor lacks
layer-shell v4, and always for image editors. SCTK acknowledges configure.
`Options::layer_panel(output, x, y)` keeps the requested logical size and
anchors a smaller surface to the top left of the chosen output. The recording
controls and the click-through border use separate panels. Positioning an
ordinary XDG window after mapping cannot keep it out of the recording.
Only XDG toplevels can serve as `xdg-foreign` parents. Trying to export a
layer surface disconnects the client. For a PNG chooser, pass an empty parent
on layers and temporarily move the overlay to the bottom layer (v2+).
Set keyboard interactivity to None in the same surface commit. On Sway 1.7,
lowering the overlay first can route the chooser's keystrokes to the editor.
Restore the overlay on return. Request OnDemand only when focus is absent
to keep a pointer drag intact over an ordinary application. The Sway test in
[desktop acceptance](../tools/desktop/README.md) exercises both surface roles.
If an output disappears, the host receives window_open_failed and an update
so it can retire the whole display batch and release its leases.

On Linux, `patches/cpui/Cargo.toml` disables default `winit/wayland-csd-adwaita`
(avoiding a duplicate `sctk-adwaita`/`ab_glyph` titlebar renderer on borderless
surfaces) and makes `accesskit_winit/accesskit_unix` (`zbus`/AT-SPI async
runtime) opt-in via the `linux-a11y` feature so the stripped Linux core binary
stays within the ≤ 8 MiB release budget while preserving macOS and Windows
native accessibility adapters.

## P4 · Source encoding and row copies

`Frame::bgra_opaque` takes physical dimensions, byte stride and already opaque
BGRA8. Clipping, pending glyphs and partial repaint apply before copying rows.
For translucent pins, `Frame::bgra_premultiplied` uses source-over with
inherited opacity applied once to color and alpha.
Set `Options::color_space` before first paint and use `SurfaceColorSpace::ui_color`
for sRGB controls. Samples from the source keep their encoding. Apple tags
every new IOSurface with the corresponding named color space and retires the
old pool on a change. Other presenters remain SDR sRGB. The FP16 scRGB
conversion is independent of the renderer and lives in crisp-platform.

## Reproducing damage measurements

The test-only use of `MappedOffscreen` rotates page-backed mappings through
the same CPUI renderer, buffer ages and layout as a window. It reports actual
pixels without retaining a heap screenshot. Tracked custom areas also receive
primary drag samples in arrival order, cleared when input is consumed.

See the [reproduction commands and host measurements](../docs/SPIKES.md)
for the 5K rendering oracle, signed native teardown checks and release gates.

## Additional upstreamable CPUI refinements

- The [Winc source map](../docs/design/winc.md) documents the optional control styles in `patches/cpui/src/theme.rs`. `actions` separates solid fills from text accents. An explicit `with_accent` overrides the primary fill for document swatches. `menu_active` unifies keyboard and pointer highlighting. `tooltip_delay` allows a fixed pointer delay even when moving between nearby controls.
- In `src/ui/`, `sidebar.rs` accepts a colored marker and a separate hover background, and `text_input.rs` supports filled fields and an optional trailing action slot. `container.rs` exposes hover while building children so a shortcut row can show inline actions without an extra frame and keep hover as the pointer enters those actions. `switch.rs`, `segmented.rs` and `tabs.rs` share time-based indicator motion when requested. Stock controls keep their default feedback. Exercise the opt-in paths with `cargo test --locked -p crisp-ui --all-features --test winc_workbench`.
- `patches/cpui/src/{app/view,context,window,ui/container}.rs` exposes native full-screen state separately from maximization. Integrated headers hide their buttons in full screen and ignore title-bar drags and double-clicks until the window returns.
- `patches/cpui/src/ui/button.rs` allows a hover foreground for icon buttons. The Winc close button uses it to keep the glyph legible over its red hover background.

- `patches/cpui/src/lib.rs`: re-exports `cpui_icons::{GRID as ICON_GRID, Shape as IconShape}` and the same `draw_stroked_icon` function used by CPUI. `IconSource::Stroked` decouples the optical center, grid size and pen width from the layout slot. Include the width in both placement caching and damage tracking.
- `patches/cpui/src/input.rs`, `app/view.rs`: maps F13–F20 for the extended function keys already supported by the native agent and propagates held `Alt/Option` modifier state onto `Input` for native pin opacity wheel gestures.
- `patches/cpui/src/ui/container.rs`: routes `Container::place<R>` through a zero-allocation non-generic `place_dyn` trampoline, eliminating repeated container/scroll/overlay monomorphization across hundreds of `.children(...)` call sites (−308 KiB on macOS ARM64 release).
