# Linux packages

Use Rust 1.89+, a C toolchain, GNU tar and gzip. On Ubuntu 24.04, install
the development libraries and build from the repository root.

```sh
sudo apt-get install build-essential pkg-config libsqlite3-dev libx11-dev libxcb1-dev \
    libxkbcommon-dev libwayland-dev libfontconfig1-dev
release/linux/build_tarball.sh
tar -tzf target/release/crisp-linux-x86_64.tar.gz
```

The archive name follows the Rust target architecture
(`crisp-linux-x86_64.tar.gz` or `crisp-linux-aarch64.tar.gz`). The script
builds the locked release with `--features sync` and checks the stripped
executable against the 8 MiB limit before staging it. Sync stays off until
you enable it.
[CI run 52474789247](https://github.com/KiritoXDone/crisp/actions/runs/52474789247)
at `514823a` measured **7.82 MiB** for the Linux x86_64 executable. Live
desktop smoke testing is ongoing.

Linux packages dynamically link the distribution's
`libsqlite3.so.0` with FTS5 and serialization support. Ordinary Cargo builds
use bundled SQLite. Release builds use `panic = "abort"`, so the Linux package
omits dead unwind tables and enables LLD safe ICF with packed relative
relocations on glibc. For x86_64 the script also probes a bitcode link
with the configured linker. When supported, LLD strips debug metadata
imported from the standard library before generating machine code for the
final binary. LLVM still emits required unwind records. The same 8 MiB
limit applies if that probe fails. Use a rustup toolchain with its matching
LLD on Ubuntu 24.04 or a compatible glibc system.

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

# Universal single-file AppImage (requires appimagetool on PATH)
release/linux/build_appimage.sh "$tarball"
chmod +x target/release/Crisp-*.AppImage && ./target/release/Crisp-*.AppImage
```

Every format dynamically uses the host's `libsqlite3.so.0`, fontconfig, fonts
and display libraries. Start Crisp once to run the resident agent before using
the Capture Region or Clipboard History desktop actions.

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
