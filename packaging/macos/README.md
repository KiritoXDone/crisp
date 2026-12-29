# macOS arm64 packages

Crisp runs on Apple silicon with macOS 14 or later. To build from the
repository root, use Rust 1.89+, Python 3, Swift and a macOS 26+ SDK for
the Apple Translation bridge.

```sh
packaging/macos/build_app.sh
codesign --verify --deep --strict target/release/Crisp.app
open target/release/Crisp.app
```

The script builds the locked release with `--features sync`. Sync stays off
until you enable it. For a local build without sync, run
`CRISP_RELEASE_FEATURES="" packaging/macos/build_app.sh`.

[CI run 52474789247](https://github.com/KiritoXDone/crisp/actions/runs/52474789247)
at `514823a` measured **5.85 MiB** for the stripped macOS arm64 executable
with sync and **5.87 MiB** for the ad hoc signed executable in the bundle.
Both fit the 8 MiB limit.

## Signing and archiving

The script and release CI use an **ad hoc** signature. It provides local
integrity checks but no verified publisher identity or notarization.
For Developer ID distribution, re-sign the finished bundle with a Developer ID
Application identity, the hardened runtime and a secure timestamp. Submit it
for notarization and staple the ticket before making the final archive.

On an arm64 Mac, use the same archive layout as CI and verify the extracted app.

```sh
archive=target/release/Crisp-macos-arm64.tar.gz
COPYFILE_DISABLE=1 tar -czf "$archive" LICENSE README.md -C target/release Crisp.app
shasum -a 256 "$archive"
(
  set -eu
  stage=$(mktemp -d)
  trap 'rm -rf "$stage"' EXIT
  tar -xzf "$archive" -C "$stage"
  codesign --verify --deep --strict "$stage/Crisp.app"
  "$stage/Crisp.app/Contents/MacOS/crisp" --help
)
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
cp packaging/macos/homebrew/crisp.rb "$(brew --repository local/crisp)/Casks/crisp.rb"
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
