<#
.SYNOPSIS
    Regenerates the documentation screenshots (docs/images/overview.png, processes.png, gpu.png,
    sensors.png, events.png, options.png, process-detail.png) from the fixed data of the interface
    tests.

.DESCRIPTION
    1. Runs the ignored test `capturas_da_documentacao`, which draws each tab on a test terminal
       and writes the HTML (Cascadia Mono, default theme colors) to a temporary folder. Graphs
       and bars are encoded by the Sixel renderer (the default in the portable Windows Terminal)
       and decoded to BMP images laid over the cells; modal screens keep braille, as in the app.
    2. Opens each HTML in headless Chrome (or Edge) at 2x DPI and saves the PNG in docs/images.

    Run at each release, after the version bump (the title bar and the footer show the version).
    Shows nothing of the machine: the data are the test fixtures.

.PARAMETER Browser
    Path of the browser. Default: Chrome, otherwise Edge.
#>
#Requires -Version 7.0
[CmdletBinding()]
param(
    [string]$Browser
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root 'docs\images'
$work = Join-Path ([System.IO.Path]::GetTempPath()) "wintop-shots-$PID"
$profileDir = Join-Path $work 'browser-profile'
New-Item -ItemType Directory -Force $work | Out-Null

if (-not $Browser) {
    $candidates = @(
        "$env:ProgramFiles\Google\Chrome\Application\chrome.exe",
        "${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe"
    )
    $Browser = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $Browser -or -not (Test-Path $Browser)) {
    throw 'Chrome or Edge not found (use -Browser).'
}
if (-not (Test-Path "$env:WINDIR\Fonts\CascadiaMono.ttf")) {
    Write-Warning 'Cascadia Mono is not installed: the screenshots will use another monospaced font.'
}

Push-Location $root
try {
    $env:WINTOP_SHOTS_DIR = $work
    # NO_COLOR would make the interface monochrome (inverted selection) in the screenshots.
    $noColor = $env:NO_COLOR
    Remove-Item Env:NO_COLOR -ErrorAction SilentlyContinue
    cargo test --locked --lib -- --ignored capturas_da_documentacao --test-threads=1 | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'the capturas_da_documentacao test failed' }
} finally {
    Remove-Item Env:WINTOP_SHOTS_DIR -ErrorAction SilentlyContinue
    if ($noColor) { $env:NO_COLOR = $noColor }
    Pop-Location
}

foreach ($name in 'overview', 'processes', 'gpu', 'sensors', 'events', 'options', 'process-detail') {
    $html = Join-Path $work "$name.html"
    $size = (Get-Content (Join-Path $work "$name.size") -Raw).Trim()
    $png = Join-Path $out "$name.png"
    $url = ([System.Uri]$html).AbsoluteUri
    # The old PNG is deleted first, so a failed capture does not pass for the old one. One
    # profile per capture (the browser would hand the call to a still-open instance of the same
    # profile).
    Remove-Item $png -ErrorAction SilentlyContinue
    $browserArgs = @(
        '--headless=new', '--disable-gpu', '--hide-scrollbars', '--force-device-scale-factor=2',
        "--user-data-dir=$profileDir-$name", "--window-size=$size", "--screenshot=$png", $url
    )
    Start-Process -FilePath $Browser -ArgumentList $browserArgs -Wait -WindowStyle Hidden
    if (-not (Test-Path $png)) { throw "screenshot not generated: $png" }
    Write-Host "$name.png ($size CSS px, 2x)"
}

Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
