# Linux packages

Official x86_64 and ARM64 builds target Ubuntu 22.04 LTS or later
(glibc 2.35+) with X11 or Wayland. To reproduce the baseline, use Rust
1.89+, GNU tar and gzip on Ubuntu 22.04. Install the build dependencies
and run the following commands from the repository root.

```sh
sudo apt-get install build-essential binutils lld python3 pkg-config libsqlite3-dev libx11-dev libxcb1-dev \
    libxkbcommon-dev libwayland-dev libfontconfig1-dev
release/linux/build_tarball.sh
tar -tzf target/release/crisp-linux-x86_64.tar.gz
```

The archive name follows the Rust target architecture
(`crisp-linux-x86_64.tar.gz` or `crisp-linux-aarch64.tar.gz`). The script
builds the locked release with `--features sync` and checks the stripped
executable against the 8 MiB limit before staging it. Sync stays off until
you enable it.

When `readelf` is available, packaging rejects glibc requirements above
`CRISP_LINUX_MAX_GLIBC` (default `2.35`), including weak references. For a
local build on a newer distribution, `CRISP_LINUX_MAX_GLIBC=auto` skips the
numeric ceiling. Packed relative relocations (DT_RELR) remain disallowed.
CI checks the extracted executable and every bundled AppImage library against glibc 2.35.

The release profile uses `panic = "abort"`. On x86_64, frame pointers reduce
the size of unwind records. The linker omits the optional `.eh_frame_hdr`
index when supported and keeps `.eh_frame`. Safe identical code folding is
enabled when available. The script probes the configured linker and the
LLD bundled with Rust. When the linker supports it, LLD strips debug metadata
from the standard library before machine code generation. Every link path
must meet the same 8 MiB executable limit.

The tarball, DEB and RPM use the distribution's SQLite when it is 3.42+
with FTS5 and serialization support. Ubuntu 22.04 ships SQLite 3.37, which
lacks `sqlite3_error_offset` and the `unixepoch('subsec')` clock used for
clipboard expiry. On older build hosts, packaging compiles the SQLite source
already pinned by Cargo into `lib/crisp/libsqlite3.so.0`. Keep that directory
alongside `bin` when unpacking the tarball. Ordinary Cargo builds use bundled
SQLite.

## Native packages (`.deb`, `.rpm`, `.AppImage`)

All three Linux desktop package formats wrap the exact same size-checked
tarball payload (passing the tarball path skips rebuilding Rust):

```sh
tarball=$(release/linux/build_tarball.sh)

# Debian / Ubuntu / Linux Mint (.deb — requires dpkg-deb)
release/linux/build_deb.sh "$tarball"
sudo apt install ./target/release/crisp_*_*.deb

# Fedora / RHEL / Rocky / openSUSE (.rpm — requires rpmbuild)
release/linux/build_rpm.sh "$tarball"
sudo dnf install ./target/release/crisp-*.rpm

# Single-file AppImage on Ubuntu (requires appimagetool on PATH)
sudo apt-get install libxkbcommon-x11-0 libxcb-xkb1
release/linux/build_appimage.sh "$tarball"
chmod +x target/release/Crisp-*.AppImage && ./target/release/Crisp-*.AppImage
```

The AppImage includes SQLite and the X11 keyboard libraries
`libxkbcommon.so.0`, `libxkbcommon-x11.so.0` and `libxcb-xkb.so.1`.
The window backend loads XKB at runtime, so inspecting the executable
with `ldd` misses it. CI opens an offline X11 window and checks the UI
process's memory map to verify that all three libraries came from the image.

All formats use the host's glibc, fontconfig, fonts and core display libraries.
On minimal Ubuntu X11 systems, install `libxcursor1`, `libx11-xcb1` and
`libxi6`. For the tarball, DEB and RPM, also install `libxkbcommon-x11-0`.

On X11 or Wayland, launching the AppImage without arguments starts or
activates the agent and opens first-run setup or Clipboard History. Arguments
pass through unchanged. Use `./Crisp-x86_64.AppImage agent` to start only the
background service. Without a display, launching with no arguments starts or
activates the agent.

## Desktop sessions

- X11 live capture needs an active XRandR output and a compatible TrueColor
  visual with MIT-SHM 1.2 or newer.
- Wayland sessions never use XWayland root capture. On wlroots, Crisp can
  use layer shell for overlays when advertised. Capture still needs
  compositor integration.
- GNOME and KDE Wayland report that capture needs a user gesture. A portal
  capture flow is pending. Use `crisp capture --file input.png --action save`
  for an existing image.

See the [changelog](../../CHANGELOG.md) for the Winc two-pane History,
shelf thumbnails and streamlined capture capsule preview. Other packaging
guides cover [macOS](../macos/README.md) and [Windows](../windows/README.md).
