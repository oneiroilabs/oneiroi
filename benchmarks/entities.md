# Many entities in Bevy

What drawing many entities costs in the Bevy plugin, before and after a change.
Newest first. The scenes are in the example `light_bench` on the branches
`entities-bench-main` and `entities-bench-copies`, with colours on
`colours-bench-main` and `colours-bench-colours`, with trees on `trees-bench-main`
and `trees-bench-places`, with one detail per copy on `copies-bench-main` and
`copies-bench-copies`, and with most of them out of the picture on `boxes-bench-main`
and `boxes-bench-boxes`: spheres in a grid, all of one radius, each with its own,
each in its own colour, or each stretched another way. A tree is a trunk with 64
leaves, which are copies on points.

## 2026-12-24: what no view sees is left out (#202)

RX 7800 XT, Vulkan, 2560×1440, release, the clock held. `a132cee` (main) against `35d640b`,
3 starts each taking turns, medians of the medians of each start in ms. 500 entities and a sun with
shadows. The camera is above all of them, among them, or looks away from them. "Alone"
have a view each, as if their materials were built differently. The others share one.

| Scene | CPU frame | CPU camera | CPU shadows | compute | main pass | compute for shadows | shadow maps |
|---|---|---|---|---|---|---|---|
| Above, alone | 14.448 → 10.138 | 0.798 → 0.812 | 2.886 → 1.847 | 0.207 → 0.204 | 0.290 → 0.286 | 0.773 → 0.488 | 1.087 → 0.739 |
| Among, alone | 14.289 → 8.896 | 0.804 → 0.231 | 2.858 → 1.828 | 0.462 → 0.069 | 0.389 → 0.348 | 0.781 → 0.493 | 1.150 → 0.777 |
| Away, alone | 14.257 → 3.859 | 0.820 → 0.023 | 2.891 → 0.645 | 0.517 → 0 | 0.244 → 0 | 0.765 → 0.194 | 1.033 → 0.276 |
| Above, spheres | 1.858 → 1.815 | 0.013 → 0.013 | 0.034 → 0.038 | 0.052 → 0.052 | 0.209 → 0.209 | 0.066 → 0.066 | 0.249 → 0.249 |
| Among, spheres | 1.806 → 1.820 | 0.013 → 0.016 | 0.032 → 0.035 | 0.050 → 0.050 | 0.361 → 0.361 | 0.066 → 0.065 | 0.288 → 0.288 |
| Away, spheres | 1.824 → 1.723 | 0.013 → 0.013 | 0.032 → 0.055 | 0.038 → 0 | 0.001 → 0 | 0.063 → 0.060 | 0.072 → 0.063 |
| Above, trees | 1.872 → 1.833 | 0.016 → 0.017 | 0.041 → 0.045 | 0.055 → 0.056 | 0.231 → 0.232 | 0.101 → 0.101 | 0.557 → 0.557 |
| Among, trees | 2.027 → 2.033 | 0.015 → 0.020 | 0.041 → 0.044 | 0.074 → 0.076 | 0.739 → 0.739 | 0.118 → 0.120 | 0.656 → 0.656 |
| Away, trees | 1.970 → 1.728 | 0.018 → 0.013 | 0.040 → 0.062 | 0.041 → 0 | 0.002 → 0 | 0.078 → 0.072 | 0.179 → 0.170 |

- Seen from above everything is in the picture, but not in every shadow map.
- What shares a view gains only once none of it is seen. Looking for that costs up to
  0.02 ms for each camera or all shadow maps, which no whole frame shows.
- **A trap:** Bevy keeps the last time of a pass which does not run anymore. The first series added
  those up, and the shadow maps looked 0.32 ms slower in half of the starts.

## 2026-12-23: one detail per copy (#179)

RX 7800 XT, driver 26.12.1, Vulkan, 2560×1440, release, the clock held. `18edb01` (main)
against `64fbe1e` (one detail per copy) and `6256b5f` (and an index buffer), 3 starts each
taking turns, medians in ms on the GPU. All scenes are of trees.

| Scene | Value | main | One detail | And indices |
|---|---|---:|---:|---:|
| 500, sun | compute | 0.257 | 0.079 | 0.058 |
| | main pass | 0.525 | 0.323 | 0.151 |
| | all | 0.895 | 0.514 | 0.322 |
| 500, sun with shadows | compute | 0.258 | 0.075 | 0.055 |
| | main pass | 0.591 | 0.417 | 0.229 |
| | compute for shadows | 0.638 | 0.152 | 0.102 |
| | shadow maps | 0.911 | 0.647 | 0.554 |
| | all | 2.514 | 1.404 | 1.053 |
| 2000, sun with shadows | compute | 0.963 | 0.143 | 0.060 |
| | main pass | 1.910 | 1.084 | 0.435 |
| | compute for shadows | 2.122 | 0.260 | 0.113 |
| | shadow maps | 2.166 | 1.406 | 1.210 |
| | all | 7.279 | 3.008 | 1.931 |
| One fills the picture, sun with shadows | all | 0.969 | 0.972 | 0.907 |

