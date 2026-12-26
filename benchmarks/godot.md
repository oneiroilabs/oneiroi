# Surfaces in Godot 4.8

What drawing our surfaces through Godot's own passes costs. Newest first.
`oneiroi-godot/check/bench.ps1` runs the scenes of `bench.gd` next to it. Those of the
prototype are in `oneiroi-godot-spike/project` on the branch
`claude/project-thread-ehlzpv`.

## 2026-12-26: a block and its places (#229)

RX 7800 XT, 2560×1440, release, the clock held, shadows on and the camera moving. `01b1edc` (main
47d2a4b with the scenes) against `63654f3`, 3 starts each taking turns, medians of the GPU time of the
viewport in ms, within 0.03 ms of each other. `bench.gd -- forest20-across ours 1 shadows moving`.

| Scene | Vulkan | | D3D12 | | video memory (Vulkan), MiB |
|---|---|---|---|---|---|
| Forest of 400 trees, across | 17.67 → 14.99 | -15% | 16.99 → 16.04 | -6% | 1315 → 1014 |
| The same, inside | 83.93 → 56.55 | -33% | 80.52 → 61.14 | -24% | 1315 → 1014 |
| The same, overview | 7.37 → 6.48 | -12% | 7.20 → 6.85 | -5% | 1315 → 1014 |
| City of 9 million bricks, inside | 68.96 → 43.77 | -37% | 65.09 → 44.97 | -31% | 2377 → 691 |
| The same, overview | 22.44 → 23.40 | +4% | 21.15 → 23.48 | +11% | 2377 → 691 |
| Meadow | 10.28 → 9.95 | -3% | 10.09 → 10.25 | +2% | 397 → 397 |
| Palace | 1.07 → 1.07 | same | 1.28 → 1.29 | +1% | 175 → 175 |

- **Main had too little room for these scenes.** It leaves out the bricks of far houses and the
  leaves of the nearest trees with their shadows, so the numbers from inside do not compare the
  same picture.
- **The city from above is slower** because 14% more of it is drawn: 585,468 instead of 511,779
  pieces. With D3D12 keeping bricks in their wall adds as much again.
- Larger ones, before bricks stayed in their wall (`997e660`), Vulkan and D3D12: a forest of 2500
  trees from inside 126.85 and 121.27 ms, a city of a billion bricks from inside 225.59 and 212.28.

### Keeping enlarged copies in the planes of their surfaces

What `settle.wgsl` costs against `997e660`, which does without it and has bricks over the
windows. Vulkan, ms:

| Scene | without | normal of every vertex (`6d0650a`) | twice in a branch (`51be60b`) | only thick shapes, once (`63654f3`) |
|---|---|---|---|---|
| Meadow | 10.29 | 10.95 | 10.32 | 9.95 |
| Forest, across | 16.27 | 17.76 | 18.64 | 14.99 |
| Forest, inside | 61.65 | 69.35 | 67.72 | 56.55 |
| City, inside | 42.09 | 43.91 | 48.96 | 43.77 |
| City, overview | 23.50 | 23.52 | 29.54 | 23.40 |

- From captures: the shader which writes depth had 1554 instructions and 164 vector registers
  without, and 2559 and 183 with the normal of every vertex, almost all of them outside of the
  branch.
- The same without the step but with the new way into the view, `skip_vertex_transform`, was 1 to 3%
  faster than before.
- With D3D12 the last one still takes 1 to 3% longer in the meadow and the forest than without,
  and 13% in the city from inside. Why was not looked into: the captures are from Vulkan.

## 2026-12-26: a budget for a frame (#228)

RX 7800 XT, Godot 4.8 stable, Forward+, 2560×1440, release, `706b33e`. Medians in ms.

### With a budget

The clock free, as in a game. `bench.gd -- meadow ours 1 shadows moving budget=<ms>`, 2 starts each,
which differ by up to 0.03, or 0.3 at 60 frames a second. The whole frame goes from our passes to the end of the window.

