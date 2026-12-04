<#
.SYNOPSIS
    Regenera as capturas da documentação (docs/images/overview.png, processes.png, gpu.png,
    sensors.png) a partir dos dados fixos dos testes da interface.

.DESCRIPTION
    1. Roda o teste ignorado `capturas_da_documentacao`, que desenha cada aba num terminal de
       teste e escreve o HTML (Cascadia Mono, cores do tema padrão) numa pasta temporária.
    2. Abre cada HTML no Chrome (ou Edge) headless em 2x DPI e salva o PNG em docs/images.

    Rodar a cada release, depois do bump de versão (a barra de título e o rodapé mostram a
    versão). Não mostra nada da máquina: os dados são os fixtures dos testes.

.PARAMETER Browser
    Caminho do navegador. Padrão: Chrome, senão Edge.
#>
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
    throw 'Chrome ou Edge não encontrado (use -Browser).'
}
if (-not (Test-Path "$env:WINDIR\Fonts\CascadiaMono.ttf")) {
    Write-Warning 'Cascadia Mono não instalada: as capturas usarão outra fonte monoespaçada.'
}

Push-Location $root
try {
    $env:WINTOP_SHOTS_DIR = $work
    # NO_COLOR deixaria a interface monocromática (seleção invertida) nas capturas.
    $noColor = $env:NO_COLOR
    Remove-Item Env:NO_COLOR -ErrorAction SilentlyContinue
    cargo test --locked --lib -- --ignored capturas_da_documentacao --test-threads=1 | Out-Host
    if ($LASTEXITCODE -ne 0) { throw 'o teste capturas_da_documentacao falhou' }
} finally {
    Remove-Item Env:WINTOP_SHOTS_DIR -ErrorAction SilentlyContinue
    if ($noColor) { $env:NO_COLOR = $noColor }
    Pop-Location
}

foreach ($name in 'overview', 'processes', 'gpu', 'sensors') {
    $html = Join-Path $work "$name.html"
    $size = (Get-Content (Join-Path $work "$name.size") -Raw).Trim()
    $png = Join-Path $out "$name.png"
    $url = ([System.Uri]$html).AbsoluteUri
    # PNG antigo apagado antes: uma captura que falhe não passa pela velha. Perfil próprio por
    # captura (o navegador entregaria a chamada a uma instância ainda aberta do mesmo perfil).
    Remove-Item $png -ErrorAction SilentlyContinue
    $browserArgs = @(
        '--headless=new', '--disable-gpu', '--hide-scrollbars', '--force-device-scale-factor=2',
        "--user-data-dir=$profileDir-$name", "--window-size=$size", "--screenshot=$png", $url
    )
    Start-Process -FilePath $Browser -ArgumentList $browserArgs -Wait -WindowStyle Hidden
    if (-not (Test-Path $png)) { throw "captura não gerada: $png" }
    Write-Host "$name.png ($size CSS px, 2x)"
}

Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
