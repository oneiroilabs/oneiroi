# Surfaces in Godot 4.8

What drawing our surfaces through Godot's own passes costs. Newest first.
`oneiroi-godot/check/bench.ps1` runs the scenes of `bench.gd` next to it. Those of the
prototype are in `oneiroi-godot-spike/project` on the branch
`claude/project-thread-ehlzpv`.

## 2026-12-24: shadows as coarse as what the camera sees

RX 7800 XT, Godot 4.8 stable, Forward+, 2560×1440, release, a node for each graph, sun
with shadows. In ms, Vulkan / D3D12. Before is `fc865a6` (3 starts), where all that throws
shadows is as fine as its closest part, after is `76d419d` (2 starts). A dash is 0.03 ms or
less.

| Scene | | Frame | GPU viewport | Detail | Depth | Shadow maps | Opaque |
|---|---|---|---|---|---|---|---|
| Fence, camera moving | before | 0.639 / 0.601 | 0.267 / 0.305 | 0.069 / 0.053 | - / 0.052 | 0.082 / 0.105 | 0.071 / 0.066 |
| | after | 0.622 / 0.570 | 0.202 / 0.283 | 0.063 / 0.053 | - / 0.048 | 0.050 / 0.095 | 0.062 / 0.062 |
| Palace, camera moving | before | 3.197 / 3.239 | 2.809 / 2.826 | 0.107 / 0.114 | 0.073 / 0.074 | 2.343 / 2.265 | 0.329 / 0.393 |
| | after | 1.041 / 1.142 | 0.631 / 0.780 | 0.105 / 0.110 | 0.069 / 0.064 | 0.188 / 0.257 | 0.317 / 0.377 |
| Meadow, camera moving | before | 27.480 / 27.052 | 23.164 / 22.792 | 3.989 / 3.909 | 0.706 / 0.701 | 20.689 / 20.334 | 1.667 / 1.653 |
| | after | 6.457 / 6.278 | 4.165 / 4.043 | 1.972 / 1.911 | 0.687 / 0.671 | 1.750 / 1.665 | 1.633 / 1.606 |
| Meadow, still | before | 23.335 / 22.919 | 23.041 / 22.699 | - | 0.666 / 0.652 | 20.652 / 20.321 | 1.643 / 1.616 |
| | after | 4.313 / 4.219 | 4.053 / 4.011 | - | 0.643 / 0.646 | 1.699 / 1.668 | 1.631 / 1.602 |

- Triangles which throw shadows: palace 2.3 million before, 0.14 million after. Meadow
  2.5 million before, 1.3 million after. The camera sees 0.14 and 2.0 million. The meadow
  gains more than its triangles say. Why was not looked into with a capture.
- What throws shadows may be off by a pixel here. With half a pixel, like for what is
  seen, the shadow maps of the meadow take 2.44 / 2.56 ms with 47 % more triangles
  (`7dafd4a`).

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