| | Driver | Budget | Whole frame | Frames over it | Triangles, camera | Triangles, shadows |
|---|---|---|---|---|---|---|
| Meadow | Vulkan | - | 5.74 | - | 3,396,228 | 2,258,162 |
| | D3D12 | - | 5.78 | - | 3,396,228 | 2,258,198 |
| Meadow | Vulkan | 4.88 | 4.36 | 2 of 300 | 2,180,000 | 1,685,000 |
| | D3D12 | 4.91 | 4.46 | 0 of 300 | 2,220,000 | 1,698,000 |
| Meadow | Vulkan | 3.44 | 3.71 | all | 1,629,296 | 1,406,000 |
| | D3D12 | 3.47 | 3.81 | all | 1,629,296 | 1,406,000 |
| Meadow, 60 frames a second | Vulkan | 16.6 | 8.65 | 0 of 300 | 3,396,228 | 2,258,162 |
| | D3D12 | 16.6 | 8.85 | 0 of 300 | 3,396,228 | 2,258,198 |
| Palace, 60 frames a second | Vulkan | 16.6 | 1.00 | 0 of 300 | 140,490 | 117,416 |
| | D3D12 | 16.6 | 1.25 | 0 of 300 | 140,490 | 117,416 |

- 3.4 ms is more than twice as coarse can hold, so it stays there, 0.3 ms over.
- At 60 frames a second the card lowers its clock and the same frame takes 8.7 instead of 5.7 ms.
  It is far enough below the budget that nothing gets coarser for it. Budgets between
  the two were not tried.

### Without one

The clock held, before is `f47c878`, 3 rounds taking turns, which spread by up to 0.07 for frames and 0.06 for the
viewport. The triangles are the same.

| | Driver | Frame | GPU viewport | CPU viewport | Detail |
|---|---|---|---|---|---|
| Meadow, moving | Vulkan | 11.03 → 11.03 | 10.29 → 10.28 | 0.300 → 0.303 | 0.455 → 0.455 |
| | D3D12 | 11.13 → 11.13 | 10.09 → 10.09 | 0.301 → 0.301 | 0.684 → 0.683 |
| Meadow, still | Vulkan | 10.50 → 10.50 | 10.27 → 10.27 | 0.300 → 0.301 | - |
| | D3D12 | 10.33 → 10.26 | 10.10 → 10.08 | 0.300 → 0.300 | - |
| Palace, moving | Vulkan | 1.453 → 1.454 | 1.073 → 1.072 | 0.219 → 0.219 | 0.109 → 0.109 |
| | D3D12 | 1.736 → 1.732 | 1.281 → 1.277 | 0.219 → 0.241 | 0.120 → 0.121 |

The CPU time of the palace with D3D12 is near 0.22 or near 0.24 in the starts of both builds, so three rounds
don't tell whether it got slower.

## 2026-12-25: one detail for each small copy (#223)

RX 7800 XT, Godot 4.8 stable, Forward+, 2560×1440, release, the clock held. Medians in ms, builds
taking turns. Detail is not part of the viewport.

### With five grids of any steps, and no draws which are never used (`28532dc`)

Before is `1ce37c8`. 3 rounds: the meadow's frames spread by up to 0.09 between them and its passes
by 0.03, those of the palace by 0.014 and 0.004.

| | Driver | Frame | GPU viewport | CPU viewport | Detail | Depth | Shadow maps | Opaque |
|---|---|---|---|---|---|---|---|---|
| Meadow, moving | Vulkan | 17.31 → 11.10 | 10.68 → 10.29 | 0.248 → 0.303 | 6.34 → 0.45 | 1.79 → 2.02 | 4.59 → 4.15 | 4.17 → 4.00 |
| | D3D12 | 17.38 → 11.14 | 10.59 → 10.09 | 0.248 → 0.300 | 6.42 → 0.68 | 1.75 → 1.96 | 4.54 → 3.98 | 4.12 → 3.98 |
| Meadow, still | Vulkan | 10.97 → 10.49 | 10.65 → 10.25 | 0.252 → 0.304 | - | 1.80 → 2.00 | 4.58 → 4.14 | 4.16 → 4.00 |
| | D3D12 | 10.84 → 10.25 | 10.57 → 10.06 | 0.251 → 0.304 | - | 1.76 → 1.93 | 4.52 → 3.98 | 4.10 → 3.98 |
| Palace, moving | Vulkan | 1.522 → 1.459 | 1.073 → 1.074 | 0.194 → 0.219 | 0.177 → 0.110 | 0.133 → 0.134 | 0.264 → 0.275 | 0.572 → 0.570 |
| | D3D12 | 1.790 → 1.739 | 1.264 → 1.279 | 0.215 → 0.218 | 0.184 → 0.121 | 0.125 → 0.130 | 0.276 → 0.300 | 0.711 → 0.704 |

