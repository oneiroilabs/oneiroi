# One scripted phase of the editor (ONEIROI_PROFILE_ONLY), built with
# `cargo build --profile profiling -p oneiroi-editor`. Prints the CPU time
# of every thread during the phase and the spans of ONEIROI_PROFILE; with
# -Sample also records it with the CPU sampler of Visual Studio.
param(
    [string]$Graph = "fence",
    [string]$Phase = "orbit",
    [switch]$Sample
)
$ErrorActionPreference = "Stop"
# The CPU sampler of Visual Studio, which needs no administrator.
$collector = Get-ChildItem "C:\Program Files\Microsoft Visual Studio\*\*\Team Tools\DiagnosticsHub\Collector" -ErrorAction SilentlyContinue | Select-Object -First 1
$vsd = "$($collector.FullName)\VSDiagnostics.exe"
$cfg = "$($collector.FullName)\AgentConfigs\CpuUsageHigh.json"
$wt = (Resolve-Path "$PSScriptRoot\..\..").Path
$exe = "$wt\target\profiling\oneiroi-editor.exe"
$out = "$wt\target\profiling\runs"
New-Item -ItemType Directory -Force $out | Out-Null
$name = "$Graph-$Phase"
$err = "$out\$name.stderr.txt"

$env:ONEIROI_PROFILE = "script"
$env:ONEIROI_PROFILE_ONLY = $Phase
$env:ONEIROI_PROFILE_GRAPH = $Graph
$p = Start-Process $exe -WorkingDirectory $wt -RedirectStandardError $err -PassThru

function Wait-Line($pattern, $seconds) {
    $until = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $until) {
        if ((Test-Path $err) -and (Select-String -Path $err -Pattern $pattern -Quiet)) { return $true }
        if ($p.HasExited) { return $false }
        Start-Sleep -Milliseconds 50
    }
    return $false
}

$id = 11
if ($Sample) {
    if (-not (Wait-Line "drawn =" 60)) { throw "never drawn" }
    & $vsd start $id "/attach:$($p.Id)" "/loadConfig:$cfg" | Out-Null
}
function Thread-Times { $p.Refresh(); $h = @{}; foreach ($t in $p.Threads) { try { $h[$t.Id] = $t.TotalProcessorTime.TotalMilliseconds } catch {} }; $h }
if (-not (Wait-Line "phase start" 40)) { throw "no phase start" }
$t0 = Thread-Times; $w0 = Get-Date
if (-not (Wait-Line "phase end" 30)) { throw "no phase end" }
$t1 = Thread-Times; $wall = ((Get-Date) - $w0).TotalMilliseconds
$rows = foreach ($k in $t1.Keys) { if ($t0.ContainsKey($k)) { [pscustomobject]@{ Tid = $k; CpuMs = [math]::Round($t1[$k] - $t0[$k], 1) } } }
$rows = $rows | Sort-Object CpuMs -Descending
"wall ms: $([math]::Round($wall)); cpu ms of process: $([math]::Round(($rows | Measure-Object CpuMs -Sum).Sum))"
$rows | Select-Object -First 6 | Format-Table -AutoSize | Out-String
if ($Sample) {
    & $vsd stop $id "/output:$out\$name.diagsession" | Out-Null
}
$p.WaitForExit(60000) | Out-Null
Get-Content $err | Select-String "\[profile\]"
