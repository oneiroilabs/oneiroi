# Surfaces in Godot 4.8

What drawing our surfaces through Godot's own passes costs. Newest first. The
scenes are in `oneiroi-godot-spike/project/bench.gd` on the branch
`claude/project-thread-ehlzpv`.

## 2026-12-23: the prototype

RX 7800 XT, driver 32.0.32031.5009, Godot 4.8 stable, Forward+, 2560×1440,
release. `6990f8e`, 3 starts of 300 frames each, scenes and drivers taking turns.
Medians of the medians of each start, in ms. "Detail" is our compute pass, which is
not part of what Godot calls the time of the viewport. A dash is 0.03 ms or less.

| Scene, sun with shadows | Driver | Frame | CPU viewport | GPU viewport | Detail | Depth | Shadow maps | Opaque |
|---|---|---|---|---|---|---|---|---|
| Nothing | Vulkan | 0.426 | 0.057 | 0.106 | - | - | - | - |
| | D3D12 | 0.294 | 0.054 | 0.116 | - | - | - | - |
| One sphere which fills the picture, no shadows | Vulkan | 0.431 | 0.043 | 0.225 | - | - | - | 0.174 |
| | D3D12 | 0.474 | 0.044 | 0.315 | - | - | - | 0.232 |
| The same as a mesh of Godot | Vulkan | 0.431 | 0.042 | 0.236 | - | - | - | 0.184 |
| | D3D12 | 0.464 | 0.041 | 0.311 | - | - | - | 0.232 |
| 500 spheres | Vulkan | 0.886 | 0.066 | 0.747 | - | 0.124 | 0.266 | 0.273 |
| | D3D12 | 0.991 | 0.074 | 0.813 | - | 0.129 | 0.266 | 0.325 |
| 500 meshes of Godot | Vulkan | 1.120 | 0.131 | 0.986 | - | 0.232 | 0.272 | 0.398 |
| | D3D12 | 1.204 | 0.133 | 1.034 | - | 0.233 | 0.265 | 0.445 |
| 2000 spheres | Vulkan | 0.655 | 0.063 | 0.479 | - | 0.073 | 0.131 | 0.202 |
| | D3D12 | 0.709 | 0.065 | 0.540 | - | 0.077 | 0.128 | 0.251 |
| 2000 meshes of Godot | Vulkan | 2.774 | 0.299 | 2.579 | - | 0.747 | 0.381 | 1.350 |
| | D3D12 | 2.813 | 0.310 | 2.622 | - | 0.753 | 0.379 | 1.364 |
| 1 fence | Vulkan | 0.514 | 0.100 | 0.236 | - | - | 0.068 | 0.078 |
| | D3D12 | 0.439 | 0.098 | 0.236 | - | - | 0.056 | 0.077 |
| 400 fences | Vulkan | 1.847 | 0.091 | 1.515 | 0.188 | 0.454 | 0.457 | 0.520 |
| | D3D12 | 1.904 | 0.098 | 1.295 | 0.419 | 0.359 | 0.357 | 0.495 |
| Palace | Vulkan | 1.660 | 0.161 | 1.462 | - | 0.186 | 0.722 | 0.500 |
| | D3D12 | 1.663 | 0.173 | 1.408 | 0.059 | 0.161 | 0.576 | 0.581 |

- Copies of one graph share their draws, as in Bevy. Entities which look
  different are not measured.
- 500 spheres take longer than 2000 because the camera is closer: they are drawn
  with grids of 32 by 32, the 2000 with 12 by 12. The prototype has only four grids.
- A mesh of Godot has 4224 triangles at any distance, it has no levels of detail here.
- Both drivers draw the same picture: at most 3 pixels differ by more than 8 of 255.
- Browser, Discord and Spotify were open, using at most 2 % of the GPU.