| | Draws | Instances, camera | Triangles, camera | Instances, shadows | Triangles, shadows |
|---|---|---|---|---|---|
| Meadow | 195 → 256 | 431,412 → 139,198 | 2,809,620 → 3,396,228 | 444,992 → 125,886 | 1,931,264 → 2,258,162 |
| Palace | 195 → 232 | 1265 → 588 | 142,316 → 140,490 | 6280 → 603 | 107,984 → 117,416 |

- The depth pass of the meadow is slower by its 587,000 more triangles.
- The shadow maps of the palace are slower by empty draws. In captures of a build with 20 draws for
  each surface, an empty one took 0.4 µs with D3D12 and 0.13 with Vulkan, 480 instead of 179 of the
  draws of that pass were empty with D3D12, and those which were not took less time than before.
- The CPU takes up to 0.05 ms more to issue the draws.
- Our own renderer, whose culling reads the same uniforms, was compared at `db687cd`: whole frames
  of the forest and the city are within 0.3%, as much as they vary.

### With five grids, all of them drawn for every surface (`ead461f`)

Before is `24c0430`. The meadow took as long as above.

| | Driver | Frame | GPU viewport | CPU viewport | Detail | Depth | Shadow maps | Opaque |
|---|---|---|---|---|---|---|---|---|
| Palace, moving | Vulkan | 1.478 → 1.444 | 1.103 → 1.140 | 0.195 → 0.238 | 0.177 → 0.109 | 0.133 → 0.134 | 0.265 → 0.276 | 0.573 → 0.634 |
| | D3D12 | 1.797 → 1.782 | 1.265 → 1.313 | 0.215 → 0.261 | 0.184 → 0.120 | 0.125 → 0.136 | 0.276 → 0.323 | 0.712 → 0.705 |
| 500 spheres | Vulkan | 0.983 → 0.971 | 0.755 → 0.739 | 0.072 → 0.076 | 0.060 → 0.065 | 0.109 → 0.113 | 0.153 → 0.152 | 0.364 → 0.339 |
| | D3D12 | 1.132 → 1.137 | 0.850 → 0.859 | 0.079 → 0.070 | 0.072 → 0.076 | 0.109 → 0.114 | 0.148 → 0.148 | 0.441 → 0.446 |
| 500 spheres, coloured | Vulkan | 0.997 → 0.978 | 0.769 → 0.746 | 0.068 → 0.075 | 0.060 → 0.064 | 0.109 → 0.113 | 0.153 → 0.153 | 0.377 → 0.344 |
| | D3D12 | 1.140 → 1.151 | 0.864 → 0.874 | 0.072 → 0.074 | 0.073 → 0.076 | 0.109 → 0.114 | 0.148 → 0.148 | 0.454 → 0.460 |

### With three grids of steps, powers of two (`166e9ec`)

Before is `24c0430`.

| | Driver | Frame | GPU viewport | CPU viewport | Detail | Depth | Shadow maps | Opaque |
|---|---|---|---|---|---|---|---|---|
| Meadow, moving | Vulkan | 17.31 → 13.63 | 10.66 → 12.52 | 0.249 → 0.285 | 6.33 → 0.82 | 1.79 → 2.72 | 4.59 → 4.91 | 4.16 → 4.77 |
| | D3D12 | 17.38 → 13.76 | 10.58 → 12.28 | 0.250 → 0.283 | 6.42 → 1.04 | 1.75 → 2.59 | 4.54 → 4.78 | 4.11 → 4.73 |
| Meadow, still | Vulkan | 10.97 → 12.69 | 10.66 → 12.45 | | - | 1.80 → 2.68 | 4.59 → 4.91 | 4.16 → 4.77 |
| | D3D12 | 10.77 → 12.54 | | | - | | | |
| Palace, moving | Vulkan | 1.505 → 1.472 | | | 0.177 → 0.127 | | 0.265 → 0.281 | |
| | D3D12 | 1.787 → 1.758 | | | 0.184 → 0.130 | | 0.276 → 0.310 | |
| 500 spheres | Vulkan | 1.001 → 0.981 | | | | | | |
| | D3D12 | 1.118 → 1.128 | | | | | | |

