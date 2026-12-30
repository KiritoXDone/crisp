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

# Resolve just SQLite, including the private copy on Jammy. Leave the loader,
# libc and other system libraries to the host.
deps=$(LC_ALL=C ldd "$app/usr/bin/crisp")
if [[ "$deps" == *"libsqlite3.so.0 => "* ]]; then
    sqlite=$(sed -nE 's/^[[:space:]]*libsqlite3\.so\.0 => (\/.*) \(0x[[:xdigit:]]+\)$/\1/p' <<< "$deps")
    if [[ ! -f "$sqlite" ]]; then
        echo "Cannot resolve libsqlite3.so.0 for $archive" >&2
        exit 1
    fi
    install -D -m 0644 "$sqlite" "$app/usr/lib/libsqlite3.so.0"
    rm -f "$app/usr/lib/crisp/libsqlite3.so.0"
fi

cat > "$app/AppRun" <<'EOF'
#!/bin/sh
set -eu
HERE=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
export LD_LIBRARY_PATH="${HERE}/usr/lib${LD_LIBRARY_PATH:+:${LD_LIBRARY_PATH}}"
if [ "$#" -eq 0 ] && [ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]; then
    exec "${HERE}/usr/bin/crisp" ui
fi
exec "${HERE}/usr/bin/crisp" "$@"
EOF
chmod 0755 "$app/AppRun"
ln -s usr/share/applications/crisp.desktop "$app/crisp.desktop"
ln -s usr/share/icons/hicolor/256x256/apps/crisp.png "$app/crisp.png"
ln -s crisp.png "$app/.DirIcon"

name="Crisp-$arch.AppImage"
# AppStream metadata is already validated offline in CI; --no-appstream avoids
# network screenshot probes inside appimagetool.
APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$arch" appimagetool --no-appstream "$app" "$stage/$name" >&2
mv -f "$stage/$name" "$out/$name"
echo "$out/$name is $(wc -c < "$out/$name") bytes" >&2
printf '%s\n' "$out/$name"
