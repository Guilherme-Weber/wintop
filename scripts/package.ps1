<#
.SYNOPSIS
    Builds the wintop distribution package (zip + SHA-256), the same on the machine and in CI.

.DESCRIPTION
    Builds in release (unless -NoBuild), checks the PawnIO modules against the SHA-256 documented
    in modules/README.md and builds dist\wintop-<version>-windows-x64.zip with:
      wintop.exe, modules\ (LGPL binaries, license, README and source code), LICENSE, README.md,
      README.pt-BR.md, CHANGELOG.md, CHANGELOG.pt-BR.md, SECURITY.md and THIRD-PARTY-NOTICES.txt
      (cargo-about).
    The exe is built without the user folder in its paths and the zip is deterministic (the same
    exe gives the same zip). -RequireNotes (a release) fails if either CHANGELOG lacks the
    version's section.
    Next to the zip, wintop-<version>-windows-x64.zip.sha256 (sha256sum format).
    Then the installer wintop-<version>-setup.exe (Inno Setup 6, installer\wintop.iss) with its
    .sha256; -NoSetup skips it (without Inno Setup installed, the script fails).
    dist\notes.md: the version's section of CHANGELOG.md, with a link to CHANGELOG.pt-BR.md.

.EXAMPLE
    .\scripts\package.ps1
    .\scripts\package.ps1 -NoBuild
#>
#Requires -Version 7.0
# Windows PowerShell 5.1 reads the .ps1 and writes notes.md as ANSI: non-ASCII text breaks.
[CmdletBinding()]
param(
    [switch]$NoBuild,
    [switch]$RequireNotes,
    [switch]$NoSetup
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' |
    Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $version) { throw 'version not found in Cargo.toml' }

# Dependency paths (panic messages) without the user's or the runner's folder: `--config` adds
# to the rustflags in .cargo/config.toml (crt-static) without replacing them.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
if (-not $NoBuild) {
    cargo build --release --locked --config "target.x86_64-pc-windows-msvc.rustflags=['--remap-path-prefix=$cargoHome=cargo']"
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
}
$exe = Join-Path $root 'target\release\wintop.exe'
if (-not (Test-Path $exe)) { throw "not found: $exe" }
$text = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exe))
if ($text.Contains($cargoHome)) { throw "the exe holds the path $cargoHome (built without the remapping?)" }
if ($text -match '(?i)vcruntime140\.dll') { throw 'the exe depends on vcruntime140.dll (no crt-static?)' }
# --version needs no elevation: without this, the manifest would ask for UAC (regular terminal).
$env:__COMPAT_LAYER = 'RunAsInvoker'
try { $reported = & $exe --version } finally { Remove-Item Env:__COMPAT_LAYER }
if ($reported -ne "wintop $version") { throw "the executable says '$reported', Cargo.toml says $version" }

# The shipped modules must be the documented ones (official signed binaries, unmodified).
foreach ($mod in 'AMDFamily17.bin', 'IntelMSR.bin') {
    $doc = Select-String -Path modules\README.md -Pattern ('SHA-256 de `' + [regex]::Escape($mod) + '`: `([0-9a-f]{64})`')
    if (-not $doc) { throw "modules\README.md has no SHA-256 for $mod" }
    $expected = $doc.Matches[0].Groups[1].Value
    $actual = (Get-FileHash (Join-Path modules $mod) -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) { throw "$mod has SHA-256 $actual (documented: $expected)" }
}

$name = "wintop-$version-windows-x64"
$dist = Join-Path $root 'dist'
$stage = Join-Path $dist $name
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force $stage | Out-Null

Copy-Item $exe $stage
Copy-Item modules (Join-Path $stage 'modules') -Recurse
Copy-Item LICENSE, README.md, README.pt-BR.md, CHANGELOG.md, CHANGELOG.pt-BR.md, SECURITY.md $stage
# License notices of the crates linked into the exe (MIT/Apache require them in a binary
# distribution). Offline, and failing on an unrecognized license (about.toml).
# Its `cargo metadata` needs every crate of Cargo.lock downloaded (not only the compiled ones).
cargo fetch --locked
if ($LASTEXITCODE -ne 0) { throw 'cargo fetch failed' }
cargo about generate --frozen --fail about.hbs -o (Join-Path $stage 'THIRD-PARTY-NOTICES.txt')
if ($LASTEXITCODE -ne 0) { throw 'cargo about failed (install: cargo install cargo-about --locked --features cli)' }