- The camera's passes of the meadow got 52% more triangles (2.81 → 4.26 million), the shadows
  36% (1.93 → 2.63). In captures both builds draw about 1.6 triangles a nanosecond in the depth
  pass with about 200 waves in flight, so it is the fixed hardware for triangles which limits
  it, not the vertices. Rounding up to one of only three grids is where they come from.

## 2026-12-24: boxes around values (#202)

RX 7800 XT, Godot 4.8 stable, Forward+, Vulkan, 2560×1440, release, the clock held. Before is
`a132cee`, after `35d640b`. Medians of 3 rounds in ms, builds taking turns. "Away" has all of it
behind the camera.

| Moving | Frame | GPU viewport | CPU viewport | Detail | Shadow maps |
|---|---|---|---|---|---|
| Meadow | 19.876 → 19.773 | 12.704 → 12.698 | 0.354 → 0.387 | 6.792 → 6.741 | 5.437 → 5.388 |
| Meadow, away | 0.932 → 0.926 | 0.143 → 0.143 | 0.055 → 0.058 | 0.574 → 0.573 | under 0.05 |
| Palace | 1.608 → 1.574 | 1.216 → 1.179 | 0.230 → 0.209 | 0.189 → 0.190 | 0.411 → 0.375 |
| Palace, away | 0.635 → 0.585 | 0.101 → 0.101 | 0.059 → 0.054 | 0.122 → 0.122 | under 0.03 |

- Godot only uses the box to leave out draws. Our compute passes ("Detail") run whether
  anything is seen or not, which is most of what is left when looking away.

## 2026-12-24: no steps for the tips of blades

RX 7800 XT, Godot 4.8 stable, Forward+, 2560×1440, release. Before is `3268d70`, after
`2c054e2`. Medians of 3 rounds in ms, builds and drivers taking turns, with the clocks the
card picks itself.

| Meadow, sun with shadows | Driver | Frame | Detail | Depth | Shadow maps | Opaque |
|---|---|---|---|---|---|---|
| Moving | Vulkan | 10.131 → 9.388 | 3.332 → 3.328 | 1.123 → 0.967 | 2.827 → 2.499 | 2.450 → 2.182 |
| | D3D12 | 10.887 → 9.368 | 3.409 → 3.383 | 1.243 → 0.948 | 3.128 → 2.455 | 2.674 → 2.157 |
| Still | Vulkan | 6.932 → 6.160 | - | 1.160 → 0.999 | 2.909 → 2.549 | 2.529 → 2.247 |
| | D3D12 | 7.616 → 6.051 | - | 1.281 → 0.971 | 3.240 → 2.526 | 2.775 → 2.234 |

- Million triangles for the camera: 3.29 → 2.81 with Vulkan, 3.81 → 2.81 with D3D12. In the
  shadow maps 2.21 → 1.93 and 2.51 → 1.93. The pieces are the same.
- At most 70 of 3.7 million pixels differ by more than 8 of 255.
- Palace, 500 spheres and 500 coloured ones draw the same triangles and pixels as before, and
  no pass of them differs by more than 0.003 ms.
- The renderer of our editor draws as before (meadow across 545 → 542 µs, forest across
  2199 → 2200, palace 119 → 119, 5 starts each): small copies have one detail for the whole
  copy there, without those steps. The card did not hold its clock then, so these are not in
  `frames`.

## 2026-12-24: scattered copies

RX 7800 XT, Godot 4.8 stable, Forward+, 2560×1440, release. Before is `4293e6d`, which
leaves out what is scattered, after `f8baa38`. Medians of 3 rounds in ms, builds and drivers
taking turns. So the difference in the meadow is what its grass and flowers cost.

| Meadow | Moving, Vulkan | Moving, D3D12 | Still, Vulkan | Still, D3D12 |
|---|---|---|---|---|
| Detail | 2.035 → 3.330 | 2.013 → 3.401 | - | - |
| Depth | 0.647 → 1.122 | 0.655 → 1.244 | 0.669 → 1.154 | 0.666 → 1.279 |
| Shadow maps | 1.653 → 2.824 | 1.642 → 3.127 | 1.735 → 2.896 | 1.734 → 3.230 |
| Opaque | 1.581 → 2.447 | 1.569 → 2.670 | 1.609 → 2.523 | 1.595 → 2.765 |
| GPU viewport | 3.965 → 6.479 | 3.961 → 7.146 | 4.096 → 6.660 | 4.097 → 7.381 |
| CPU viewport | 0.175 → 0.250 | 0.175 → 0.250 | 0.175 → 0.253 | 0.175 → 0.247 |
| Frame | 6.309 → 10.145 | 6.245 → 10.891 | 4.371 → 6.943 | 4.318 → 7.610 |

