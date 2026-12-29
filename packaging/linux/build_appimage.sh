#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
if ! command -v appimagetool >/dev/null; then
    echo "Install appimagetool and put it on PATH first." >&2
    exit 1
fi

# Start from the same size-checked payload as the standalone tarball.
archive=$(packaging/linux/build_tarball.sh)
arch=${archive##*/crisp-linux-}
arch=${arch%.tar.gz}
out="$PWD/target/release"
stage=$(mktemp -d "$out/.appimage.XXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/Crisp.AppDir"
mkdir -p "$app/usr"
tar -xzf "$archive" -C "$app/usr"
ln -s usr/bin/crisp "$app/AppRun"
ln -s usr/share/applications/crisp.desktop "$app/crisp.desktop"
ln -s usr/share/icons/hicolor/scalable/apps/crisp.svg "$app/crisp.svg"
ln -s crisp.svg "$app/.DirIcon"

name="Crisp-$arch.AppImage"
ARCH="$arch" appimagetool "$app" "$stage/$name"
mv -f "$stage/$name" "$out/$name"
printf '%s\n' "$out/$name"
