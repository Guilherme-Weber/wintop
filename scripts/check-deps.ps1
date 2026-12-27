<#
.SYNOPSIS
    Pre-release supply-chain and dependency freshness check for wintop.

.DESCRIPTION
    Read-only audit intended to run before every release (never modifies Cargo.lock or pinned
    versions). Checks:
      1. `cargo audit` (strict, honoring `.cargo/audit.toml`);
      2. `cargo update --dry-run` (eligible crate updates outside the 7-day cooldown);
      3. Pinned Rust toolchain (`rust-toolchain.toml`) against latest stable, same cooldown;
      4. Pinned third-party binaries and CI tools (`src/terminal.rs`, `installer/wintop.iss`,
         `modules/README.md`, `scripts/ensure-inno.ps1`, `.github/workflows/*.yml`) against
         upstream GitHub releases, flagging releases younger than `-CooldownDays` (default 7)
         separately from eligible updates.

    Exits 1 if `cargo audit` fails, or if `-Strict` is passed and any eligible update is pending.

.EXAMPLE
    pwsh -File scripts/check-deps.ps1
    pwsh -File scripts/check-deps.ps1 -Strict
#>
#Requires -Version 7.0
[CmdletBinding()]
param(
    [int]$CooldownDays = 7,
    [switch]$Strict
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$cutoff = (Get-Date).ToUniversalTime().AddDays(-$CooldownDays)
$eligibleUpdates = [System.Collections.Generic.List[string]]::new()

function Read-Pin([string]$RelPath, [string]$Pattern) {
    $text = Get-Content -Raw (Join-Path $root $RelPath)
    $m = [regex]::Match($text, $Pattern)
    if (-not $m.Success) { throw "could not parse pinned version from $RelPath" }
    $m.Groups[1].Value.Trim()
}

function Get-LatestStableRelease([string]$Repo, [string]$TagFilter = '') {
    $json = gh release list --repo $Repo --exclude-drafts --exclude-pre-releases --limit 15 --json tagName,publishedAt 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $json) { return $null }
    $items = $json | ConvertFrom-Json
    if ($TagFilter) {
        $items = $items | Where-Object { $_.tagName -match $TagFilter }
    }
    $items | Select-Object -First 1
}

function Normalize-Version([string]$Tag) {
    $t = $Tag.Trim()
    if ($t -match '^is-(\d+)_(\d+)_(\d+)(?:_(\d+))?$') {
        if ($Matches[4]) { return "$($Matches[1]).$($Matches[2]).$($Matches[3]).$($Matches[4])" }
        return "$($Matches[1]).$($Matches[2]).$($Matches[3])"
    }
    $t -replace '^v', ''
}

$rows = [System.Collections.Generic.List[object]]::new()

function Add-Check([string]$Name, [string]$Pinned, [string]$Latest, [object]$Published, [string]$Note = '') {
    if (-not $Latest) {
        $rows.Add([pscustomobject]@{ Component = $Name; Pinned = $Pinned; Latest = 'lookup failed'; Status = 'WARN'; Note = $Note })
        return
    }
    if ($Pinned -eq $Latest) {
        $rows.Add([pscustomobject]@{ Component = $Name; Pinned = $Pinned; Latest = $Latest; Status = 'OK'; Note = $Note })
        return
    }
    if ($Published -is [datetime]) {
        $pubUtc = $Published.ToUniversalTime()
        if ($pubUtc -gt $cutoff) {
            $ageDays = [math]::Floor(((Get-Date).ToUniversalTime() - $pubUtc).TotalDays)
            $rows.Add([pscustomobject]@{ Component = $Name; Pinned = $Pinned; Latest = $Latest; Status = "COOLDOWN (${ageDays}d)"; Note = $Note })
            return
        }
    }
    $eligibleUpdates.Add("$Name ($Pinned -> $Latest)")
    $rows.Add([pscustomobject]@{ Component = $Name; Pinned = $Pinned; Latest = $Latest; Status = 'UPDATE'; Note = $Note })
}

