#!/bin/bash
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/../.."
out="$PWD/target/release"
cargo build --locked --release --bin crisp --target-dir "$PWD/target"
plutil -lint packaging/macos/Info.plist
stage=$(mktemp -d "$out/.bundle.XXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/Crisp.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 0644 packaging/macos/Info.plist "$app/Contents/Info.plist"
install -m 0644 packaging/macos/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
install -m 0755 "$out/crisp" "$app/Contents/MacOS/crisp"
codesign --force --sign - --timestamp=none "$app"
codesign --verify --strict --verbose=2 "$app"
if [[ -e "$out/Crisp.app" ]]; then
    mv "$out/Crisp.app" "$stage/previous.app"
fi
mv "$app" "$out/Crisp.app"
stat -f '%N %z bytes' "$out/crisp" "$out/Crisp.app/Contents/MacOS/crisp"