$zip = Join-Path $dist "$name.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
# Deterministic zip: entries in a fixed order, forward slashes and the commit date on all of them
# (the same exe gives the same zip, on the machine or in CI).
$stamp = [DateTimeOffset]::FromUnixTimeSeconds([long](git log -1 --format=%ct))
Add-Type -AssemblyName System.IO.Compression
$fs = [IO.File]::Open($zip, [IO.FileMode]::CreateNew)
try {
    $archive = [IO.Compression.ZipArchive]::new($fs, [IO.Compression.ZipArchiveMode]::Create)
    # Ordinal order (byte by byte): independent of the machine's culture (Sort-Object -Culture
    # does not take the invariant one).
    $files = [IO.FileInfo[]](Get-ChildItem $stage -Recurse -File)
    $keys = [string[]]($files | ForEach-Object { $_.FullName.Substring($stage.Length + 1).Replace('\', '/') })
    [Array]::Sort($keys, $files, [StringComparer]::Ordinal)
    foreach ($f in $files) {
        $rel = "$name/" + $f.FullName.Substring($stage.Length + 1).Replace('\', '/')
        $entry = $archive.CreateEntry($rel, [IO.Compression.CompressionLevel]::Optimal)
        $entry.LastWriteTime = $stamp
        $out = $entry.Open()
        try {
            $in = [IO.File]::OpenRead($f.FullName)
            try { $in.CopyTo($out) } finally { $in.Dispose() }
        } finally { $out.Dispose() }
    }
    $archive.Dispose()
} finally { $fs.Dispose() }
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLowerInvariant()
# sha256sum format (LF, no BOM): `sha256sum -c` checks it directly.
[IO.File]::WriteAllText("$zip.sha256", "$hash  $name.zip`n")

# Installer (Inno Setup): extracts the package to a temporary folder and runs `--install`.
$setup = Join-Path $dist "wintop-$version-setup.exe"
if (-not $NoSetup) {
    $iscc = @(
        (Get-Command ISCC.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source),
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe')
    ) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
    if (-not $iscc) { throw 'Inno Setup 6 not found (winget install JRSoftware.InnoSetup), or use -NoSetup' }
    if (Test-Path $setup) { Remove-Item $setup -Force }
    & $iscc /Q "/DAppVersion=$version" "/DPayload=$stage" installer\wintop.iss
    if ($LASTEXITCODE -ne 0) { throw 'ISCC failed' }
    $setupHash = (Get-FileHash $setup -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$setup.sha256", "$setupHash  wintop-$version-setup.exe`n")
    Write-Host "installer: $setup"
}

# Release notes: the "## [<version>]" section of CHANGELOG.md. CHANGELOG.pt-BR.md must have the
# same section, so the Portuguese history never falls behind (without both, no notes: the
# release workflow fails on purpose, so a version never ships without what changed).
function Get-ChangelogSection([string]$File) {
    [regex]::Match(
        (Get-Content (Join-Path $root $File) -Raw),
        "(?ms)^## \[$([regex]::Escape($version))\][^\n]*\n(.*?)(?=^## \[|\z)"
    )
}
$notes = Join-Path $dist 'notes.md'
if (Test-Path $notes) { Remove-Item $notes -Force }
$section = Get-ChangelogSection 'CHANGELOG.md'
$missing = @(
    if (-not $section.Success) { 'CHANGELOG.md' }
    if (-not (Get-ChangelogSection 'CHANGELOG.pt-BR.md').Success) { 'CHANGELOG.pt-BR.md' }
)
if (-not $missing) {
    $verify = @"

Notas em português: [CHANGELOG.pt-BR.md](https://github.com/Guilherme-Weber/wintop/blob/v$version/CHANGELOG.pt-BR.md).

## Install and verify

Simplest: run ``wintop-$version-setup.exe``. The wizard installs to ``C:\Program Files\wintop``
with the no-UAC Start menu shortcut, installs PawnIO (CPU temperature) when it is missing and
offers RTSS; uninstall from "Installed apps".

Without the installer: extract the zip and run ``.\wintop.exe`` (it asks whether to install or
run portable), or ``.\wintop.exe --install`` in a terminal run as administrator. Requirements
are in the README.

The executable has no Authenticode signature: Windows may show the SmartScreen warning
("More info" > "Run anyway") and UAC shows an unknown publisher. Check the download first:

``````powershell
(Get-FileHash $name.zip -Algorithm SHA256).Hash   # same as $name.zip.sha256
gh attestation verify $name.zip -R Guilherme-Weber/wintop
gh attestation verify wintop-$version-setup.exe -R Guilherme-Weber/wintop
``````
"@
    [IO.File]::WriteAllText($notes, $section.Groups[1].Value.Trim() + "`n" + $verify)
    Write-Host "notes: $notes"
} elseif ($RequireNotes) {
    throw "No [$version] section in: $($missing -join ', ') (rename [Unreleased] / [Não lançado] to [$version] - <date>)"
} else {
    Write-Warning "No [$version] section in: $($missing -join ', '): no release notes"
}

Write-Host "package: $zip"
Write-Host "sha256: $hash"
Get-ChildItem $stage -Recurse -File | ForEach-Object {
    '  {0} ({1:n0} bytes)' -f $_.FullName.Substring($stage.Length + 1), $_.Length
}
