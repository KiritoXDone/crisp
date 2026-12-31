# Pinned renderer sources

The base imports contain the normalized crates.io manifests, sources, build
scripts, readmes and license notices. Examples, standalone tests, package
caches and nested lockfiles are omitted. Build through the workspace.

| Crate | Version | Upstream commit | crates.io SHA-256 |
| --- | --- | --- | --- |
| cpui | 0.5.0 | 9da2ac3e45f42eed85f79c1810d9879eb6d89a01 | b0a645f17282ff28dcaed9b23f9ed1ae43d1d9c2de7aae25468d0b28a1b1ca2c |
| cpui-render | 0.5.0 | 9da2ac3e45f42eed85f79c1810d9879eb6d89a01 | 5891e64ef429becf48aef97e26aa7ba28f3aff24f43b7123f6e5f7e08a13b0bd |
| winit | 0.30.13 | e9809ef54b18499bb4f2cac945719ecc2a61061b | a6755fa58a9f8350bd1e472d4c3fcc25f824ec358933bba33306d0b63df5978d |

[CPUI 0.5.0](https://github.com/DEEIX-AI/cpui/releases/tag/v0.5.0) supplies
custom damage, native destruction handling, Apple layer teardown and opaque
BGRA drawing. The workspace still overrides `cpui` for native policies and control hooks,
`cpui-render` for translucent pins and mapped test buffers, and `winit` for
native window policies. `cpui-icons` comes directly from crates.io.

## P1 · Custom damage (upstream)

Submit each local logical change once to `CustomArea::damage`. CPUI accumulates
changes by widget ID across layout passes and resolves them against the final
layout. Keep the source revision stable until the content is replaced.
The upstream region algorithm targets three passes for nearby changes and
allows up to 16 disjoint rectangles for sparse changes. Buffer-age repair
uses the same region. `Frame::damage_rect()` returns a physical `PixelRect`
for the current paint clip. [Renderer tests](../crates/crisp-ui/tests/render.rs)
cover both compaction cases and compare rotating 5K buffers pixel for pixel.

## P2 · Surface lifetime

CPUI handles native `Destroyed` events and occludes hidden surfaces. Dropping
the upstream Apple presenter clears CALayer contents, detaches the layer with
animations disabled and releases the IOSurface pool. This retires the local
`Surface::drop`, destruction handler and presenter cleanup. The winit patch
still disables the AppKit window animation for nonactivating panels.
With a sleeping monitor, closing animations otherwise kept WindowServer backing
stores and display link threads alive across rapid open/close cycles. The other native presenters already drop their owned mappings.
Use the [signed bundle cycle probe](../docs/SPIKES.md) to check both live and post-close memory.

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

On Windows, an opaque resizable window with an integrated title bar asks
DWM for rounded corners and extends the top frame by one physical pixel for
the native shadow. The sizing subclass keeps its original client coordinates.
See the [frame hook](cpui/src/platform/windows/frame.rs).

[`Ui::window_corner_radii`](cpui/src/window.rs) exposes native corner radii
in layout units. On Windows the DWM result, maximization and the dynamically
resolved `IsWindowArranged` determine the value. On macOS the frame view's
`effectiveCornerRadii` supplies each radius. Older systems use the optional
read-only private `_cornerRadius` selector when available. Unknown or
fullscreen geometry falls back to zero. Linux uses square opaque windows.

For integrated macOS windows, [the winit delegate](winit/src/platform_impl/macos/window_delegate.rs)
places the actual traffic lights at the optional toolbar coordinates, preserves
AppKit's button spacing and restores the original geometry before fullscreen.
The application reads the trailing edge of the controls from CPUI. On maximized
Windows and Linux windows, `Ui::extend_caption_hit` lets a caption button
reach the screen edge while preserving its painted size.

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

Both manifests disable the extra title-bar renderer. `cpui-render` now uses
upstream's `miniz_oxide` 0.9, already present through `flate2`. The former
downgrade to 0.8 no longer removes a dependency. Mapped pixels use `bytemuck`.
The [Linux release build](../release/linux/build_tarball.sh) probes the
x86_64 LTO linker for machine outlining to share repeated instructions.

## P4 · BGRA row copies

Upstream `Frame::bgra_opaque` takes physical dimensions and a byte stride,
ignoring the source alpha byte. The local `Frame::bgra_premultiplied` shares
the same layout checks, clipping and row traversal. It composites translucent
pins with source-over, applying inherited opacity once to color and alpha.

ScreenCaptureKit supplies sRGB pixels on all displays. CPUI's stock Apple
presenter already tags each IOSurface as sRGB. Capture overlays, pins, the
picker and PNG export share those values without a full-frame conversion.
The Windows FP16 scRGB conversion lives in `crisp-platform`.

## Reproducing damage measurements

The test-only use of `MappedOffscreen` rotates page-backed mappings through
the same CPUI renderer, buffer ages and layout as a window. It reports actual
pixels without retaining a heap screenshot. Tracked custom areas also receive
primary drag samples in arrival order, cleared when input is consumed.

See the [reproduction commands and host measurements](../docs/SPIKES.md)
for the 5K rendering oracle, signed native teardown checks and release gates.

## Control customization

The [Winc source map](../docs/design/winc.md) links each rule to Crisp code.
The [theme](../crates/crisp-ui/src/theme.rs) supplies the palettes, navigation
layout and focus rings. CPUI retains input, hit testing and accessibility.
The stock theme needs no customization.

| Crisp implementation | Remaining CPUI extension and reason |
| --- | --- |
| [Buttons and menus](../crates/crisp-ui/src/theme/controls.rs) and [title bar](../crates/crisp-ui/src/theme/caption.rs) | `Theme::controls` accepts button colors and an active menu layer. CPUI uses the same active item for pointer, keyboard and activation. Swatches use stock `with_accent` and small icon buttons use upstream `icon_size`. |
| [Search and shortcuts](../crates/crisp-ui/src/settings/hotkeys.rs) | `unframed_padded` keeps the editor's full hit area and reserves space for a separate trailing button. Plain `unframed` shrinks the target to the text line. Crisp paints the frame via `focus_within`. |
| [Navigation](../crates/crisp-ui/src/history_view/sidebar.rs) and [shortcut rows](../crates/crisp-ui/src/settings/hotkeys/rows.rs) | `row_style` and `marker` keep each sidebar entry a single accessible link. `children_with_hover` exposes child hits while building a row so inline actions appear immediately and stay visible when entered. |
| [Switch](../crates/crisp-ui/src/theme/switch.rs) and [segments](../crates/crisp-ui/src/theme/controls.rs) | `track_with` and `indicator_with` let Crisp supply geometry, paint and timing. CPUI still owns the switch label and keyboard behavior, segment measurements, minimum widths and roving focus. |
| [Icons](../crates/crisp-ui/src/theme/icons.rs) | `IconSource::Stroked` and `IconShapes` share one grid, placement cache and stroke generator with custom frames. The cache and damage hash include the stroke width. |
| [Pointer hints](../crates/crisp-ui/src/theme.rs) | `Theme::tooltip_delay` also applies when moving between adjacent elements. The ordinary window delay is skipped after the first hint. Element tooltips retain disabled anchors and icon-only accessibility checks. |

Run `cargo test --locked -p crisp-ui --all-features` to exercise these hooks.
For future upgrades, compare the contents of each pinned `src/` with its
published crate using `git diff --no-index --stat`. Comparing vendored releases
directly also counts changes made by upstream.

## Additional host refinements

- `patches/cpui/src/{app/view,context,window,ui/container}.rs` exposes native full-screen state separately from maximization. Integrated headers hide their buttons in full screen and ignore title-bar drags and double-clicks until the window returns.
- `input.rs` and `app/view.rs` map F13–F20 for the extended function keys supported by the native agent. They preserve Alt/Option at wheel-event time for native pin opacity gestures.
- `ui/container.rs` routes `Container::place<R>` through a zero-allocation non-generic `place_dyn` trampoline. Desktop entry points box the app once to share one `Runner<Box<dyn App>>` across hosts.
