<#
.SYNOPSIS
    Makes sure Inno Setup 6 is available for package.ps1 (CI and the local machine).

.DESCRIPTION
    Uses the ISCC.exe already installed (GitHub's Windows images usually have it); without it,
    downloads the official installer of the pinned version, checks its SHA-256 and Authenticode
    signature before running it and installs it silently. Always logs which ISCC will be used,
    so the setup compiler version stays in the release log.
#>
#Requires -Version 7.0
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

# Pinned version: the hash and the signer are checked before the installer runs.
$version = '6.7.3'
$url = "https://github.com/jrsoftware/issrc/releases/download/is-$($version.Replace('.', '_'))/innosetup-$version.exe"
$sha256 = '9c73c3bae7ed48d44112a0f48e66742c00090bdb5bef71d9d3c056c66e97b732'
$signer = 'CN=Pyrsys B.V.'

$iscc = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'
if (-not (Test-Path $iscc)) {
    $dir = Join-Path ([IO.Path]::GetTempPath()) "inno-$([guid]::NewGuid())"
    New-Item -ItemType Directory $dir | Out-Null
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
    Remove-Item $dir -Recurse -Force
    if (-not (Test-Path $iscc)) { throw "Inno Setup installed, but $iscc does not exist" }
}
# ISCC.exe has no version in its executable resource: it comes from the uninstall key.
$keys = 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1',
    'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Inno Setup 6_is1'
$v = $keys | ForEach-Object { (Get-ItemProperty $_ -ErrorAction SilentlyContinue).DisplayVersion } |
    Where-Object { $_ } | Select-Object -First 1
if (-not $v) { $v = 'unknown version' }
Write-Host "Inno Setup: $iscc ($v)"
