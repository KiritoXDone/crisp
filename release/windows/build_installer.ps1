#Requires -Version 7.0
param(
    [string]$FromZip
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Find-Iscc {
    $cmd = Get-Command iscc.exe -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1 -ExpandProperty Source
    if ($cmd) { return $cmd }
    foreach ($root in @(${env:ProgramFiles(x86)}, $env:ProgramFiles, "$env:LOCALAPPDATA\Programs")) {
        if (!$root) { continue }
        $candidate = Join-Path $root 'Inno Setup 6\ISCC.exe'
        if (Test-Path -LiteralPath $candidate) { return $candidate }
    }
    throw 'Install Inno Setup 6 (ISCC.exe) to build the Windows installer.'
}

Push-Location -LiteralPath "$PSScriptRoot/../.."
try {
    $iscc = Find-Iscc
    $isccVer = [version](Get-Item -LiteralPath $iscc).VersionInfo.FileVersionRaw

    if (!$FromZip) {
        $FromZip = (& pwsh -NoProfile -File "$PSScriptRoot/build_zip.ps1" | Select-Object -Last 1).Trim()
        if ($LASTEXITCODE -ne 0) { throw "build_zip.ps1 failed ($LASTEXITCODE)" }
    }
    $zipPath = (Resolve-Path -LiteralPath $FromZip).Path
    if ($zipPath -match 'crisp-windows-(x86_64|arm64)\.zip$') {
        $arch = $Matches[1]
    } else {
        throw "Could not infer architecture from ZIP filename '$zipPath'."
    }

    $cargoText = Get-Content -LiteralPath 'Cargo.toml' -Raw
    if ($cargoText -notmatch '(?ms)^\[workspace\.package\][^\[]*?^\s*version\s*=\s*"([^"]+)"') {
        throw 'Failed to read workspace.package.version from Cargo.toml.'
    }
    $version = $Matches[1]

    $x64Spec = if ($isccVer -ge [version]'6.3.0.0') { 'x64compatible' } else { 'x64' }
    if ($arch -eq 'arm64') {
        $archAllowed = 'arm64'
        $arch64BitMode = 'arm64'
    } else {
        $archAllowed = $x64Spec
        $arch64BitMode = $x64Spec
    }

    $out = [IO.Directory]::CreateDirectory("$PWD/target/release").FullName
    $stage = [IO.Directory]::CreateDirectory("$out/.installer-$([guid]::NewGuid())").FullName
    try {
        Expand-Archive -LiteralPath $zipPath -DestinationPath $stage
        $exe = Join-Path $stage 'crisp.exe'
        $bytes = (Get-Item -LiteralPath $exe).Length
        if ($bytes -eq 0 -or $bytes -gt 8388608) {
            throw "Invalid crisp.exe size inside archive: $bytes bytes"
        }

        $baseName = "Crisp-Setup-$arch"
        & $iscc `
            "/DMyAppVersion=$version" `
            "/DMyAppArch=$arch" `
            "/DMyArchAllowed=$archAllowed" `
            "/DMyArch64BitMode=$arch64BitMode" `
            "/DMySourceDir=$stage" `
            "/DMyOutputDir=$out" `
            "/DMyOutputBaseFilename=$baseName" `
            (Join-Path $PSScriptRoot 'crisp.iss') | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "ISCC.exe failed ($LASTEXITCODE)" }

        $installer = Join-Path $out "$baseName.exe"
        $installerBytes = (Get-Item -LiteralPath $installer).Length
        Write-Host "$installer is $installerBytes bytes"
        Write-Output $installer
    } finally {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
} finally {
    Pop-Location
}
