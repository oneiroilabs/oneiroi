# Many entities in Bevy

What drawing many entities costs in the Bevy plugin, before and after a change.
Newest first. The scenes are in the example `light_bench` on the branches
`entities-bench-main` and `entities-bench-copies`: spheres in a grid, all of one
radius or each with its own, one material.

## 2026-12-23: entities which look alike in one view (#140)

RX 7800 XT, driver 26.12.1, 2560×1440, release. `c8868ce` (main) against
`3844eb2`, starts taking turns. Medians of the medians of each start, in ms.

Vulkan, 5 starts of 500 frames each:

| Scene | Value | main | #140 |
|---|---|---|---|
| 500, sun | CPU frame | 2.972 | 1.155 |
| | GPU compute | 0.247 | 0.056 |
| | GPU main pass | 0.310 | 0.229 |
| 500, sun with shadows | CPU frame | 11.085 | 1.431 |
| | CPU preparing the camera | 0.699 | 0.007 |
| | CPU preparing the shadows | 2.271 | 0.024 |
| | GPU compute | 0.245 | 0.055 |
| | GPU main pass | 0.374 | 0.318 |
| | GPU compute for shadows | 0.917 | 0.070 |
| | GPU shadow maps | 1.206 | 0.303 |
| 500 which all differ, sun with shadows | CPU frame | 11.225 | 1.477 |
| | CPU preparing the camera | 0.699 | 0.009 |
| | CPU preparing the shadows | 2.254 | 0.032 |
| | GPU compute | 0.247 | 0.055 |
| | GPU main pass | 0.382 | 0.327 |
| | GPU compute for shadows | 0.921 | 0.070 |
| | GPU shadow maps | 1.207 | 0.309 |
| 500, sun and lamp with shadows | CPU frame | 25.009 | 2.842 |
| | GPU compute | 0.254 | 0.057 |
| | GPU main pass | 0.453 | 0.419 |
| | GPU compute for shadows | 3.946 | 0.095 |
| | GPU shadow maps | 3.098 | 0.574 |
| 2000, sun with shadows | CPU frame | 50.086 | 2.645 |
| | GPU compute | 0.938 | 0.062 |
| | GPU main pass | 1.273 | 0.337 |
| | GPU compute for shadows | 3.765 | 0.085 |
| | GPU shadow maps | 4.893 | 0.445 |
| 2000 which all differ, sun with shadows | CPU frame | 49.932 | 2.956 |
| | GPU compute | 0.947 | 0.062 |
| | GPU main pass | 1.281 | 0.385 |
| | GPU compute for shadows | 3.782 | 0.086 |
| | GPU shadow maps | 4.911 | 0.531 |
| One which fills the picture, sun | CPU frame | 1.093 | 1.110 |
| | GPU main pass | 0.206 | 0.207 |
| One which fills the picture, sun with shadows | CPU frame | 1.208 | 1.211 |
| | GPU main pass | 0.293 | 0.293 |
| | GPU shadow maps | 0.091 | 0.091 |

The same meshes of Bevy take 1.281 ms of CPU for 500 and 1.631 ms for 2000 (3
starts).

DX12 with FXC, 2 starts of 300 frames each after 100 s of warming up:

| Scene | Value | main | #140 |
|---|---|---|---|
| 500, sun with shadows | CPU frame | 60.437 | 1.793 |
| | GPU compute | 5.595 | 0.049 |
| | GPU main pass | 5.873 | 0.682 |
| | GPU compute for shadows | 22.932 | 0.103 |
| | GPU shadow maps | 22.511 | 0.181 |
| 500 which all differ, sun with shadows | CPU frame | 60.531 | 1.802 |
| | GPU compute | 5.580 | 0.053 |
| | GPU main pass | 5.881 | 0.701 |
| | GPU compute for shadows | 22.896 | 0.108 |
| | GPU shadow maps | 22.537 | 0.192 |

No pass got slower by more than starts differ, so there are no captures. The clock
of the GPU was not fixed.
