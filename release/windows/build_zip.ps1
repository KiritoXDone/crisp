#Requires -Version 7.0
using namespace System.IO.Compression
using namespace System.Runtime.InteropServices

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# Prefer the selected developer shell's SDK. Hosted runners also install the
# SDK outside PATH, in a versioned Windows Kits directory.
$mt = Get-Command mt.exe -CommandType Application -ErrorAction SilentlyContinue |
    Select-Object -First 1 -ExpandProperty Source
if (!$mt) {
    $kits = Get-ItemPropertyValue 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots' KitsRoot10
    $hostArches = if ([RuntimeInformation]::OSArchitecture -eq [Architecture]::Arm64) {
        @('arm64', 'x64', 'x86')
    } else {
        @('x64', 'arm64', 'x86')
    }
    foreach ($toolArch in $hostArches) {
        $mt = Get-ChildItem "$kits\bin\10.*\$toolArch\mt.exe" -File -ErrorAction SilentlyContinue |
            Sort-Object { [version]$_.Directory.Parent.Name } -Descending |
            Select-Object -First 1 -ExpandProperty FullName
        if ($mt) { break }
    }
}
if (!$mt) { throw 'Install the Windows SDK with the manifest tool (mt.exe).' }

$target = if ($env:CARGO_BUILD_TARGET) {
    $env:CARGO_BUILD_TARGET
} else {
    $hostLine = & rustc -vV | Select-String '^host:\s*(\S+)$' | Select-Object -First 1
    if (!$hostLine) { throw 'Failed to determine host Rust target from rustc -vV.' }
    $hostLine.Matches[0].Groups[1].Value
}
switch ($target) {
    'x86_64-pc-windows-msvc'  { $arch = 'x86_64' }
    'aarch64-pc-windows-msvc' { $arch = 'arm64' }
    default { throw "Expected a supported Windows MSVC target, got '$target'." }
}

Push-Location -LiteralPath "$PSScriptRoot/../.."
$previousEngine = $env:CRISP_VISION_ENGINE
$previousLink = $env:_LINK_
$previousRustFlags = $env:RUSTFLAGS
try {
    $env:_LINK_ = "$previousLink /Brepro"
    $env:CRISP_VISION_ENGINE = & python release/common/build_vision_pack.py $target
    if ($LASTEXITCODE -ne 0) { throw "Vision pack build failed" }
    if ($target -eq 'x86_64-pc-windows-msvc') {
        $x64CryptoFlags = '--cfg curve25519_dalek_backend="serial" --cfg chacha20_force_sse2 --cfg poly1305_force_soft'
        $env:RUSTFLAGS = if ($previousRustFlags) { "$previousRustFlags $x64CryptoFlags" } else { $x64CryptoFlags }
    }
    $features = if ($null -ne $env:CRISP_RELEASE_FEATURES) { $env:CRISP_RELEASE_FEATURES } else { 'sync' }
    $cargoArgs = @('build', '-p', 'crisp', '--release', '--locked')
    if ($features) { $cargoArgs += @('--features', $features) }
    $cargoArgs += @('--bin', 'crisp', '--target', $target, '--target-dir', 'target')
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }

    $out = [IO.Directory]::CreateDirectory("$PWD/target/release").FullName
    $stage = [IO.Directory]::CreateDirectory("$out/.zip-$([guid]::NewGuid())").FullName
    try {
        $files = @(
            'LICENSE'
            'README.md'
            "target/$target/release/crisp.exe"
            'release/windows/crisp.exe.manifest'
        )
        Copy-Item -LiteralPath $files -Destination $stage
        # Windows prefers an embedded manifest over a sidecar. Only modify the staged copy.
        $exe = Join-Path $stage 'crisp.exe'
        & $mt -nologo -manifest "$exe.manifest" "-outputresource:$exe;#1"
        if ($LASTEXITCODE -ne 0) { throw "Manifest embedding failed ($LASTEXITCODE)" }
        $bytes = (Get-Item -LiteralPath $exe).Length
        Write-Host "crisp.exe ($target) is $bytes bytes (limit 8388608)"
        if ($bytes -eq 0 -or $bytes -gt 8388608) { throw 'Invalid release executable size' }

        # Fixed entry order and DOS timestamps make identical inputs byte-reproducible.
        $name = "crisp-windows-$arch.zip"
        $zip = [ZipFile]::Open("$stage/$name", [ZipArchiveMode]::Create)
        try {
            foreach ($path in $files) {
                $file = [IO.Path]::GetFileName($path)
                [IO.File]::SetLastWriteTime("$stage/$file", [datetime]'1980-01-01')
                [void][ZipFileExtensions]::CreateEntryFromFile($zip, "$stage/$file", $file)
            }
        } finally {
            $zip.Dispose()
        }
        [IO.File]::Move("$stage/$name", "$out/$name", $true)
        Write-Output "$out/$name"
    } finally {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
} finally {
    $env:CRISP_VISION_ENGINE = $previousEngine
    $env:_LINK_ = $previousLink
    $env:RUSTFLAGS = $previousRustFlags
    Pop-Location
}
