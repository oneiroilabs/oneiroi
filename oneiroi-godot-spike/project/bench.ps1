# Times every scene with both drivers, starts taking turns. Usage: bench.ps1 <Godot console exe> [rounds]
param([string]$Godot, [int]$Rounds = 3)
$scenes = @("sphere none 1 shadows", "sphere ours 1 sun", "sphere meshes 1 sun", "sphere ours 500 shadows", "sphere meshes 500 shadows",
    "sphere ours 2000 shadows", "sphere meshes 2000 shadows", "fence ours 1 shadows", "fence ours 400 shadows", "palace ours 1 shadows")
foreach ($round in 1..$Rounds) { foreach ($scene in $scenes) { foreach ($driver in "vulkan", "d3d12") {
    $picture = "$PSScriptRoot/$driver-$($scene -replace ' ', '-').png"
    & $Godot --path $PSScriptRoot --gpu-profile --disable-vsync --position 12000,12000 --rendering-driver $driver --script bench.gd -- ($scene -split " ") $picture 2>&1 |
        ForEach-Object { "$_" } | Select-String "BENCH|ERROR|WARNING"
} } }
