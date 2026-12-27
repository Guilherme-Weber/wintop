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
         upstream GitHub releases.

    For 3 and 4 the update offered is the newest release older than `-CooldownDays` (default 7),
    even when a newer one is still in the cooldown; releases known to be bad (`$rejected`) are
    never offered.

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

function Normalize-Version([string]$Tag) {
    $t = $Tag.Trim()
    if ($t -match '^is-(\d+)_(\d+)_(\d+)(?:_(\d+))?$') {
        if ($Matches[4]) { return "$($Matches[1]).$($Matches[2]).$($Matches[3]).$($Matches[4])" }
        return "$($Matches[1]).$($Matches[2]).$($Matches[3])"
    }
    $t -replace '^v', ''
}

# Comparable version: a missing component counts as 0 ([version] sorts 2.2.0 below 2.2.0.0).
function ConvertTo-Version([string]$Text) {
    $parts = @($Text -split '\.') + '0', '0', '0'
    [version]($parts[0..3] -join '.')
}

# Releases that must not be offered as an update, with the reason.
$rejected = @{
    'Windows Terminal 1.25.3521.0' = 'AVX miscompilation, microsoft/terminal issue 21082'
}

# Stable releases of a repository as { Version; Published }; tags that are not plain version
# numbers (`v3.2.2-node20`) are left out.
function Get-StableReleases([string]$Repo, [string]$TagFilter = '') {
    $json = gh release list --repo $Repo --exclude-drafts --exclude-pre-releases --limit 50 --json tagName,publishedAt 2>$null
    if ($LASTEXITCODE -ne 0 -or -not $json) { return }
    $json | ConvertFrom-Json | Where-Object { $_.tagName -match $TagFilter } | ForEach-Object {
        $version = Normalize-Version $_.tagName
        if ($version -match '^\d+(\.\d+){1,3}$') {
            [pscustomobject]@{ Version = $version; Published = [datetime]$_.publishedAt }
        }
    }
}

$rows = [System.Collections.Generic.List[object]]::new()

function Add-Check([string]$Name, [string]$Pinned, [object[]]$Releases, [string]$Note = '') {
    $row = [pscustomobject]@{ Component = $Name; Pinned = $Pinned; Eligible = ''; Latest = ''; Status = 'OK'; Note = $Note }
    $rows.Add($row)
    if (-not $Releases) {
        $row.Latest = 'lookup failed'
        $row.Status = 'WARN'
        return
    }
    $sorted = @($Releases | Sort-Object { ConvertTo-Version $_.Version } -Descending)
    $row.Latest = $sorted[0].Version
    $newer = @($sorted | Where-Object {
        (ConvertTo-Version $_.Version) -gt (ConvertTo-Version $Pinned) -and -not $rejected.ContainsKey("$Name $($_.Version)")
    })
    if (-not $newer) { return }
    $eligible = $newer | Where-Object { $_.Published.ToUniversalTime() -le $cutoff } | Select-Object -First 1
    if ($eligible) {
        $row.Eligible = $eligible.Version
        $row.Status = 'UPDATE'
        $eligibleUpdates.Add("$Name ($Pinned -> $($eligible.Version))")
    } else {
        $ageDays = [math]::Floor(((Get-Date).ToUniversalTime() - $newer[0].Published.ToUniversalTime()).TotalDays)
        $row.Status = "COOLDOWN (${ageDays}d)"
    }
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
Add-Check 'Rust toolchain' $rustPinned (Get-StableReleases 'rust-lang/rust') 'bump with rust-version in Cargo.toml'

$wtPinned = Read-Pin 'src/terminal.rs' 'pub const WT_VERSION:\s*&str\s*=\s*"([^"]+)"'
Add-Check 'Windows Terminal' $wtPinned (Get-StableReleases 'microsoft/terminal' '^v\d+\.\d+') 'ADR 0009 audit required before bump'

$pawnSetupPinned = Read-Pin 'installer/wintop.iss' '#define\s+PawnIOVersion\s+"([^"]+)"'
Add-Check 'PawnIO.Setup' $pawnSetupPinned (Get-StableReleases 'namazso/PawnIO.Setup') 'verify SHA-256 in installer/wintop.iss'

$pawnModPinned = Read-Pin 'modules/README.md' 'release\s+([0-9]+\.[0-9]+\.[0-9]+)'
Add-Check 'PawnIO.Modules' $pawnModPinned (Get-StableReleases 'namazso/PawnIO.Modules') 'keep LGPL source/ in sync'

$innoPinned = Read-Pin 'scripts/ensure-inno.ps1' '\$version\s*=\s*''([^'']+)'''
Add-Check 'Inno Setup 7' $innoPinned (Get-StableReleases 'jrsoftware/issrc' '^is-7_') 'verify SHA-256 + CN=Pyrsys B.V.'

$llvmCovPinned = Read-Pin '.github/workflows/ci.yml' "CARGO_LLVM_COV_VERSION:\s*'([^']+)'"
Add-Check 'cargo-llvm-cov' $llvmCovPinned (Get-StableReleases 'taiki-e/cargo-llvm-cov') 'CI coverage ZIP SHA-256'

$aboutPinned = Read-Pin '.github/workflows/ci.yml' 'cargo-about@([0-9]+\.[0-9]+\.[0-9]+)'
Add-Check 'cargo-about' $aboutPinned (Get-StableReleases 'EmbarkStudios/cargo-about') 'ci.yml + release.yml'

$auditPinned = Read-Pin '.github/workflows/ci.yml' 'cargo-audit@([0-9]+\.[0-9]+\.[0-9]+)'
$auditReleases = $null
try {
    $cr = Invoke-RestMethod 'https://crates.io/api/v1/crates/cargo-audit' -Headers @{ 'User-Agent' = 'wintop-check-deps' }
    $auditReleases = $cr.versions | Where-Object { -not $_.yanked -and $_.num -match '^\d+\.\d+\.\d+$' } |
        ForEach-Object { [pscustomobject]@{ Version = $_.num; Published = [datetime]$_.created_at } }
} catch { }
Add-Check 'cargo-audit' $auditPinned $auditReleases 'ci.yml'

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
    Add-Check $a.Repo $pin (Get-StableReleases $a.Repo) 'SHA-pinned action'
}

$rows | Format-Table -AutoSize

if (($rows | Where-Object Component -EQ 'Windows Terminal').Status -notin 'OK', 'WARN') {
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
