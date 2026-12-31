#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
umask 022

if ! command -v dpkg-deb >/dev/null; then
    echo "Install dpkg-deb (dpkg) to build Debian packages." >&2
    exit 1
fi

archive=${1:-}
if [[ -z "$archive" ]]; then
    archive=$(release/linux/build_tarball.sh)
fi
if [[ ! -f "$archive" ]]; then
    echo "Expected tarball at $archive" >&2
    exit 1
fi

arch=${archive##*/crisp-linux-}
arch=${arch%.tar.gz}
case "$arch" in
    x86_64)  deb_arch="amd64" ;;
    aarch64) deb_arch="arm64" ;;
    *) echo "Unsupported Linux architecture '$arch' in $archive" >&2; exit 1 ;;
esac

version=$(python3 -B -c '
import pathlib, re
text = pathlib.Path("Cargo.toml").read_text(encoding="utf-8")
m = re.search(r"(?ms)^\[workspace\.package\][^\[]*?^\s*version\s*=\s*\"([^\"]+)\"", text)
if not m:
    raise SystemExit("Failed to read workspace.package.version")
print(m.group(1))
')
# Debian sorts ~prerelease before the final version (0.1.0~rc.1 < 0.1.0).
deb_version=${version/-/\~}

out="$PWD/target/release"
mkdir -p "$out"
stage=$(mktemp -d "$out/.deb.XXXXXX")
trap 'rm -rf "$stage"' EXIT

pkg="$stage/pkg"
mkdir -p "$pkg/DEBIAN" "$pkg/usr/bin" "$pkg/usr/share/applications" \
    "$pkg/usr/share/icons/hicolor/scalable/apps" "$pkg/usr/share/icons/hicolor/256x256/apps" \
    "$pkg/usr/share/metainfo" "$pkg/usr/share/doc/crisp"

extract="$stage/extract"
mkdir -p "$extract"
tar -xzf "$archive" -C "$extract"

bytes=$(wc -c < "$extract/bin/crisp")
if (( bytes == 0 || bytes > 8388608 )); then
    echo "Invalid crisp binary size inside $archive: $bytes bytes" >&2
    exit 1
fi

install -m 0755 "$extract/bin/crisp" "$pkg/usr/bin/crisp"
install -m 0644 "$extract/share/applications/crisp.desktop" "$pkg/usr/share/applications/crisp.desktop"
install -m 0644 "$extract/share/icons/hicolor/scalable/apps/crisp.svg" \
    "$pkg/usr/share/icons/hicolor/scalable/apps/crisp.svg"
install -m 0644 "$extract/share/icons/hicolor/256x256/apps/crisp.png" \
    "$pkg/usr/share/icons/hicolor/256x256/apps/crisp.png"
install -m 0644 "$extract/share/metainfo/io.github.kiritoxdone.Crisp.metainfo.xml" \
    "$pkg/usr/share/metainfo/io.github.kiritoxdone.Crisp.metainfo.xml"
install -m 0644 "$extract/LICENSE" "$pkg/usr/share/doc/crisp/copyright"
install -m 0644 "$extract/README.md" "$pkg/usr/share/doc/crisp/README.md"

depends="libc6, libsqlite3-0 (>= 3.42)"
if [[ -f "$extract/lib/crisp/libsqlite3.so.0" ]]; then
    install -D -m 0644 "$extract/lib/crisp/libsqlite3.so.0" "$pkg/usr/lib/crisp/libsqlite3.so.0"
    depends="libc6"
fi
installed_kb=$(du -sk "$pkg/usr" | awk '{print $1}')
cat > "$pkg/DEBIAN/control" <<EOF
Package: crisp
Version: ${deb_version}
Section: utils
Priority: optional
Architecture: ${deb_arch}
Installed-Size: ${installed_kb}
Maintainer: KiritoXDone <KiritoXDone@users.noreply.github.com>
Homepage: https://github.com/KiritoXDone/crisp
Depends: ${depends}
Recommends: libfontconfig1, libx11-6, libxcb1, libxkbcommon0, libwayland-client0, curl
Description: Native screenshot and clipboard manager with annotation and search
 Crisp is a pure CPU-rendered screenshot capture, annotation, floating pin,
 and searchable clipboard history manager with optional encrypted LAN and
 Tailscale clipboard sync.
EOF

deb_name="crisp_${deb_version}_${deb_arch}.deb"
dpkg-deb --build --root-owner-group "$pkg" "$stage/$deb_name" >/dev/null
mv -f "$stage/$deb_name" "$out/$deb_name"
echo "$out/$deb_name is $(wc -c < "$out/$deb_name") bytes" >&2
printf '%s\n' "$out/$deb_name"
