#!/usr/bin/env bash
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/../.."
umask 022

reuse_app=0
if [[ "${1:-}" == "--reuse-app" ]]; then
    reuse_app=1
elif [[ $# -gt 0 ]]; then
    echo "Usage: $0 [--reuse-app]" >&2
    exit 1
fi

out="$PWD/target/release"
app="$out/Crisp.app"
if (( ! reuse_app )) || [[ ! -d "$app" ]]; then
    release/macos/build_app.sh
fi
codesign --verify --deep --strict "$app"

binary="$app/Contents/MacOS/crisp"
bytes=$(stat -f %z "$binary")
echo "$binary is $bytes bytes (limit 8388608)" >&2
if (( bytes == 0 || bytes > 8388608 )); then
    exit 1
fi

arch=$(uname -m)
stage=$(mktemp -d "$out/.dmg.XXXXXX")
mount_dir="$stage/mnt"
attached=0
cleanup() {
    if (( attached )); then
        hdiutil detach "$mount_dir" -quiet 2>/dev/null || hdiutil detach "$mount_dir" -force -quiet 2>/dev/null || true
    fi
    rm -rf "$stage"
}
trap cleanup EXIT

src="$stage/src"
mkdir -p "$src" "$mount_dir"
# Preserve code signature, symlinks and extended attributes on Crisp.app.
ditto "$app" "$src/Crisp.app"
ln -s /Applications "$src/Applications"
install -m 0644 LICENSE README.md "$src/"

dmg="$out/Crisp-macos-$arch.dmg"
hdiutil create \
    -volname "Crisp" \
    -srcfolder "$src" \
    -ov \
    -format UDZO \
    -imagekey zlib-level=9 \
    "$stage/Crisp.dmg" >/dev/null
hdiutil verify "$stage/Crisp.dmg" >/dev/null

# Smoke-test the compressed image and the signed bundle inside it.
hdiutil attach -nobrowse -readonly -mountpoint "$mount_dir" "$stage/Crisp.dmg" >/dev/null
attached=1
codesign --verify --deep --strict "$mount_dir/Crisp.app"
"$mount_dir/Crisp.app/Contents/MacOS/crisp" --help >/dev/null
hdiutil detach "$mount_dir" -quiet
attached=0

mv -f "$stage/Crisp.dmg" "$dmg"
stat -f '%N %z bytes' "$dmg" >&2
printf '%s\n' "$dmg"