Write-Host '=== 1. Cargo audit ==='
Push-Location $root
try {
    cargo audit
    if ($LASTEXITCODE -ne 0) { throw 'cargo audit failed' }
} finally { Pop-Location }

Write-Host "`n=== 2. Cargo lockfile (respecting .cargo/config.toml cooldown) ==="
Push-Location $root
try {
    $dry = cargo update --dry-run 2>&1
    $dry | ForEach-Object { Write-Host $_ }
    $updating = @($dry | Where-Object { $_ -match '^\s+Updating\s+\S+\s+v' })
    if ($updating.Count -gt 0) {
        $eligibleUpdates.Add("Cargo.lock ($($updating.Count) eligible package(s); update per-package with cargo update -p <crate>)")
    }
} finally { Pop-Location }

Write-Host "`n=== 3. Pinned toolchain, third-party binaries, and CI tools ==="
$rustPinned = Read-Pin 'rust-toolchain.toml' 'channel\s*=\s*"([^"]+)"'
$rustLatest = $null
$rustDate = $null
try {
    $resp = Invoke-WebRequest 'https://static.rust-lang.org/dist/channel-rust-stable.toml' -UseBasicParsing
    $manifest = if ($resp.Content -is [byte[]]) { [Text.Encoding]::UTF8.GetString($resp.Content) } else { [string]$resp.Content }
    $rm = [regex]::Match($manifest, '(?ms)^\[pkg\.rustc\]\s+version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)')
    if ($rm.Success) { $rustLatest = $rm.Groups[1].Value }
    $dm = [regex]::Match($manifest, '(?m)^date\s*=\s*"(\d{4}-\d{2}-\d{2})"')
    if ($dm.Success) { $rustDate = [datetime]::ParseExact($dm.Groups[1].Value, 'yyyy-MM-dd', [cultureinfo]::InvariantCulture) }
} catch { }
Add-Check 'Rust toolchain' $rustPinned $rustLatest $rustDate 'bump with rust-version in Cargo.toml'

$wtPinned = Read-Pin 'src/terminal.rs' 'pub const WT_VERSION:\s*&str\s*=\s*"([^"]+)"'
$wtRel = Get-LatestStableRelease 'microsoft/terminal' '^v\d+\.\d+'
Add-Check 'Windows Terminal' $wtPinned ($wtRel ? (Normalize-Version $wtRel.tagName) : $null) ($wtRel ? [datetime]$wtRel.publishedAt : $null) 'ADR 0009 audit required before bump'

$pawnSetupPinned = Read-Pin 'installer/wintop.iss' '#define\s+PawnIOVersion\s+"([^"]+)"'
$pawnSetupRel = Get-LatestStableRelease 'namazso/PawnIO.Setup'
Add-Check 'PawnIO.Setup' $pawnSetupPinned ($pawnSetupRel ? (Normalize-Version $pawnSetupRel.tagName) : $null) ($pawnSetupRel ? [datetime]$pawnSetupRel.publishedAt : $null) 'verify SHA-256 in installer/wintop.iss'

$pawnModPinned = Read-Pin 'modules/README.md' 'release\s+([0-9]+\.[0-9]+\.[0-9]+)'
$pawnModRel = Get-LatestStableRelease 'namazso/PawnIO.Modules'
Add-Check 'PawnIO.Modules' $pawnModPinned ($pawnModRel ? (Normalize-Version $pawnModRel.tagName) : $null) ($pawnModRel ? [datetime]$pawnModRel.publishedAt : $null) 'keep LGPL source/ in sync'

$innoPinned = Read-Pin 'scripts/ensure-inno.ps1' '\$version\s*=\s*''([^'']+)'''
$innoRel = Get-LatestStableRelease 'jrsoftware/issrc' '^is-7_'
Add-Check 'Inno Setup 7' $innoPinned ($innoRel ? (Normalize-Version $innoRel.tagName) : $null) ($innoRel ? [datetime]$innoRel.publishedAt : $null) 'verify SHA-256 + CN=Pyrsys B.V.'

