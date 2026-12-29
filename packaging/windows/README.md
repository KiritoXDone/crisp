# Windows x64 packages

Use PowerShell 7, Rust 1.89+ with the `x86_64-pc-windows-msvc` target and
Visual Studio Build Tools with Desktop development with C++ and the Windows SDK.
Run from the repository root.

```powershell
pwsh -NoProfile -File packaging/windows/build_zip.ps1
Get-FileHash target/release/crisp-windows-x86_64.zip -Algorithm SHA256
```

The script builds the locked default release, embeds the application manifest
in a staging copy and rejects executables over 8 MiB. The ZIP contains
`crisp.exe`, `crisp.exe.manifest`, `LICENSE` and `README.md` at its root.
Extract all four to a private directory and run `.\crisp.exe` to start the agent.
Use the same Rust, SDK and PowerShell versions when comparing archive hashes.

## Package manager templates

`scoop/crisp.json` and `winget/KiritoXDone.Crisp.yaml` use an all-zero
placeholder that fails verification. For a published `vX.Y.Z` tag, set the
version to `X.Y.Z`, update both download URLs and replace each placeholder
with the ZIP's SHA-256 from the release's `SHA256SUMS.txt`. Verify the download
against that digest before testing the manifests. Keep the custom license
identifier `LicenseRef-MITNA-1.0`.
