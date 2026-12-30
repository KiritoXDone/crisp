# macOS arm64 packages

Crisp runs on Apple silicon with macOS 14 or later. To build from the
repository root, use Rust 1.89+, Python 3, Swift and a macOS 26+ SDK for
the Apple Translation bridge.

```sh
release/macos/build_app.sh
codesign --verify --deep --strict target/release/Crisp.app
open target/release/Crisp.app
```

Official macOS bundles include `--features sync,hardware-mp4`. Sync stays
off until you enable it. Hardware H.264 and HEVC MP4 encoding is available
out of the box when the Mac supports the selected codec and frame size.

Set `CRISP_RELEASE_FEATURES` to replace the feature list. For example,
`CRISP_RELEASE_FEATURES=hardware-mp4 release/macos/build_app.sh` omits sync.
Use `CRISP_RELEASE_FEATURES="" release/macos/build_app.sh` for Cargo's
default features alone.

[CI run 52474789247](https://github.com/KiritoXDone/crisp/actions/runs/52474789247)
at `514823a` measured **5.85 MiB** for the stripped macOS arm64 executable
with sync and **5.87 MiB** for the ad hoc signed executable in the bundle.
Both fit the 8 MiB limit.

## Signing and archiving

The script and release CI default to **ad hoc** signing. This checks local
integrity without verifying the publisher or providing notarization.
A changed ad hoc executable has a different [code identity](https://developer.apple.com/documentation/technotes/tn3127-inside-code-signing-requirements).
For local upgrades, set `CRISP_CODESIGN_IDENTITY` to the same installed
Apple Development signing identity on each build. An invalid identity fails the build.

If Screen Recording already shows Crisp enabled after an ad hoc update,
quit and reopen the installed copy and use **Settings → Permissions → Check again**.
If access is still unavailable, remove only Crisp from the Screen Recording
list in System Settings, add the installed copy again and follow the system
prompt. This leaves Accessibility and other applications untouched.

For Developer ID distribution, re-sign the finished bundle with a Developer ID
Application identity, the hardened runtime and a secure timestamp. Submit it
for notarization and staple the ticket before making the final archive.

## Disk image (`.dmg`) and archive

Build a drag-to-Applications `.dmg` directly on an arm64 Mac (zero extra tools;
uses macOS `hdiutil`, verifies the disk image, mounts it read-only, and checks
the signed `Crisp.app` inside):

```sh
release/macos/build_dmg.sh
# Or reuse an already-built target/release/Crisp.app:
release/macos/build_dmg.sh --reuse-app
```

For a `.tar.gz` archive using the same layout as CI:

```sh
archive=target/release/Crisp-macos-arm64.tar.gz
COPYFILE_DISABLE=1 tar -czf "$archive" LICENSE README.md -C target/release Crisp.app
shasum -a 256 "$archive"
```

## Homebrew Cask

[crisp.rb](homebrew/crisp.rb) is a template for a local tap. Before tagging,
set `version` to the tag without `v`. After the
[release](https://github.com/KiritoXDone/crisp/releases) is published,
replace the all-zero `sha256` with the `Crisp-macos-arm64.tar.gz` digest
from that release's `SHA256SUMS.txt`.
The placeholder deliberately fails verification.

```sh
brew tap-new local/crisp  # once
cp release/macos/homebrew/crisp.rb "$(brew --repository local/crisp)/Casks/crisp.rb"
brew install --cask local/crisp/crisp
crisp --help
```

Homebrew installs `Crisp.app` and links its `crisp` CLI. Open the app to start
the menu bar agent. Grant Screen Recording access for live capture. Use a
normal uninstall to keep local history. The cask's `--zap` paths use lowercase
`crisp`, so on case-sensitive volumes check `~/Library/Application Support/Crisp`
separately.

See the [changelog](../../CHANGELOG.md) for the Winc two-pane History,
shelf thumbnails and streamlined capture capsule preview. Other packaging
guides cover [Windows](../windows/README.md) and [Linux](../linux/README.md).