$llvmCovPinned = Read-Pin '.github/workflows/ci.yml' "CARGO_LLVM_COV_VERSION:\s*'([^']+)'"
$llvmCovRel = Get-LatestStableRelease 'taiki-e/cargo-llvm-cov'
Add-Check 'cargo-llvm-cov' $llvmCovPinned ($llvmCovRel ? (Normalize-Version $llvmCovRel.tagName) : $null) ($llvmCovRel ? [datetime]$llvmCovRel.publishedAt : $null) 'CI coverage ZIP SHA-256'

$aboutPinned = Read-Pin '.github/workflows/ci.yml' 'cargo-about@([0-9]+\.[0-9]+\.[0-9]+)'
$aboutRel = Get-LatestStableRelease 'EmbarkStudios/cargo-about'
Add-Check 'cargo-about' $aboutPinned ($aboutRel ? (Normalize-Version $aboutRel.tagName) : $null) ($aboutRel ? [datetime]$aboutRel.publishedAt : $null) 'ci.yml + release.yml'

$auditPinned = Read-Pin '.github/workflows/ci.yml' 'cargo-audit@([0-9]+\.[0-9]+\.[0-9]+)'
$auditLatest = $null
$auditDate = $null
try {
    $cr = Invoke-RestMethod 'https://crates.io/api/v1/crates/cargo-audit' -Headers @{ 'User-Agent' = 'wintop-check-deps' }
    $auditLatest = $cr.crate.max_stable_version
    $av = $cr.versions | Where-Object { $_.num -eq $auditLatest } | Select-Object -First 1
    if ($av) { $auditDate = [datetime]$av.created_at }
} catch { }
Add-Check 'cargo-audit' $auditPinned $auditLatest $auditDate 'ci.yml'

$actionChecks = @(
    @{ Repo = 'actions/checkout'; File = '.github/workflows/ci.yml' }
    @{ Repo = 'Swatinem/rust-cache'; File = '.github/workflows/ci.yml' }
    @{ Repo = 'taiki-e/install-action'; File = '.github/workflows/ci.yml' }
    @{ Repo = 'actions/attest-build-provenance'; File = '.github/workflows/release.yml' }
    @{ Repo = 'actions/upload-artifact'; File = '.github/workflows/release.yml' }
    @{ Repo = 'actions/download-artifact'; File = '.github/workflows/release.yml' }
)
foreach ($a in $actionChecks) {
    $esc = [regex]::Escape($a.Repo)
    $pin = Read-Pin $a.File "$esc@[0-9a-f]{40}\s+#\s*v?([0-9]+\.[0-9]+\.[0-9]+)"
    $rel = Get-LatestStableRelease $a.Repo
    Add-Check $a.Repo $pin ($rel ? (Normalize-Version $rel.tagName) : $null) ($rel ? [datetime]$rel.publishedAt : $null) 'SHA-pinned action'
}

$rows | Format-Table -AutoSize

if ($wtRel -and $wtPinned -ne (Normalize-Version $wtRel.tagName)) {
    Write-Host "`nWindows Terminal update checklist (ADR 0009):" -ForegroundColor Yellow
    Write-Host '  1. Verify SHA-256 and CN=Microsoft Corporation Authenticode on every allowlisted binary.'
    Write-Host '  2. Diff defaults.json against DISABLED_KEYS in src/terminal.rs for new escape bindings.'
    Write-Host '  3. Confirm Settings.Editor.dll exclusion and 0x1000 Settings system-menu removal.'
    Write-Host '  4. Run scripts/regression.ps1 and verify Sixel/DA1, ?2026, and CPU/RAM ceiling.'
}

if ($eligibleUpdates.Count -gt 0) {
    Write-Host "`nEligible updates outside ${CooldownDays}-day cooldown:" -ForegroundColor Yellow
    $eligibleUpdates | ForEach-Object { Write-Host "  - $_" }
    if ($Strict) { exit 1 }
} else {
    Write-Host "`nAll pinned dependencies and tools are up to date (respecting ${CooldownDays}-day cooldown)." -ForegroundColor Green
}
