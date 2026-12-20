<#
.SYNOPSIS
    Compares the behavior of the current tree with a published version (regression check).

.DESCRIPTION
    Builds wintop in release twice: the baseline version (a tag, through `git worktree`) and the
    current working tree. Each build runs as a portable copy in its own folder under
    target\regression-<pid>\ (config.toml next to the exe, update check and maximized start
    turned off), so nothing is installed and the user's %APPDATA%\wintop is not touched.

    Cases, run on both sides and compared:
      - `--version` (with the version number masked) and `--help`;
      - `--check` exit code and the per-section count of OK, neutral and failed metrics;
      - `--check --json`: the set of metric keys with their status, and the reason of every
        neutral or failed metric (values that change between two readings are left out);
        a metric that is OK on one side and in a hardware state on the other (-HardwareStates:
        GPU fans stopped at low temperature, a disk asleep) is a note, not a regression: the
        state depends on the machine at that moment, not on the build;
      - the TUI's own usage: each copy runs alone for -Seconds after a -WarmupSec warm-up, and
        the CPU of wintop plus its console host and its private memory are shown side by side.
        A rise above -MaxCpuRise percentage points of CPU or -MaxMemRiseMB of private memory is
        a regression. -SkipTui leaves this case out (for example, with wintop open).

    Needs an elevated PowerShell 7 (wintop.exe carries the requireAdministrator manifest) and,
    for the TUI case, no wintop open (single instance per session). -RestartInstalled lifts that:
    an open installed wintop (C:\Program Files\wintop) is closed through its window right before
    the TUI case and started again through its `wintop` scheduled task at the end, even when the
    run fails; only its session min/max history is lost. The working folder and the worktree are
    deleted at the end (-Keep keeps them). Exit 0 = no regression; an error lists what differs.

.EXAMPLE
    pwsh -File scripts/regression.ps1                      # against the latest tag before HEAD
    pwsh -File scripts/regression.ps1 -Baseline v1.6.1 -Seconds 120 -Keep
    pwsh -File scripts/regression.ps1 -SkipTui             # with wintop open
    pwsh -File scripts/regression.ps1 -RestartInstalled    # closes and reopens the installed wintop
