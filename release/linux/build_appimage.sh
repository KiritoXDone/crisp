#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
umask 022

if ! command -v appimagetool >/dev/null; then
    echo "Install appimagetool and put it on PATH first." >&2
    exit 1
fi

# Start from the same size-checked payload as the standalone tarball.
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
out="$PWD/target/release"
mkdir -p "$out"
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
# AppStream metadata is already validated offline in CI; --no-appstream avoids
# network screenshot probes inside appimagetool.
APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$arch" appimagetool --no-appstream "$app" "$stage/$name" >&2
mv -f "$stage/$name" "$out/$name"
echo "$out/$name is $(wc -c < "$out/$name") bytes" >&2
printf '%s\n' "$out/$name"