| Nothing scattered, moving | Driver | Frame | Detail | Depth | Shadow maps | Opaque |
|---|---|---|---|---|---|---|
| Palace | Vulkan | 0.940 → 0.936 | 0.098 → 0.099 | 0.070 → 0.070 | 0.189 → 0.189 | 0.302 → 0.303 |
| | D3D12 | 1.128 → 1.132 | 0.105 → 0.107 | 0.077 → 0.077 | 0.268 → 0.268 | 0.370 → 0.372 |
| 500 spheres | Vulkan | 0.589 → 0.619 | 0.032 → 0.033 | 0.059 → 0.059 | 0.081 → 0.083 | 0.179 → 0.199 |
| | D3D12 | 0.682 → 0.684 | 0.043 → 0.043 | 0.060 → 0.060 | 0.090 → 0.091 | 0.246 → 0.247 |

- "Detail" is all of our passes, also those which make the copies.
- Opaque of the 500 spheres takes 11 % longer with Vulkan. This is the MultiMesh with
  transforms in two dimensions: with those in three it is 0.179 ms again. Captures show
  that the vertex shader reads one vector less, but the driver gives it 100 instead of 67
  vector registers, so 16 % fewer waves run at once. They stay, as three dimensions make
  Depth, Shadow maps and Opaque of the meadow 1 to 2 % slower on both drivers, about 0.09 ms in all, and
  need 48 instead of 32 bytes for each piece.
- D3D12 draws 3.81 million triangles in the meadow and Vulkan 3.29 million, with the same
  pieces and the same picture. Without grass both draw as many. It was the tips of blades,
  see above.

## 2026-12-24: materials which only differ in values

RX 7800 XT, Godot 4.8 stable, Forward+, 2560×1440, release. Before is `6223001`, after
`4293e6d`. Medians of 3 rounds in ms, builds and drivers taking turns.

| Scene, sun with shadows | Driver | Frame | Detail | Depth | Shadow maps | Opaque |
|---|---|---|---|---|---|---|
| One sphere, moving | Vulkan | 0.501 → 0.522 | - | 0.030 → 0.031 | - | 0.227 → 0.228 |
| | D3D12 | 0.563 → 0.560 | 0.038 → 0.038 | 0.033 → 0.033 | - | 0.273 → 0.273 |
| 500 spheres, moving | Vulkan | 0.586 → 0.586 | 0.032 → 0.032 | 0.058 → 0.059 | 0.081 → 0.081 | 0.178 → 0.178 |
| | D3D12 | 0.679 → 0.685 | 0.043 → 0.043 | 0.060 → 0.060 | 0.090 → 0.091 | 0.247 → 0.248 |
| 500 spheres, each its own color, moving | Vulkan | 19.764 → 0.588 | 2.237 → 0.032 | 1.362 → 0.059 | 2.322 → 0.081 | 1.370 → 0.180 |
| | D3D12 | fails → 0.648 | 0.041 | 0.058 | 0.082 | 0.239 |
| The same as meshes of Godot | Vulkan | 1.153 → 1.127 | - | 0.230 → 0.228 | 0.273 → 0.270 | 0.385 → 0.382 |
| | D3D12 | 1.161 → 1.168 | - | 0.229 → 0.231 | 0.266 → 0.268 | 0.434 → 0.438 |
| Palace, moving | Vulkan | 1.038 → 0.943 | 0.102 → 0.099 | 0.069 → 0.071 | 0.190 → 0.190 | 0.319 → 0.303 |
| | D3D12 | 1.156 → 1.130 | 0.108 → 0.106 | 0.077 → 0.077 | 0.276 → 0.268 | 0.379 → 0.371 |
| Meadow, moving | Vulkan | 6.359 → 6.329 | 2.033 → 2.039 | 0.646 → 0.650 | 1.661 → 1.657 | 1.633 → 1.584 |
| | D3D12 | 6.317 → 6.281 | 2.016 → 2.019 | 0.658 → 0.657 | 1.649 → 1.652 | 1.614 → 1.578 |
| Meadow, still | Vulkan | 4.406 → 4.365 | - | 0.668 → 0.669 | 1.748 → 1.735 | 1.665 → 1.608 |
| | D3D12 | 4.366 → 4.318 | - | 0.671 → 0.667 | 1.741 → 1.734 | 1.644 → 1.598 |