#>
#Requires -Version 7.0
[CmdletBinding()]
param(
    [string]$Baseline,
    [int]$Seconds = 60,
    [int]$WarmupSec = 15,
    [double]$MaxCpuRise = 0.1,
    [double]$MaxMemRiseMB = 8,
    [switch]$SkipTui,
    [switch]$RestartInstalled,
    [switch]$Keep,
    # Optional path to a staged portable `terminal\` folder (or auto-discovered under dist\): both
    # builds are measured inside that same Windows Terminal instead of conhost, so the TUI case
    # compares the builds, not their hosts.
    [string]$TerminalDir,
    # Neutral reasons that follow the hardware, not the build: zero-RPM fans, a spun-down disk.
    [string[]]$HardwareStates = @('stopped', 'asleep')
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { throw 'run from an elevated PowerShell 7 (wintop.exe requires administrator)' }
$installedExe = Join-Path $env:ProgramFiles 'wintop\wintop.exe'
$openWintop = if ($SkipTui) { @() } else { @(Get-Process wintop -ErrorAction SilentlyContinue) }
if ($openWintop) {
    if (-not $RestartInstalled) {
        throw 'close wintop first (single instance), or pass -RestartInstalled or -SkipTui'
    }
    $foreign = $openWintop | Where-Object { $_.Path -ne $installedExe }
    if ($foreign) {
        throw "-RestartInstalled only closes the installed copy; close this one first: $($foreign[0].Path)"
    }
    if (-not (Get-ScheduledTask -TaskName wintop -ErrorAction SilentlyContinue)) {
        throw '-RestartInstalled needs the wintop scheduled task to start it again; close wintop first'
    }
}
$closedInstalled = $false

# Closes the open installed wintop the first time the TUI case needs the single instance: its
# terminal window is asked to close (wintop gets the console close event and exits cleanly), and
# only a copy still alive after 15 s is stopped.
function Close-InstalledWintop {
    if (-not $openWintop -or $script:closedInstalled) { return }
    foreach ($w in $openWintop) {
        $parent = (Get-CimInstance Win32_Process -Filter "ProcessId = $($w.Id)").ParentProcessId
        $wt = Get-Process -Id $parent -ErrorAction SilentlyContinue
        if ($wt -and $wt.Name -eq 'WindowsTerminal') { [void]$wt.CloseMainWindow() }
        else { [void]$w.CloseMainWindow() }
    }
    $script:closedInstalled = $true
    foreach ($w in $openWintop) {
        if (-not $w.WaitForExit(15000)) { Stop-Process -Id $w.Id -Force }
    }
    Write-Host 'closed     installed wintop (started again at the end)' -ForegroundColor Yellow
}

if (-not $Baseline) {
    $head = git -C $root rev-parse HEAD
    $Baseline = git -C $root tag --list 'v*' --sort=-version:refname |
        Where-Object { (git -C $root rev-list -n 1 $_) -ne $head } | Select-Object -First 1
    if (-not $Baseline) { throw 'no v* tag before HEAD' }
}

$work = Join-Path $root "target\regression-$PID"
$baseTree = Join-Path $work 'baseline-src'
New-Item -ItemType Directory -Force $work | Out-Null
Write-Host "Baseline: $Baseline | current: $(git -C $root rev-parse --short HEAD) (working tree)"

# Release build of a source tree, copied with its modules (and optional portable terminal) into a
# portable folder.
function New-PortableCopy([string]$Name, [string]$Source, [string]$TermSrc = '') {
    Push-Location $Source
    try {
        cargo build --release --locked --quiet
        if ($LASTEXITCODE -ne 0) { throw "release build of $Name failed" }
    } finally { Pop-Location }
    $dir = Join-Path $work $Name
    New-Item -ItemType Directory -Force $dir | Out-Null
    Copy-Item (Join-Path $Source 'target\release\wintop.exe') $dir
    Copy-Item (Join-Path $Source 'modules') (Join-Path $dir 'modules') -Recurse
    if ($TermSrc -and (Test-Path (Join-Path $TermSrc 'WindowsTerminal.exe'))) {
        Copy-Item $TermSrc (Join-Path $dir 'terminal') -Recurse
    }
    # Portable mode (config.toml next to the exe); no update offer and no maximized window.
    "check_updates = false`nstart_maximized = false`n" |
        Set-Content -Encoding utf8NoBOM (Join-Path $dir 'config.toml')
    Join-Path $dir 'wintop.exe'
}

# `--check` text: per section, the count of each status (values change between readings). A
# neutral line whose reason is a hardware state counts as OK: the JSON case reports it as a note.
function Get-CheckCounts([string[]]$Lines) {
    $section = ''
    $counts = [ordered]@{}
    $hw = ($HardwareStates | ForEach-Object { [regex]::Escape($_) }) -join '|'
    foreach ($l in $Lines) {
        if ($l -match '^\S') { $section = $l.Trim(); continue }
        if ($l -match '^\s+(OK|N/A|FAIL)\s') {
            $status = $Matches[1]
            # Value column is separated by >=2 spaces from the label, so multi-word reasons
            # ending in a hardware state (e.g. "service stopped") are not matched.
            if ($status -eq 'N/A' -and $hw -and $l -match "\s{2,}($hw)\s*$") { $status = 'OK' }
            $k = "$section | $status"
            $counts[$k] = 1 + ($counts[$k] ?? 0)
        }
    }
    $counts.GetEnumerator() | ForEach-Object { "$($_.Key): $($_.Value)" }
}

# `--check --json`: key and status of each metric, with the reason when it is not OK.
function Get-JsonStates([string]$Text) {
    $doc = $Text | ConvertFrom-Json
    $doc.metrics | ForEach-Object {
        if ($_.status -eq 'ok') { "$($_.key) ok" } else { "$($_.key) $($_.status): $($_.value)" }
    } | Sort-Object
}

# CPU of a process tree over a window, as a share of all logical processors.
# Supports both portable Windows Terminal (parent `WindowsTerminal.exe` -> child `OpenConsole.exe`
# + child `wintop.exe`) and legacy `conhost.exe` (`wintop.exe` -> child `conhost.exe`).
function Measure-Usage([string]$Exe) {
    $dir = Split-Path $Exe
    $wtExe = Join-Path $dir 'terminal\WindowsTerminal.exe'
    $useWt = Test-Path $wtExe
    if ($useWt) {
        $launcher = Start-Process -FilePath $wtExe -ArgumentList @(
            '-w', 'new', '--title', 'wintop-reg', '--suppressApplicationTitle', '--', $Exe
        ) -WorkingDirectory $dir -PassThru
    } else {
        $launcher = Start-Process -FilePath $Exe -WorkingDirectory $dir -PassThru
    }
    try {
        Start-Sleep -Seconds $WarmupSec
        if ($launcher.HasExited) { throw "$Exe exited during the warm-up (code $($launcher.ExitCode))" }
        if ($useWt) {
            $children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($launcher.Id)")
            $wInfo = $children | Where-Object { $_.Name -eq 'wintop.exe' } | Select-Object -First 1
            if (-not $wInfo) { throw "wintop.exe child not found under WindowsTerminal PID $($launcher.Id)" }
            $wProc = Get-Process -Id $wInfo.ProcessId
            $ocInfo = $children | Where-Object { $_.Name -eq 'OpenConsole.exe' } | Select-Object -First 1
            $procs = @($wProc, $launcher) + @(if ($ocInfo) { Get-Process -Id $ocInfo.ProcessId })
            $hostLabel = if ($ocInfo) { 'WT+OpenConsole' } else { 'WT' }
        } else {
            $wProc = $launcher
            $hostProc = Get-CimInstance Win32_Process -Filter "ParentProcessId = $($wProc.Id)" |
                Where-Object { $_.Name -in 'conhost.exe', 'OpenConsole.exe' } | Select-Object -First 1
            $procs = @($wProc) + @(if ($hostProc) { Get-Process -Id $hostProc.ProcessId })
            $hostLabel = if ($hostProc) { $hostProc.Name } else { 'none found' }
        }
        $cpu0 = ($procs | ForEach-Object { $_.Refresh(); $_.TotalProcessorTime.TotalSeconds } | Measure-Object -Sum).Sum
        $t0 = [Diagnostics.Stopwatch]::StartNew()
        Start-Sleep -Seconds $Seconds
        if ($wProc.HasExited) { throw "$Exe exited during the measurement (code $($wProc.ExitCode))" }
        $cpu1 = ($procs | ForEach-Object { $_.Refresh(); $_.TotalProcessorTime.TotalSeconds } | Measure-Object -Sum).Sum
        $wProc.Refresh()
        $totalPriv = ($procs | ForEach-Object { $_.Refresh(); $_.PrivateMemorySize64 } | Measure-Object -Sum).Sum / 1MB
        [pscustomobject]@{
            CpuPct      = 100 * ($cpu1 - $cpu0) / ($t0.Elapsed.TotalSeconds * [Environment]::ProcessorCount)
            PrivMB      = $wProc.PrivateMemorySize64 / 1MB
            TotalPrivMB = $totalPriv
            Host        = $hostLabel
        }
    } finally {
        # Closing the host window sends CTRL_CLOSE_EVENT: the same clean stop as the user's.
        if (-not $launcher.HasExited) {
            $null = $launcher.CloseMainWindow()
            if (-not $launcher.WaitForExit(8000)) { Stop-Process -Id $launcher.Id -Force }
        }
    }
}

# Metrics whose state differs only between OK and a hardware state: taken out of both lists and
# returned as notes, so the comparison sees only changes that come from the build.
function Split-HardwareStates([string[]]$Old, [string[]]$New) {
    $isHw = { param($state) $state -match '^neutral: (.+)$' -and $Matches[1] -in $HardwareStates }
    $byKey = { param($lines) $m = @{}; foreach ($l in $lines) { $k, $v = $l -split ' ', 2; $m[$k] = $v }; $m }
    $o = & $byKey $Old; $n = & $byKey $New
    $volatile = @($o.Keys | Where-Object {
        $n.ContainsKey($_) -and (
            ($o[$_] -eq 'ok' -and (& $isHw $n[$_])) -or
            ((& $isHw $o[$_]) -and $n[$_] -eq 'ok')
        )
    } | Sort-Object)
    [pscustomobject]@{
        Old   = @($Old | Where-Object { ($_ -split ' ', 2)[0] -notin $volatile })
        New   = @($New | Where-Object { ($_ -split ' ', 2)[0] -notin $volatile })
        Notes = @($volatile | ForEach-Object { "$_ ($Baseline $($o[$_]), current $($n[$_]))" })
    }
}

$failures = 0
function Compare-Case([string]$Case, [string[]]$Old, [string[]]$New) {
    $diff = Compare-Object $Old $New
    if ($diff) {
        $script:failures++
        Write-Host "DIFFERENT  $Case" -ForegroundColor Red
        $diff | ForEach-Object { Write-Host ("  {0} {1}" -f ($_.SideIndicator -eq '<=' ? $Baseline : 'current'), $_.InputObject) }
    } else {
        Write-Host "same       $Case" -ForegroundColor Green
    }
}

try {
    git -C $root worktree add --quiet --detach $baseTree $Baseline
    if ($LASTEXITCODE -ne 0) { throw "git worktree add $Baseline failed" }

    $termSrc = $TerminalDir
    if (-not $termSrc) {
        $cand = Get-ChildItem (Join-Path $root 'dist') -Directory -ErrorAction SilentlyContinue |
            ForEach-Object { Join-Path $_.FullName 'terminal' } |
            Where-Object { Test-Path (Join-Path $_ 'WindowsTerminal.exe') } |
            Select-Object -First 1
        if ($cand) { $termSrc = $cand }
    }
    $exe = [ordered]@{
        old = New-PortableCopy 'old' $baseTree $termSrc
        new = New-PortableCopy 'new' $root $termSrc
    }

    $r = @{}
    foreach ($side in 'old', 'new') {
        $out = Join-Path $work "$side-out"
        New-Item -ItemType Directory -Force $out | Out-Null
        $version = (& $exe[$side] --version) -replace '\d+\.\d+\.\d+', 'X.Y.Z'
        $help = & $exe[$side] --help
        & $exe[$side] --check *> (Join-Path $out 'check.txt')
        $checkExit = $LASTEXITCODE
        $json = & $exe[$side] --check --json
        $jsonExit = $LASTEXITCODE
        $usage = if ($SkipTui) { $null } else { Close-InstalledWintop; Measure-Usage $exe[$side] }
        $r[$side] = @{
            version = $version
            help    = $help
            exit    = @("--check: $checkExit", "--check --json: $jsonExit")
            counts  = Get-CheckCounts (Get-Content (Join-Path $out 'check.txt'))
            states  = Get-JsonStates ($json -join "`n")
            usage   = $usage
        }
    }

    Compare-Case '--version' $r.old.version $r.new.version
    Compare-Case '--help' $r.old.help $r.new.help
    Compare-Case 'exit codes' $r.old.exit $r.new.exit
    Compare-Case '--check status counts per section' $r.old.counts $r.new.counts
    $states = Split-HardwareStates $r.old.states $r.new.states
    Compare-Case '--check --json metric keys and states' $states.Old $states.New
    foreach ($note in $states.Notes) {
        Write-Host "note       hardware state, not compared: $note" -ForegroundColor Yellow
    }

    $o = $r.old.usage; $n = $r.new.usage
    if ($SkipTui) { Write-Host 'skipped    TUI usage (-SkipTui)' -ForegroundColor Yellow }
    else {
    Write-Host ''
    Write-Host ("TUI over {0} s ({1} s warm-up)      {2,12} {3,12}" -f $Seconds, $WarmupSec, $Baseline, 'current')
    Write-Host ("  CPU, wintop + terminal host {0,11:n3}% {1,11:n3}%" -f $o.CpuPct, $n.CpuPct)
    Write-Host ("  private memory of wintop    {0,9:n1} MB {1,9:n1} MB" -f $o.PrivMB, $n.PrivMB)
    Write-Host ("  private memory total (+host){0,9:n1} MB {1,9:n1} MB" -f $o.TotalPrivMB, $n.TotalPrivMB)
    Write-Host ("  terminal host               {0,12} {1,12}" -f $o.Host, $n.Host)
    if ($n.CpuPct - $o.CpuPct -gt $MaxCpuRise) {
        $failures++; Write-Host "DIFFERENT  TUI CPU rose more than $MaxCpuRise points" -ForegroundColor Red
    }
    if ($n.PrivMB - $o.PrivMB -gt $MaxMemRiseMB) {
        $failures++; Write-Host "DIFFERENT  TUI private memory rose more than $MaxMemRiseMB MB" -ForegroundColor Red
    }
    }
} finally {
    if ($closedInstalled) {
        Start-ScheduledTask -TaskName wintop
        Write-Host 'started    installed wintop again (scheduled task wintop)' -ForegroundColor Yellow
    }
    git -C $root worktree remove --force $baseTree 2>$null
    if ($Keep) { Write-Host "Folder kept: $work" } else { Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue }
}

if ($failures) { throw "$failures case(s) differ from $Baseline" }
Write-Host "No regressions compared with $Baseline."
