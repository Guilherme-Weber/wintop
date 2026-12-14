<#
.SYNOPSIS
    Builds the wintop distribution package (zip + SHA-256), the same on the machine and in CI.

.DESCRIPTION
    Builds in release (unless -NoBuild), checks the PawnIO modules against the SHA-256 documented
    in modules/README.md, stages the pinned portable Windows Terminal (verified by SHA-256 and
    Microsoft Authenticode against src/terminal.rs) and builds dist\wintop-<version>-windows-x64.zip
    with:
      wintop.exe, modules\ (LGPL binaries, license, README and source code), terminal\ (trimmed
      portable Windows Terminal, .portable, VERSION and hardened settings.json), LICENSE,
      README.md, README.pt-BR.md, CHANGELOG.md, CHANGELOG.pt-BR.md, SECURITY.md and
      THIRD-PARTY-NOTICES.txt (cargo-about + Windows Terminal / Cascadia Mono notices).
    The exe is built without the user folder in its paths and the zip is deterministic (the same
    exe gives the same zip). -RequireNotes (a release) fails if either CHANGELOG lacks the
    version's section.
    Next to the zip, wintop-<version>-windows-x64.zip.sha256 (sha256sum format).
    Then the installer wintop-<version>-setup.exe (Inno Setup 7, installer\wintop.iss) with its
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
    [switch]$NoSetup,
    [string]$TerminalZip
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

