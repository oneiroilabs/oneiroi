# Samples every phase on every graph and writes `<graph>-<phase>.agg.txt`
# to target/profiling/runs: threads, hot functions and a call tree of the
# main thread. Needs Visual Studio (its collector), the Windows Performance
# Toolkit (xperf) and python.
param([string[]]$Graphs = @("palace", "fence"), [string[]]$Phases = @("orbit", "pan", "drag", "edit"))
$s = $PSScriptRoot
$wt = (Resolve-Path "$s\..\..").Path
$runs = "$wt\target\profiling\runs"
$vsd = "$((Get-ChildItem "C:\Program Files\Microsoft Visual Studio\*\*\Team Tools\DiagnosticsHub\Collector" | Select-Object -First 1).FullName)\VSDiagnostics.exe"
$xp = "C:\Program Files (x86)\Windows Kits\10\Windows Performance Toolkit\xperf.exe"
$env:_NT_SYMBOL_PATH = "$wt\target\profiling"
foreach ($g in $Graphs) {
    foreach ($ph in $Phases) {
        $name = "$g-$ph"
        Remove-Item -Recurse -Force "$runs\$name", "$runs\$name.diagsession" -ErrorAction SilentlyContinue
        & "$s\run.ps1" -Graph $g -Phase $ph -Sample *> "$runs\$name.run.txt"
        & $vsd expandDiagSession "$runs\$name.diagsession" | Out-Null
        $etl = Get-ChildItem "$runs\$name" -Recurse -Filter *.etl | Select-Object -First 1
        & $xp -i $etl.FullName -symbols -o "$runs\$name.dump.txt" -quiet
        $env:TREE = "0.7"
        python "$s\agg.py" "$runs\$name.dump.txt" oneiroi-editor > "$runs\$name.agg.txt"
        Remove-Item "$runs\$name.dump.txt", "$runs\$name.diagsession" -Force
        Remove-Item -Recurse -Force "$runs\$name"
        "done $name"
    }
}