- Before, 500 colors did not work at all with D3D12: every node bound its own buffers, for
  which the descriptor heap of Godot has no room.
- Draws: 7500 → 15 for the colored spheres, 165 → 120 in the meadow, 225 → 195 in the palace.
- No pass got more than 3 % slower, so nothing was captured. The frame of one sphere on
  Vulkan is 0.02 ms longer while its passes are the same, which was not looked into. The
  frames of the palace before were noisy: go by its passes.

## 2026-12-24: nodes which look alike are one draw

RX 7800 XT, Godot 4.8 stable, Forward+, 2560×1440, release, sun with shadows, camera
moving. `7dafd4a`, medians of 3 starts, in ms, Vulkan / D3D12. Before is `fc865a6`, where
each node had draws of its own. A dash is 0.03 ms or less.

| Scene | Frame | CPU viewport | GPU viewport | Detail | Depth | Shadow maps | Opaque | Draws |
|---|---|---|---|---|---|---|---|---|
| Nothing | 0.334 / 0.248 | 0.052 / 0.052 | 0.080 / 0.092 | - | - | - | - | |
| 500 nodes with a sphere, before | 16.827 / 22.751 | 4.786 / 4.991 | 5.168 / 5.646 | 1.548 / 1.695 | 1.367 / 1.479 | 2.310 / 2.501 | 1.364 / 1.495 | 7500 |
| 500 nodes with a sphere | 0.637 / 0.687 | 0.066 / 0.068 | 0.419 / 0.496 | 0.032 / 0.041 | 0.059 / 0.058 | 0.130 / 0.125 | 0.179 / 0.232 | 15 |
| The same, all nodes moving | 0.752 / 0.769 | 0.066 / 0.071 | 0.418 / 0.495 | 0.032 / 0.040 | 0.058 / 0.058 | 0.129 / 0.124 | 0.177 / 0.231 | 15 |
| 500 meshes of Godot | 1.146 / 1.181 | 0.134 / 0.142 | 0.961 / 1.031 | - | 0.234 / 0.231 | 0.273 / 0.265 | 0.397 / 0.446 | 2 |
| The same, all nodes moving | 1.147 / 1.177 | 0.136 / 0.134 | 0.964 / 1.028 | - | 0.234 / 0.231 | 0.274 / 0.264 | 0.398 / 0.444 | 2 |
| 2000 nodes with a sphere | 0.665 / 0.726 | 0.063 / 0.063 | 0.427 / 0.518 | 0.050 / 0.058 | 0.071 / 0.068 | 0.103 / 0.101 | 0.201 / 0.267 | 15 |
| 2000 meshes of Godot | 2.772 / 2.766 | 0.264 / 0.271 | 2.546 / 2.596 | - | 0.744 / 0.752 | 0.378 / 0.377 | 1.352 / 1.367 | 2 |
| One sphere which fills the picture, no shadows | 0.517 / 0.561 | 0.043 / 0.042 | 0.299 / 0.373 | - / 0.038 | 0.030 / 0.033 | - | 0.225 / 0.272 | 15 |
| The same as a mesh of Godot | 0.416 / 0.457 | 0.039 / 0.039 | 0.235 / 0.311 | - | - | - | 0.183 / 0.233 | 1 |

- A mesh of Godot has 4224 triangles at any distance, it has no levels of detail here.

A single node reads its place from the table as well. What that costs, `76d419d` without
and `3d8f3fb` with the table, medians of 3 starts taking turns, the same triangles:

