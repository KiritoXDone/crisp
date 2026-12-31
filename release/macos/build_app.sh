#!/bin/bash
set -euo pipefail
export PATH="$HOME/.cargo/bin:$PATH"
cd "$(dirname "$0")/../.."
out="$PWD/target/release"
CRISP_VISION_ENGINE=$(python3 release/common/build_vision_pack.py)
export CRISP_VISION_ENGINE
# Official bundles include opt-in sync and hardware MP4. An explicitly
# empty override keeps only Cargo's default features.
features=${CRISP_RELEASE_FEATURES-sync,hardware-mp4}
# Keep the array nonempty under set -u on macOS Bash 3.2.
build_args=(-p crisp --locked --release)
if [[ -n "$features" ]]; then
    build_args+=(--features "$features")
fi
# Cargo also honors build.target in config files. Only package the binary
# reported by this invocation, including for a fresh (cached) artifact.
binary=$(cargo build "${build_args[@]}" --bin crisp --target-dir "$PWD/target" \
    --message-format=json-render-diagnostics | python3 -c '
import json, os, sys

paths = [m["executable"] for m in map(json.loads, sys.stdin)
         if m["reason"] == "compiler-artifact" and m["target"]["name"] == "crisp"
         and "bin" in m["target"]["kind"] and m.get("executable")]
if len(paths) != 1 or not os.path.isabs(paths[0]) or not os.path.isfile(paths[0]):
    sys.exit(f"Expected exactly one built crisp binary, got {paths!r}")
print(paths[0])
')
mkdir -p "$out"
plutil -lint release/macos/Info.plist
stage=$(mktemp -d "$out/.bundle.XXXXXX")
trap 'rm -rf "$stage"' EXIT
app="$stage/Crisp.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 0644 release/macos/Info.plist "$app/Contents/Info.plist"
install -m 0644 release/macos/AppIcon.icns "$app/Contents/Resources/AppIcon.icns"
install -m 0755 "$binary" "$app/Contents/MacOS/crisp"
# Pin a local development identity across rebuilds when one was provided.
# Never fall back to ad hoc if signing with that identity failed.
codesign --force --sign "${CRISP_CODESIGN_IDENTITY:--}" --timestamp=none "$app"
codesign --verify --strict --verbose=2 "$app"
if [[ -e "$out/Crisp.app" ]]; then
    mv "$out/Crisp.app" "$stage/previous.app"
fi
mv "$app" "$out/Crisp.app"
stat -f '%N %z bytes' "$binary" "$out/Crisp.app/Contents/MacOS/crisp"