- **With the clock free the shadow maps of 500 trees looked 19 to 29% slower.** They are
  39% faster: the card clocks lower when it has less to do. Compare builds with the
  clock held.

## 2026-12-23: trees and stretched entities in one view (#148)

RX 7800 XT, driver 26.12.1, 2560×1440, release, a sun with shadows. `8716b56` (main)
against `b724dc9`, starts taking turns. Medians of the medians of each start, in ms.

Vulkan, 5 starts, what shares a view now:

| Scene | Value | main | #148 |
|---|---|---|---|
| 500 trees | CPU frame | 35.609 | 1.722 |
| | CPU preparing the camera | 1.772 | 0.013 |
| | CPU preparing the shadows | 6.141 | 0.040 |
| | GPU compute | 2.465 | 0.134 |
| | GPU main pass | 0.894 | 0.304 |
| | GPU compute for shadows | 9.176 | 0.328 |
| | GPU shadow maps | 3.358 | 0.504 |
| 2000 trees | CPU frame | 180.498 | 3.736 |
| | CPU preparing the camera | 7.331 | 0.033 |
| | CPU preparing the shadows | 26.939 | 0.111 |
| | GPU compute | 9.926 | 0.501 |
| | GPU main pass | 3.139 | 0.964 |
| | GPU compute for shadows | 37.393 | 1.072 |
| | GPU shadow maps | 13.822 | 1.171 |
| 500 stretched | CPU frame | 12.535 | 1.590 |
| | CPU preparing the camera | 0.689 | 0.009 |
| | CPU preparing the shadows | 2.340 | 0.031 |
| | GPU compute | 0.276 | 0.056 |
| | GPU main pass | 0.368 | 0.304 |
| | GPU compute for shadows | 0.949 | 0.072 |
| | GPU shadow maps | 1.215 | 0.311 |

What shared one before, or is on its own. **Bold** where every start was slower than
every start of main:

| Scene | Value | main | #148 |
|---|---|---|---|
| 500 which look alike | CPU frame | 1.643 | 1.662 |
| | GPU compute | 0.055 | **0.056** |
| | GPU main pass | 0.319 | **0.325** |
| | GPU compute for shadows | 0.070 | **0.073** |
| | GPU shadow maps | 0.304 | **0.305** |
| 2000 which look alike | CPU frame | 2.922 | 2.981 |
| | CPU preparing the shadows | 0.076 | **0.089** |
| | GPU compute | 0.062 | **0.063** |
| | GPU main pass | 0.338 | **0.346** |
| | GPU compute for shadows | 0.085 | **0.088** |
| | GPU shadow maps | 0.447 | **0.450** |
| 500 in other colours | CPU frame | 1.837 | 1.784 |
| | CPU preparing the shadows | 0.035 | **0.040** |
| | GPU compute | 0.055 | 0.056 |
| | GPU main pass | 0.346 | 0.352 |
| | GPU compute for shadows | 0.070 | **0.074** |
| | GPU shadow maps | 0.301 | 0.304 |
| One tree which fills the picture | CPU frame | 1.369 | 1.393 |
| | GPU compute | 0.061 | 0.060 |
| | GPU main pass | 0.547 | 0.541 |
| One sphere which fills the picture | CPU frame | 1.270 | 1.278 |
| | GPU compute | 0.049 | 0.049 |
| | GPU main pass | 0.293 | 0.294 |

DX12 with FXC, 2 starts:

| Scene | Value | main | #148 |
|---|---|---|---|
| 500 trees | CPU frame | 163.734 | 2.256 |
| | GPU compute | 14.406 | 0.267 |
| | GPU main pass | 12.366 | 0.754 |
| | GPU compute for shadows | 63.315 | 0.644 |
| | GPU shadow maps | 48.819 | 0.440 |
| 500 which look alike | CPU frame | 2.098 | 1.902 |
| | GPU compute | 0.071 | 0.064 |
| | GPU main pass | 0.766 | 0.707 |
| | GPU compute for shadows | 0.131 | 0.126 |
| | GPU shadow maps | 0.214 | 0.202 |

- **All that shared a view before takes 0.01 ms longer on the GPU**, 1.5%. Each copy
  has a whole transform of 14 words and which value it shows, where it had a row of 10.