| Scene | | Frame | CPU viewport | GPU viewport | Detail | Depth | Shadow maps | Opaque |
|---|---|---|---|---|---|---|---|---|
| Palace, camera moving | without | 1.059 / 1.201 | 0.298 / 0.298 | 0.631 / 0.798 | 0.105 / 0.113 | 0.069 / 0.065 | 0.188 / 0.266 | 0.318 / 0.382 |
| | with | 0.938 / 1.166 | 0.249 / 0.246 | 0.666 / 0.807 | 0.102 / 0.108 | 0.069 / 0.077 | 0.222 / 0.274 | 0.320 / 0.378 |
| Palace, still | without | 0.788 / 0.964 | 0.294 / 0.291 | 0.660 / 0.812 | - | 0.069 / 0.113 | 0.185 / 0.237 | 0.356 / 0.381 |
| | with | 0.782 / 0.912 | 0.247 / 0.243 | 0.661 / 0.761 | - | 0.069 / 0.091 | 0.189 / 0.218 | 0.351 / 0.376 |
| Meadow, camera moving | without | 6.202 / 6.160 | 0.322 / 0.304 | 4.030 / 3.954 | 1.978 / 1.927 | 0.642 / 0.666 | 1.711 / 1.592 | 1.602 / 1.591 |
| | with | 6.342 / 6.500 | 0.224 / 0.224 | 4.100 / 4.211 | 2.069 / 2.040 | 0.651 / 0.730 | 1.720 / 1.749 | 1.652 / 1.625 |
| Meadow, still | without | 4.350 / 4.201 | 0.303 / 0.303 | 4.190 / 4.033 | - | 0.659 / 0.638 | 1.771 / 1.630 | 1.638 / 1.616 |
| | with | 4.341 / 4.449 | 0.220 / 0.220 | 4.192 / 4.283 | - | 0.661 / 0.689 | 1.754 / 1.780 | 1.672 / 1.656 |

- The meadow loses 5 % of Detail, and with D3D12 about 10 % of Depth and Shadow maps.
- Captures show why: with the place read before the words of the shape, the D3D12 driver
  loads those words in groups of 5 instead of 8, so a wave waits 20 times for more than
  70 clocks instead of 14 times. With Vulkan the groups stay as they were.
- `17b6161` reads the place last, which brings the groups of 8 back. What is left are the
  instructions for the place, about 50 of 1050 in a vertex, with both drivers.

Meadow, medians of 3 starts, all taking turns:

| Order | | Detail | Depth | Shadow maps | Opaque |
|---|---|---|---|---|---|
| No table (`76d419d`) | moving | 1.958 / 1.909 | 0.647 / 0.640 | 1.650 / 1.589 | 1.599 / 1.579 |
| | still | - | 0.655 / 0.636 | 1.743 / 1.634 | 1.633 / 1.611 |
| Place before the shape (`3d8f3fb`) | moving | 2.071 / 2.013 | 0.653 / 0.697 | 1.679 / 1.756 | 1.651 / 1.617 |
| | still | - | 0.669 / 0.698 | 1.793 / 1.840 | 1.677 / 1.648 |
| Place last (`17b6161`) | moving | 2.069 / 2.022 | 0.652 / 0.665 | 1.682 / 1.660 | 1.650 / 1.624 |
| | still | - | 0.654 / 0.659 | 1.752 / 1.705 | 1.677 / 1.665 |
| Place first of all | moving | 2.071 / 2.028 | 0.654 / 0.674 | 1.705 / 1.677 | 1.650 / 1.632 |
| | still | - | 0.652 / 0.664 | 1.754 / 1.719 | 1.680 / 1.667 |

Our own renderer shares these shaders and did not change: `7dafd4a` against main
(`be3ead0`), 8 frames of `oneiroi-perf check` with held clocks within 0.3 %, and none of
the 116 edits of `oneiroi-bench`.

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

## Clicking a surface and the table of values

2026-12-25, RX 7800 XT, at 1613a89. The click is a debug build with the meadow at 1280x720.

| Milliseconds | Vulkan | D3D12 |
|---|---|---|
| First click after a start, compiled then | 100 to 102 | 180 to 187 |
| The same in an idle editor, compiled before | 0.5 | 0.6 |
| Later clicks | 0.3 to 0.4 | 0.3 to 0.5 |
| Until the answer, 2 to 3 frames | 5 to 7 | 5 to 7 |
| Frame of the editor, table closed (debug) | 0.61 | 0.51 to 0.52 |
| Table open, 15120 rows (debug) | 0.63 and 0.75 | 0.54 |

The table on its thread, release build, the whole graph:

| | Meadow | Palace |
|---|---|---|
| First answer | 3.1 to 4.0 ms | 3.4 to 3.5 ms |
| After one changed number | 2.3 to 2.5 ms | 2.7 to 2.8 ms |
| Of that on the thread which asks | 0.15 ms | 0.2 to 0.26 ms |
| Most memory of the process, 7 MiB before | 17 MiB | 11 MiB |

A number which changes nothing in the table takes almost as long as one which does, so most of
it is not the kernels. Where it goes was not measured.
