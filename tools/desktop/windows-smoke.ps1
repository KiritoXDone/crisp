#Requires -Version 5.1
<#
.SYNOPSIS
Exercise Crisp on a disposable Windows desktop using Win32 input injection.
.DESCRIPTION
Run in an unlocked VM with one display (at least 1024x768, 100% scale),
clipboard sharing disabled, no existing Crisp instance and no other input.
Use a Visual Studio Developer PowerShell with the C++ tools and Windows SDK,
or supply a prebuilt smoke.exe with -Driver to run offline.
The test replaces clipboard contents and uses the VM's default Crisp endpoint.
It checks setup, clipboard privacy, copy and reorder, settings, caption buttons,
dragging, resizing, capture, redaction, save retries, shutdown and restart.
Use -RecordGif for a separate recording test with pause, resume, discard
cancellation and an exact two-frame GIF comparison. The script retains a
fresh data directory, log and exported image under TEMP.
.EXAMPLE
.\tools\desktop\windows-smoke.ps1 -IsolatedDesktop -Exe .\target\release\crisp.exe
.EXAMPLE
.\windows-smoke.ps1 -IsolatedDesktop -Exe .\crisp.exe -Driver .\smoke.exe
.EXAMPLE
.\windows-smoke.ps1 -IsolatedDesktop -Exe .\crisp.exe -Driver .\smoke.exe -RecordGif
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$Driver,
    [switch]$IsolatedDesktop,
    [switch]$RecordGif
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (!$IsolatedDesktop -or [Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'Use -IsolatedDesktop only inside a disposable interactive Windows VM.'
}
if (![Environment]::UserInteractive -or (Get-Process -Name crisp -ErrorAction SilentlyContinue)) {
    throw 'An interactive desktop without other Crisp instances is required.'
}
$app = (Get-Item -LiteralPath $Exe -ErrorAction Stop).FullName
if ($Driver) {
    $driverPath = (Get-Item -LiteralPath $Driver -ErrorAction Stop).FullName
} else {
    $compiler = Get-Command cl.exe -CommandType Application -ErrorAction Stop |
        Select-Object -First 1 -ExpandProperty Source
}
$dir = Join-Path ([IO.Path]::GetTempPath()) "crisp-smoke-$([guid]::NewGuid())"
$null = New-Item -ItemType Directory -Path $dir
if (!$Driver) { $driverPath = Join-Path $dir 'smoke.exe' }
$run = Join-Path $dir 'run'
$log = Join-Path $dir 'smoke.log'
Write-Host "Saving test artifacts in $dir"

Push-Location -LiteralPath $dir
try {
    "OS $([Environment]::OSVersion.VersionString), PowerShell $($PSVersionTable.PSVersion)" |
        Tee-Object -FilePath $log
    "Crisp SHA256 $((Get-FileHash -Algorithm SHA256 -LiteralPath $app).Hash)" |
        Tee-Object -FilePath $log -Append
    if (!$Driver) {
        & $compiler /nologo /std:c++17 /utf-8 /EHsc /W4 /MT /Fe:smoke.exe "$PSScriptRoot\windows-smoke.cpp" user32.lib gdi32.lib ole32.lib windowscodecs.lib
        if ($LASTEXITCODE) { throw "Driver build failed ($LASTEXITCODE)" }
    }
    "Driver SHA256 $((Get-FileHash -Algorithm SHA256 -LiteralPath $driverPath).Hash)" |
        Tee-Object -FilePath $log -Append
    $driverArgs = @('--isolated-desktop', $app, $run)
    if ($RecordGif) { $driverArgs += '--record-gif' }
    & $driverPath @driverArgs 2>&1 | Tee-Object -FilePath $log -Append
    if ($LASTEXITCODE) { throw "Desktop test failed ($LASTEXITCODE)" }

    Add-Type -AssemblyName System.Drawing
    if ($RecordGif) {
        $files = @(Get-ChildItem -LiteralPath (Join-Path $run 'data\recordings') -File -Filter '*.gif')
        if ($files.Count -ne 1) { throw "Expected one GIF, got $($files.Count)" }
        $path = $files[0].FullName
        $format = [Drawing.Imaging.ImageFormat]::Gif
        $width = 320
        $height = 180
        $frames = 2
    } else {
        $path = Join-Path $run 'selected region.png'
        $format = [Drawing.Imaging.ImageFormat]::Png
        $width = 512
        $height = 288
        $frames = 1
    }
    $image = [Drawing.Bitmap]::new($path)
    try {
        if ($image.RawFormat.Guid -ne $format.Guid -or
            $image.Width -ne $width -or $image.Height -ne $height) {
            throw "Expected ${width}x${height} $format, got $($image.Width)x$($image.Height) $($image.RawFormat)"
        }
        $time = [Drawing.Imaging.FrameDimension]::Time
        if ($RecordGif -and $image.GetFrameCount($time) -ne $frames) { throw 'Expected two GIF frames' }
        $black = [Drawing.Color]::Black.ToArgb()
        $white = [Drawing.Color]::White.ToArgb()
        $custom = [Drawing.Color]::FromArgb(255, 26, 123, 206).ToArgb()
        for ($i = 0; $i -lt $frames; $i++) {
            if ($RecordGif) { $null = $image.SelectActiveFrame($time, $i) }
            for ($y = 0; $y -lt $height; $y++) {
                for ($x = 0; $x -lt $width; $x++) {
                    $inside = $x -ge 320 -and $x -le 415 -and $y -ge 80 -and $y -le 143
                    $dark = if ($RecordGif) { $i -eq 1 } else { $x -lt 256 -or $inside }
                    $colored = !$RecordGif -and $x -ge 64 -and $x -lt 160 -and $y -ge 80 -and $y -lt 144
                    $expected = if ($colored) { $custom } elseif ($dark) { $black } else { $white }
                    $actual = $image.GetPixel($x, $y).ToArgb()
                    if ($actual -ne $expected) {
                        throw "Frame $i pixel ($x,$y) expected ARGB $expected, got $actual"
                    }
                }
            }
        }
        "PASS all $($width * $height * $frames) $format pixels match, including alpha" |
            Tee-Object -FilePath $log -Append
    } finally {
        $image.Dispose()
    }
    "$format SHA256 $((Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash)" |
        Tee-Object -FilePath $log -Append
} finally {
    Pop-Location
    if (!$Driver) {
        Remove-Item -LiteralPath $driverPath, (Join-Path $dir 'windows-smoke.obj') -ErrorAction SilentlyContinue
    }
}
