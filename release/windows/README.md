# Windows x64 & ARM64 packages

Use PowerShell 7, Rust 1.89+ with the `x86_64-pc-windows-msvc` or
`aarch64-pc-windows-msvc` target and Visual Studio Build Tools with Desktop
development with C++ and the Windows SDK. Run from the repository root.

```powershell
pwsh -NoProfile -File release/windows/build_zip.ps1
Get-FileHash target/release/crisp-windows-*.zip -Algorithm SHA256
```

The script detects the host Rust target (or honors `CARGO_BUILD_TARGET`),
builds the locked release with `--features sync`, embeds the application
manifest in a staging copy, rejects executables over 8 MiB, and writes
`crisp-windows-x86_64.zip` or `crisp-windows-arm64.zip`.
Sync stays off until you enable it.
[CI run 52474789247](https://github.com/KiritoXDone/crisp/actions/runs/52474789247)
at `514823a` measured **7.05 MiB** for the stripped Windows x86_64 executable
with its embedded manifest. Live desktop smoke testing is ongoing.

The ZIP contains `crisp.exe`, `crisp.exe.manifest`, `LICENSE` and `README.md`
at its root.
Extract all four to a private directory and run `.\crisp.exe` to start the agent.
Use the same Rust, SDK and PowerShell versions when comparing archive hashes.

## Native Installer (`.exe`)

With [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`ISCC.exe`) installed,
build a per-user installer (`Crisp-Setup-x86_64.exe` or `Crisp-Setup-arm64.exe`)
that installs into `%LocalAppData%\Programs\Crisp` without requiring UAC
elevation, adds a Start Menu shortcut, optionally adds `crisp.exe` to your user
`PATH` and sign-in startup, and registers standard Windows uninstall:

```powershell
pwsh -NoProfile -File release/windows/build_installer.ps1
# Or wrap an already-built portable ZIP:
pwsh -NoProfile -File release/windows/build_installer.ps1 -FromZip target/release/crisp-windows-x86_64.zip
```

## Package manager templates

[Scoop](scoop/crisp.json) and [winget](winget/KiritoXDone.Crisp.yaml) use
an all-zero placeholder that fails verification. Before tagging `vX.Y.Z`, set
the version to `X.Y.Z` and update both download URLs. After publication,
replace each placeholder with the ZIP's SHA-256 from the release's
`SHA256SUMS.txt`. Verify the download against that digest before testing the
manifests. Keep the license identifier `GPL-3.0-or-later`.

See the [changelog](../../CHANGELOG.md) for the Winc two-pane History,
shelf thumbnails and streamlined capture capsule preview. Other packaging
guides cover [macOS](../macos/README.md) and [Linux](../linux/README.md).
