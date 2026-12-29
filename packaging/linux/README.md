# Linux packages

Use Rust 1.89+, a C toolchain, GNU tar and gzip. On Ubuntu 24.04, install
the development libraries and build from the repository root.

```sh
sudo apt-get install build-essential pkg-config libsqlite3-dev libx11-dev libxcb1-dev \
    libxkbcommon-dev libwayland-dev libfontconfig1-dev
packaging/linux/build_tarball.sh
tar -tzf target/release/crisp-linux-x86_64.tar.gz
```

The archive name follows the Rust target architecture. The script checks the
stripped executable against the 8 MiB limit before staging it. Linux packages
keep the default Cargo features and dynamically link the distribution's
`libsqlite3.so.0` with FTS5 and serialization support. Ordinary Cargo builds
use bundled SQLite. Release builds use `panic = "abort"`, so the Linux package
omits dead unwind tables and enables LLD safe ICF with packed relative
relocations on x86_64 glibc (targeting Ubuntu 24.04 or a compatible glibc
system).

Extract to a staging directory. Copy `bin/` and `share/` into a prefix such as
`~/.local` and keep `LICENSE` and `README.md` with the installation. Make sure
the desktop session can find `crisp` on `PATH`. Start Crisp once to run the
agent before using the Capture Region or Clipboard History desktop actions.

With [appimagetool](https://github.com/AppImage/appimagetool) on `PATH`, run
`packaging/linux/build_appimage.sh` to wrap the same payload in
`target/release/Crisp-<arch>.AppImage`. It still uses the host's SQLite,
fontconfig, fonts and display libraries.

## Desktop sessions

- X11 live capture needs an active XRandR output and a compatible TrueColor
  visual with MIT-SHM 1.2 or newer.
- Wayland sessions never use XWayland root capture. On wlroots, Crisp can
  use layer shell for overlays when advertised. Capture still needs
  compositor integration.
- GNOME and KDE Wayland report that capture needs a user gesture. A portal
  capture flow is pending. Use `crisp capture --file input.png --action save`
  for an existing image.