# Portable Windows Terminal (ADR 0009): read pinned version, SHA-256, allowlist and locked-down
# settings directly from src/terminal.rs so packaging and Rust never drift.
$termRs = Get-Content (Join-Path $root 'src\terminal.rs') -Raw
function Get-RustConst([string]$Name) {
    $m = [regex]::Match($termRs, "const\s+$([regex]::Escape($Name)):\s*&str\s*=\s*`"([^`"]+)`";")
    if (-not $m.Success) { throw "src/terminal.rs has no const $Name" }
    $m.Groups[1].Value
}
function Get-RustStrArray([string]$Name) {
    $m = [regex]::Match($termRs, "(?s)const\s+$([regex]::Escape($Name)):\s*&\[&str\]\s*=\s*&\[(.*?)\];")
    if (-not $m.Success) { throw "src/terminal.rs has no array $Name" }
    @([regex]::Matches($m.Groups[1].Value, '"([^"]+)"') | ForEach-Object { $_.Groups[1].Value })
}

$wtVersion = Get-RustConst 'WT_VERSION'
$wtSha256 = Get-RustConst 'WT_ZIP_SHA256'
$wtProfileGuid = Get-RustConst 'WT_PROFILE_GUID'
$wtAllowlist = Get-RustStrArray 'WT_ZIP_ALLOWLIST'
$wtDisabledKeys = Get-RustStrArray 'DISABLED_KEYS'
$wtDisabledSources = Get-RustStrArray 'DISABLED_PROFILE_SOURCES'
$wtHiddenProfiles = Get-RustStrArray 'HIDDEN_BUILTIN_PROFILES'

$wtZipName = "Microsoft.WindowsTerminal_${wtVersion}_x64.zip"
$wtUrl = "https://github.com/microsoft/terminal/releases/download/v$wtVersion/$wtZipName"
if (-not $TerminalZip) {
    $wtCacheDir = Join-Path $root 'target\wt-cache'
    New-Item -ItemType Directory -Force $wtCacheDir | Out-Null
    $TerminalZip = Join-Path $wtCacheDir $wtZipName
    if (-not (Test-Path $TerminalZip)) {
        Write-Host "downloading Windows Terminal $wtVersion..."
        Invoke-WebRequest -Uri $wtUrl -OutFile $TerminalZip
    }
}
if (-not (Test-Path $TerminalZip)) { throw "Windows Terminal ZIP not found: $TerminalZip" }
$wtActualHash = (Get-FileHash $TerminalZip -Algorithm SHA256).Hash.ToLowerInvariant()
if ($wtActualHash -ne $wtSha256) {
    throw "$wtZipName has SHA-256 $wtActualHash (expected $wtSha256)"
}

$wtTmp = Join-Path $dist "wt-extract-$PID"
if (Test-Path $wtTmp) { Remove-Item $wtTmp -Recurse -Force }
try {
    Expand-Archive -Path $TerminalZip -DestinationPath $wtTmp -Force
    $wtRoot = (Get-ChildItem $wtTmp -Directory | Select-Object -First 1).FullName
    if (-not $wtRoot) { throw "$wtZipName did not contain a root folder" }

    $termStage = Join-Path $stage 'terminal'
    New-Item -ItemType Directory -Force $termStage | Out-Null
    foreach ($rel in $wtAllowlist) {
        $srcFile = Join-Path $wtRoot ($rel.Replace('/', '\'))
        if (-not (Test-Path -LiteralPath $srcFile -PathType Leaf)) {
            throw "missing allowlisted file in ${wtZipName}: $rel"
        }
        if ($srcFile -match '\.(exe|dll)$') {
            $sig = Get-AuthenticodeSignature -LiteralPath $srcFile
            if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notlike '*CN=Microsoft Corporation*') {
                throw "Authenticode check failed for ${rel}: status=$($sig.Status) subject=$($sig.SignerCertificate.Subject)"
            }
        }
        $dstFile = Join-Path $termStage ($rel.Replace('/', '\'))
        New-Item -ItemType Directory -Force (Split-Path -Parent $dstFile) | Out-Null
        Copy-Item -LiteralPath $srcFile -Destination $dstFile
    }

    $utf8NoBom = [Text.UTF8Encoding]::new($false)
    [IO.File]::WriteAllText((Join-Path $termStage '.portable'), '', $utf8NoBom)
    [IO.File]::WriteAllText((Join-Path $termStage 'VERSION'), "$wtVersion`n", $utf8NoBom)

    $termSettingsDir = Join-Path $termStage 'settings'
    New-Item -ItemType Directory -Force $termSettingsDir | Out-Null
    $sourcesJson = ($wtDisabledSources | ForEach-Object { "    `"$_`"" }) -join ",`n"
    $hiddenJson = ($wtHiddenProfiles | ForEach-Object { "      { `"guid`": `"$_`", `"hidden`": true }" }) -join ",`n"
    $keysJson = ($wtDisabledKeys | ForEach-Object { "    { `"keys`": `"$_`", `"id`": null }" }) -join ",`n"
    $portableSettings = @"
{
  "`$schema": "https://aka.ms/terminal-profiles-schema",
  "defaultProfile": "$wtProfileGuid",
  "showTabsInTitlebar": false,
  "alwaysShowTabs": false,
  "showTabsFullscreen": false,
  "showTerminalTitleInTitlebar": true,
  "disableAnimations": true,
  "warning.confirmCloseAllTabs": false,
  "experimental.detectURLs": false,
  "experimental.rightClickContextMenu": false,
  "launchMode": "default",
  "initialCols": 120,
  "initialRows": 30,
  "newTabMenu": [],
  "disabledProfileSources": [
$sourcesJson
  ],
  "profiles": {
    "defaults": {
      "hidden": true,
      "historySize": 0,
      "closeOnExit": "always",
      "font": {
        "face": "Cascadia Mono",
        "size": 10
      },
      "padding": "0",
      "suppressApplicationTitle": true
    },
    "list": [
      {
        "guid": "$wtProfileGuid",
        "name": "wintop",
        "commandline": "..\\wintop.exe",
        "hidden": false
      },
$hiddenJson
    ]
  },
  "actions": [],
  "keybindings": [
$keysJson
  ]
}
"@
    $portableSettings = $portableSettings.Replace("`r`n", "`n") + "`n"
    [IO.File]::WriteAllText((Join-Path $termSettingsDir 'settings.json'), $portableSettings, $utf8NoBom)
} finally {
    if (Test-Path $wtTmp) { Remove-Item $wtTmp -Recurse -Force }
}

# License notices of the crates linked into the exe (MIT/Apache require them in a binary
# distribution). Offline, and failing on an unrecognized license (about.toml).
# Its `cargo metadata` needs every crate of Cargo.lock downloaded (not only the compiled ones).
cargo fetch --locked
if ($LASTEXITCODE -ne 0) { throw 'cargo fetch failed' }
$noticesPath = Join-Path $stage 'THIRD-PARTY-NOTICES.txt'
cargo about generate --frozen --fail about.hbs -o $noticesPath
if ($LASTEXITCODE -ne 0) { throw 'cargo about failed (install: cargo install cargo-about --locked --features cli)' }
$wtNotices = @"

--------------------------------------------------------------------------------
Bundled Portable Terminal: Windows Terminal $wtVersion (MIT) + Cascadia Mono (SIL OFL 1.1)

terminal\ ships an unmodified subset of the official Microsoft Windows Terminal
$wtVersion release (https://github.com/microsoft/terminal, MIT License, Copyright (c)
Microsoft Corporation) and the Cascadia Mono font family (SIL Open Font License 1.1,
https://github.com/microsoft/cascadia-code, Copyright (c) Microsoft Corporation).

Full third-party notices for Windows Terminal are included in terminal\NOTICE.html.
"@.Replace("`r`n", "`n")
$existingNotices = [IO.File]::ReadAllText($noticesPath).Replace("`r`n", "`n")
[IO.File]::WriteAllText($noticesPath, $existingNotices + $wtNotices, [Text.UTF8Encoding]::new($false))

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
    # installer\wintop.iss uses SetupArchitecture, which only Inno Setup 7 compiles. Runner images
    # can put an Inno Setup 6 ISCC on PATH (a Chocolatey shim), so the Inno Setup 7 folders come
    # first and every candidate must report a 7.x engine through `--version` (new in 7).
    $candidates = @(
        (Join-Path $env:ProgramFiles 'Inno Setup 7\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 7\ISCC.exe'),
        (Get-Command ISCC.exe -All -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source)
    ) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -Unique
    $iscc = $null
    foreach ($c in $candidates) {
        $isccVersion = "$(& $c --version 2>$null | Select-Object -First 1)".Trim()
        if ($isccVersion -match '^7\.\d+\.\d+') { $iscc = $c; break }
        Write-Host "skipping $c (--version: '$isccVersion')"
    }
    if (-not $iscc) { throw 'Inno Setup 7 not found (pwsh -File scripts/ensure-inno.ps1), or use -NoSetup' }
    Write-Host "ISCC: $iscc ($isccVersion)"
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
