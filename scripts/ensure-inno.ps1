<#
.SYNOPSIS
    Makes sure Inno Setup 7, 64-bit edition (at least the pinned version), is available for package.ps1.

.DESCRIPTION
    Checks whether ISCC.exe is installed at the pinned version or newer; if it is missing or
    older (for example, an older preinstalled image on a CI runner), downloads the official
    installer of the pinned version, checks its SHA-256 and Authenticode signature before running
    it and installs it silently. Inno Setup 7 installs side by side with an Inno Setup 6 that
    the image may already have; only the Inno Setup 7 ISCC is used. Always logs which ISCC will
    be used, so the setup compiler version stays in the release log.
#>
#Requires -Version 7.0
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

# Pinned version: the hash and the signer are checked before the installer runs.
$version = '7.1.1'
$url = "https://github.com/jrsoftware/issrc/releases/download/is-$($version.Replace('.', '_'))/innosetup-$version-x64.exe"
$sha256 = '8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0'
$signer = 'CN=Pyrsys B.V.'

# The 64-bit edition (AppId "Inno Setup 7"; the 32-bit one is "Inno Setup 7 (32-bit)").
$iscc = Join-Path $env:ProgramFiles 'Inno Setup 7\ISCC.exe'
$keys = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 7_is1'

function Get-InstalledInnoVersion {
    $keys | ForEach-Object { (Get-ItemProperty $_ -ErrorAction SilentlyContinue).DisplayVersion } |
        Where-Object { $_ } | Select-Object -First 1
}

$installed = Get-InstalledInnoVersion
$needsInstall = -not (Test-Path $iscc)
if (-not $needsInstall) {
    $parsed = $null
    if (-not $installed -or -not [version]::TryParse($installed, [ref]$parsed) -or $parsed -lt [version]$version) {
        Write-Host "Inno Setup $installed is older than pinned $version; upgrading..."
        $needsInstall = $true
    }
}

if ($needsInstall) {
    $dir = Join-Path ([IO.Path]::GetTempPath()) "inno-$([guid]::NewGuid())"
    New-Item -ItemType Directory $dir | Out-Null
    try {
        $exe = Join-Path $dir "innosetup-$version-x64.exe"
        Invoke-WebRequest $url -OutFile $exe -UseBasicParsing
        $actual = (Get-FileHash $exe -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $sha256) { throw "innosetup-$version-x64.exe has SHA-256 $actual (expected: $sha256)" }
        $sig = Get-AuthenticodeSignature $exe
        if ($sig.Status -ne 'Valid' -or -not $sig.SignerCertificate.Subject.StartsWith($signer)) {
            throw "invalid signature on the Inno Setup installer: $($sig.Status) $($sig.SignerCertificate.Subject)"
        }
        $p = Start-Process $exe -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/ALLUSERS' -Wait -PassThru
        if ($p.ExitCode -ne 0) { throw "the Inno Setup installer exited with $($p.ExitCode)" }
    } finally {
        if (Test-Path $dir) { Remove-Item $dir -Recurse -Force }
    }
    if (-not (Test-Path $iscc)) { throw "Inno Setup installed, but $iscc does not exist" }
}

# The installed version comes from the uninstall key; `ISCC --version` (new in 7) must agree.
$v = Get-InstalledInnoVersion
$parsedFinal = $null
if (-not $v -or -not [version]::TryParse($v, [ref]$parsedFinal) -or $parsedFinal -lt [version]$version) {
    throw "Inno Setup version after ensure is '$v' (expected >= $version)"
}
$engine = "$(& $iscc --version 2>$null | Select-Object -First 1)".Trim()
$parsedEngine = $null
if (-not [version]::TryParse($engine, [ref]$parsedEngine) -or $parsedEngine -ne $parsedFinal) {
    throw "ISCC --version says '$engine', the uninstall key says '$v'"
}
Write-Host "Inno Setup: $iscc ($v)"
