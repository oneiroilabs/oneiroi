# Times every scene with both drivers, starts taking turns. Usage: bench.ps1 <Godot console exe> [rounds]
param([string]$Godot, [int]$Rounds = 3)
$scenes = @("sphere none 1 shadows still", "sphere ours 1 sun moving", "sphere meshes 1 sun moving", "sphere ours 500 shadows moving", "sphere meshes 500 shadows moving",
    "sphere ours 500 shadows nodes", "sphere meshes 500 shadows nodes", "colored ours 500 shadows moving", "colored meshes 500 shadows moving", "sphere ours 2000 shadows moving", "sphere meshes 2000 shadows moving",
    "fence ours 1 shadows moving", "palace ours 1 shadows moving", "palace ours 1 shadows still", "meadow ours 1 shadows moving", "meadow ours 1 shadows still")
foreach ($round in 1..$Rounds) { foreach ($scene in $scenes) { foreach ($driver in "vulkan", "d3d12") {
    $picture = "$PSScriptRoot/$driver-$($scene -replace ' ', '-').png"
    & $Godot --path $PSScriptRoot --gpu-profile --disable-vsync --position 12000,12000 --rendering-driver $driver --script bench.gd -- ($scene -split " ") $picture 2>&1 |
        ForEach-Object { "$_" } | Select-String "BENCH|ERROR|WARNING"
} } }
