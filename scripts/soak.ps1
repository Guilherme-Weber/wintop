<#
.SYNOPSIS
    Long-running test of wintop (stage 8): samples the usage of wintop and its console host and
    evaluates the trend (memory or handle leak, CPU above the target).

.DESCRIPTION
    Run in an elevated terminal (wintop is elevated: without elevation its CPU time cannot be
    read), with wintop already open. Every -IntervalSec, writes a CSV line with wintop and its
    console host (conhost/OpenConsole child of wintop). Ctrl+C stops the collection and prints
    the summary; -Summary <csv> only summarizes a CSV already written.

    Criteria (ignoring the first -WarmupMin minutes: graphs and histories filling up):
      - wintop private memory: growth < 1 MB/h (linear regression);
      - wintop handles: growth < 20/h;
      - mean CPU (wintop + host) < 1% (internal target 0.3%);
      - wintop did not close before the end, the console host was measured and there are at
        least 3 samples after the warm-up.
    Exit 0 = OK, 1 = failure.

.EXAMPLE
    .\scripts\soak.ps1 -Hours 8
    .\scripts\soak.ps1 -Summary .\soak-20261121-2300.csv
#>
#Requires -Version 7.0
[CmdletBinding()]
param(
    [double]$Hours = 8,
    [int]$IntervalSec = 60,
    [int]$WarmupMin = 10,
    [string]$Out = "",
    [string]$Summary = ""
)

$ErrorActionPreference = 'Stop'

function Get-Hosts-Of([int]$ProcessId) {
    $self = Get-CimInstance Win32_Process -Filter "ProcessId = $ProcessId"
    if ($self -and $self.ParentProcessId) {
        $parent = Get-CimInstance Win32_Process -Filter "ProcessId = $($self.ParentProcessId)"
        if ($parent -and $parent.Name -eq 'WindowsTerminal.exe') {
            $oc = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($parent.ProcessId)" |
                Where-Object { $_.Name -eq 'OpenConsole.exe' })
            return @($parent) + $oc
        }
    }
    @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $ProcessId" |
        Where-Object { $_.Name -in 'conhost.exe', 'OpenConsole.exe' } |
        Select-Object -First 1)
}

# Slope (per hour) of the linear regression of y over t (hours).
function Get-Slope([double[]]$t, [double[]]$y) {
    $n = $t.Count
    if ($n -lt 3) { return [double]::NaN }
    $mt = ($t | Measure-Object -Average).Average
    $my = ($y | Measure-Object -Average).Average
    $num = 0.0; $den = 0.0
    for ($i = 0; $i -lt $n; $i++) {
        $num += ($t[$i] - $mt) * ($y[$i] - $my)
        $den += ($t[$i] - $mt) * ($t[$i] - $mt)
    }
    if ($den -eq 0) { return [double]::NaN }
    $num / $den
}

