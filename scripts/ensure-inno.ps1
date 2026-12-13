<#
.SYNOPSIS
    Makes sure Inno Setup 6 (at least the pinned version) is available for package.ps1.

.DESCRIPTION
    Checks whether ISCC.exe is installed at the pinned version or newer; if it is missing or
    older (for example, an older preinstalled image on a CI runner), downloads the official
    installer of the pinned version, checks its SHA-256 and Authenticode signature before running
    it and installs it silently. Always logs which ISCC will be used, so the setup compiler
    version stays in the release log.
#>
#Requires -Version 7.0
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

# Pinned version: the hash and the signer are checked before the installer runs.
$version = '6.7.4'
$url = "https://github.com/jrsoftware/issrc/releases/download/is-$($version.Replace('.', '_'))/innosetup-$version.exe"
$sha256 = 'a549929319f9120716677c685535ca4671e4b937b5fdc87e2585f32d8eb30e8c'
$signer = 'CN=Pyrsys B.V.'

$iscc = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'
$keys = 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1',
    'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1'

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
        $exe = Join-Path $dir "innosetup-$version.exe"
        Invoke-WebRequest $url -OutFile $exe -UseBasicParsing
        $actual = (Get-FileHash $exe -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $sha256) { throw "innosetup-$version.exe has SHA-256 $actual (expected: $sha256)" }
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

# ISCC.exe has no version in its executable resource: it comes from the uninstall key.
$v = Get-InstalledInnoVersion
$parsedFinal = $null
if (-not $v -or -not [version]::TryParse($v, [ref]$parsedFinal) -or $parsedFinal -lt [version]$version) {
    throw "Inno Setup version after ensure is '$v' (expected >= $version)"
}
Write-Host "Inno Setup: $iscc ($v)"