- **The clock of the GPU was not fixed.** With trees, passes this does not touch took
  half as long as on main, so part of what the GPU gains there is its clock.
- **With trees, 4 to 14% more pixels are shaded.** Why was not looked into. The leaves of
  all trees are drawn in another order now, and nothing sorts them by distance.
- **The editor's scenes** (`oneiroi-perf check`) were as fast as on main but for culling
  the copies of the palace, 52.6 to 55.1 µs. The shader could also cull copies in Bevy,
  and took 30 registers instead of 20 for it (captures). It is two shaders since.

## 2026-12-23: entities whose materials differ in values in one view (#143)

RX 7800 XT, driver 26.12.1, 2560×1440, release. `1e8f43b` (main) against
`29b0229`, starts taking turns. Medians of the medians of each start, in ms.

Vulkan, 5 starts:

| Scene | Value | main | #143 |
|---|---|---|---|
| 500 in other colours, sun with shadows | CPU frame | 12.635 | 1.618 |
| | CPU preparing the camera | 0.958 | 0.016 |
| | CPU preparing the shadows | 2.855 | 0.031 |
| | GPU compute | 0.245 | 0.055 |
| | GPU main pass | 0.375 | 0.347 |
| | GPU compute for shadows | 0.919 | 0.070 |
| | GPU shadow maps | 1.211 | 0.302 |
| 2000 in other colours, sun with shadows | CPU frame | 56.054 | 3.883 |
| | CPU preparing the camera | 4.271 | 0.065 |
| | CPU preparing the shadows | 12.724 | 0.096 |
| | GPU compute | 0.940 | 0.062 |
| | GPU main pass | 1.293 | 0.370 |
| | GPU compute for shadows | 3.776 | 0.086 |
| | GPU shadow maps | 5.002 | 0.452 |
| 500 which look alike, sun with shadows | CPU frame | 1.459 | 1.435 |
| | GPU compute | 0.055 | 0.055 |
| | GPU main pass | 0.317 | 0.319 |
| | GPU compute for shadows | 0.070 | 0.070 |
| | GPU shadow maps | 0.303 | 0.303 |
| 500 of other sizes, sun with shadows | CPU frame | 1.477 | 1.475 |
| | GPU compute | 0.055 | 0.055 |
| | GPU main pass | 0.327 | 0.327 |
| | GPU compute for shadows | 0.071 | 0.070 |
| | GPU shadow maps | 0.309 | 0.309 |
| One which fills the picture, sun | CPU frame | 1.101 | 1.088 |
| | GPU compute | 0.052 | 0.052 |
| | GPU main pass | 0.207 | 0.207 |
| The same, and a hidden one in another colour | CPU frame | 1.082 | 1.099 |
| | GPU compute | 0.051 | **0.064** |
| | GPU main pass | 0.246 | **0.261** |
| The same two, sun with shadows | CPU frame | 1.224 | 1.217 |
| | GPU compute | 0.051 | **0.064** |
| | GPU main pass | 0.337 | **0.370** |
| | GPU compute for shadows | 0.043 | **0.065** |
| | GPU shadow maps | 0.092 | **0.098** |

DX12 with FXC, 2 starts, while a video played on the same GPU:

| Scene | Value | main | #143 |
|---|---|---|---|
| 500 in other colours, sun with shadows | CPU frame | 67.903 | 2.518 |
| | GPU compute | 6.033 | 0.064 |
| | GPU main pass | 5.987 | 1.006 |
| | GPU compute for shadows | 25.075 | 0.141 |
| | GPU shadow maps | 24.038 | 0.232 |

Bold is what got slower by more than starts differ: only where few entities share
a view, 0.07 ms in all with shadows. Captures of that scene with both builds (main
to #143, their clocks differ from the ones above):

- **Main pass, 212 to 229 µs:** a pixel reads its values from buffers, 12 loads for
  each wave of the pixel shader instead of 6, and waits for where they are before
  it can read them. That is 145 of 3,707 clocks more for a wave. Nearly all loads
  hit the first cache. It explains 4 of the 8 %. The rest is not explained by a
  number of its own: the memory unit is busy for 78 % of the pass instead of 68 %,
  and the mesh shader runs 448 instead of 380 instructions for each wave.
- **Compute:** copies are culled first, which two views of one entity each have no
  need of. With its clears that is about 12 µs for the shadows and 5 µs for the
  camera. Splitting patches takes 2 µs more in each.
- **Shadow maps:** 0.5 to 1 µs more for each cascade. The mesh shader for copies
  takes 36 vector registers instead of 30.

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