function Show-Summary([string]$Csv, [string[]]$Problems = @()) {
    $rows = @(Import-Csv $Csv)
    if ($rows.Count -eq 0) { Write-Host "no samples in $Csv"; return $false }
    $inv = [Globalization.CultureInfo]::InvariantCulture
    $num = { param($v) [double]::Parse($v, $inv) }
    $all = @($rows | ForEach-Object {
        [pscustomobject]@{
            H       = (& $num $_.elapsed_h)
            Cpu     = (& $num $_.cpu_total_pct)
            Priv    = (& $num $_.wintop_private_mb)
            Ws      = (& $num $_.wintop_ws_mb)
            Handles = (& $num $_.wintop_handles)
            Threads = (& $num $_.wintop_threads)
            HostPid = $_.host_pid
        }
    })
    $problems = @($Problems)
    $steady = @($all | Where-Object { $_.H -ge $WarmupMin / 60 })
    $afterWarmup = $steady.Count
    if ($steady.Count -lt 3) {
        $problems += "only $($steady.Count) samples after the warm-up (minimum 3)"
        $steady = @($all)
    }
    if (@($all | Where-Object { -not $_.HostPid }).Count -gt 0) {
        $problems += 'console host not measured in some samples (CPU of wintop only)'
    }
    $t = [double[]]($steady | ForEach-Object H)
    $privSlope = Get-Slope $t ([double[]]($steady | ForEach-Object Priv))
    $hSlope = Get-Slope $t ([double[]]($steady | ForEach-Object Handles))
    $cpu = $steady | Measure-Object Cpu -Average -Maximum
    $priv = $all | Measure-Object Priv -Minimum -Maximum
    $last = $all[-1]

    $fmt = { param($v, $d) $v.ToString("F$d", $inv) }
    Write-Host ""
    Write-Host ("duration: {0} h, {1} samples ({2} after the {3} min warm-up)" -f `
        (& $fmt $last.H 2), $all.Count, $afterWarmup, $WarmupMin)
    Write-Host ("CPU (wintop + host): mean {0}%, peak {1}%" -f (& $fmt $cpu.Average 3), (& $fmt $cpu.Maximum 3))
    Write-Host ("private memory: {0}-{1} MB, trend {2} MB/h" -f `
        (& $fmt $priv.Minimum 1), (& $fmt $priv.Maximum 1), (& $fmt $privSlope 3))
    Write-Host ("handles: {0} at the end, trend {1}/h; threads: {2}" -f `
        $last.Handles, (& $fmt $hSlope 1), $last.Threads)
    if (-not ($privSlope -lt 1)) { $problems += 'private memory growing (>= 1 MB/h)' }
    if (-not ($hSlope -lt 20)) { $problems += 'handles growing (>= 20/h)' }
    if (-not ($cpu.Average -lt 1)) { $problems += 'mean CPU >= 1%' }
    foreach ($p in $problems) { Write-Host "  - $p" }
    $ok = $problems.Count -eq 0
    Write-Host ("result: {0}" -f $(if ($ok) { 'OK' } else { 'FAILED' }))
    $ok
}

if ($Summary) { if (Show-Summary $Summary) { exit 0 } else { exit 1 } }

$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $isAdmin) { throw "run in an elevated terminal (wintop is elevated)" }

$w = @(Get-Process wintop -ErrorAction SilentlyContinue)
if ($w.Count -ne 1) { throw "open wintop (one instance) first; found: $($w.Count)" }
$w = $w[0]
$hostInfos = @(Get-Hosts-Of $w.Id)
$hostProcs = @($hostInfos | ForEach-Object { Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue })
if (-not $Out) { $Out = Join-Path (Get-Location) ("soak-{0}.csv" -f (Get-Date -Format 'yyyyMMdd-HHmm')) }

$hostDesc = if ($hostProcs.Count -gt 0) {
    ($hostProcs | ForEach-Object { "$($_.ProcessName) PID $($_.Id)" }) -join ' + '
} else {
    'not found'
}
Write-Host ("wintop PID {0}; host {1}; CSV {2}; Ctrl+C stops and summarizes" -f $w.Id, $hostDesc, $Out)
"time,elapsed_h,cpu_total_pct,wintop_cpu_pct,host_cpu_pct,wintop_private_mb,wintop_ws_mb,wintop_handles,wintop_threads,host_pid,host_private_mb" |
    Set-Content -Encoding utf8 $Out

$inv = [Globalization.CultureInfo]::InvariantCulture
$cores = [Environment]::ProcessorCount
# Monotonic clock: NTP and daylight saving do not touch the intervals.
$clock = [Diagnostics.Stopwatch]::StartNew()
$problems = @()
$sumHostCpu = {
    $t = [TimeSpan]::Zero
    foreach ($hp in $hostProcs) {
        if (-not $hp.HasExited) { $hp.Refresh(); $t += $hp.TotalProcessorTime }
    }
    $t
}
$prev = @{ T = $clock.Elapsed; W = $w.TotalProcessorTime; H = (& $sumHostCpu) }
try {
    while ($clock.Elapsed.TotalHours -lt $Hours) {
        Start-Sleep -Seconds $IntervalSec
        $w.Refresh()
        if ($w.HasExited) { $problems += 'wintop closed before the end'; Write-Host 'wintop closed'; break }
        $aliveHosts = @($hostProcs | Where-Object { -not $_.HasExited })
        $hostAlive = $aliveHosts.Count -gt 0
        # Each counter is read once per sample (the same reading is the base of the next one).
        $now = $clock.Elapsed
        $wCpu = $w.TotalProcessorTime
        $hCpu = if ($hostAlive) { & $sumHostCpu } else { $prev.H }
        $dt = ($now - $prev.T).TotalSeconds
        if ($dt -le 0) { continue }
        $wall = $dt * $cores
        $wPct = 100 * ($wCpu - $prev.W).TotalSeconds / $wall
        $hPct = 100 * ($hCpu - $prev.H).TotalSeconds / $wall
        $hostPriv = if ($hostAlive) {
            ($aliveHosts | ForEach-Object { $_.PrivateMemorySize64 } | Measure-Object -Sum).Sum / 1MB
        } else { 0 }
        $line = @(
            (Get-Date).ToString('s'),
            $now.TotalHours.ToString('F4', $inv),
            ($wPct + $hPct).ToString('F4', $inv),
            $wPct.ToString('F4', $inv),
            $hPct.ToString('F4', $inv),
            ($w.PrivateMemorySize64 / 1MB).ToString('F2', $inv),
            ($w.WorkingSet64 / 1MB).ToString('F2', $inv),
            $w.HandleCount,
            $w.Threads.Count,
            $(if ($hostAlive) { $aliveHosts[0].Id } else { '' }),
            $hostPriv.ToString('F2', $inv)
        ) -join ','
        Add-Content -Encoding utf8 $Out $line
        $prev = @{ T = $now; W = $wCpu; H = $hCpu }
    }
}
finally {
    $ok = Show-Summary $Out $problems
}
if ($ok) { exit 0 } else { exit 1 }
