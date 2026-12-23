# Baking materials

What materials cost live and baked, and what their prices in the cost model
(`Prices::REFERENCE` in `oneiroi-core/src/material/bake.rs`, `noise_cost` in
`oneiroi-nodes/src/value/noise.rs`) come from. The scenes are in the example
`light_bench` on the branch `bake-bench-baked`: BAKING=1 draws live and 2 baked, with
LAYERS layers of noise, of DETAIL octaves beyond the first, tiled after TILE bumps.

## 2026-12-23: noise, images and bakes (#149)

RX 7800 XT, driver 26.12.1, Vulkan, 2560×1440, release, `aa2e762`. A sphere in front of
the camera covers every pixel, lit by a sun without shadows. The main pass on the GPU in
ms, with the clock held at 1295 MHz, the median of 3 starts which were within 1%. And of
one start with the clock free.

| Material | Clock held | Clock free |
|---|---|---|
| Single values | 0.191 | 0.145 |
| An image | 0.237 | 0.180 |
| **Baked, whatever it is made of** | **0.246** | **0.188** |
| Noise of 1 octave | 0.508 | 0.388 |
| Noise of 3 octaves, as the node starts with | 0.987 | 0.520 |
| Noise of 8 octaves | 2.201 | 1.138 |
| 4 layers of noise of 3 octaves | 3.276 | 1.671 |
| 8 layers of noise of 3 octaves | 6.528 | 3.379 |
| 8 layers of noise of 8 octaves | 16.411 | 8.710 |
| Noise of 1 octave which tiles | 0.982 | 0.503 |
| Noise of 3 octaves which tiles | 2.427 | 1.241 |
| 4 layers of noise of 3 octaves which tiles | 9.066 | 4.679 |

- **An octave takes 65 ps for each pixel**, 195 if it tiles, in one layer as in eight.
  At one instruction of each of the 3840 lanes in a cycle, 0.2 ps, that is 325 and 975
  instructions.
- **The three reads of a bake take 15 ps together.** One read alone takes up to 12, with
  what comes with the first.
- **Prices are from the held clock.** With a free one it only rises under load: heavy
  scenes were 1.9 times as fast and light ones 1.3 times, so the two can't be compared.

## 2026-12-23: 500 entities baked (#149)

The same card, 500 spheres in a grid, with a sun which throws shadows, the clock of the
GPU free. Milliseconds, the median of the medians of 3 starts. The layers are noise of 3
octaves, in 8 colours.

| Value | 1 layer, live | 1 layer, baked | 8 layers, live | 8 layers, baked |
|---|---|---|---|---|
| GPU main pass | 0.589 | 0.273 | 1.997 | 0.290 |
| GPU compute | 0.041 | 0.041 | 0.031 | 0.041 |
| GPU compute for shadows | 0.053 | 0.053 | 0.040 | 0.053 |
| GPU shadow maps | 0.224 | 0.225 | 0.169 | 0.225 |
| CPU frame | 1.871 | 2.091 | 2.485 | 2.322 |

- One layer takes 0.2 ms more of the CPU when it is baked. It is below what is baked by
  itself, so it stays live.
- The passes for shadows do the same work live and baked. That they were faster with 8
  live layers is the clock, which rises under load.

DX12 with FXC, one start each, so only large differences mean something:

| Value | 8 layers, live | 8 layers, baked |
|---|---|---|
| GPU main pass | 2.212 | 0.772 |
| GPU compute | 0.058 | 0.203 |
| GPU compute for shadows | 0.119 | 0.633 |
| GPU shadow maps | 0.189 | 0.476 |
| CPU frame | 3.033 | 3.764 |

**DX12 gains less**: 2.58 to 2.08 ms for the four passes, and 0.7 ms more of the CPU.
wgpu has no arrays of buffers there, so the images of a material are bound with each
draw, and each of the 8 colours is a view of its own once it is baked.

## 2026-12-23: against main (#149)

`bake-bench-baked` (`aa2e762`) against `bake-bench-places` (`4b95ae9`, main with the same
scenes), Vulkan, 5 starts of each which took turns, the clock free. "Other images" is
500 spheres with one of 16 images each.

| Value, 500 with other images | main | #149 |
|---|---|---|
| **GPU main pass** | **0.267** | **0.302** |
| GPU compute | 0.089 | 0.042 |
| GPU compute for shadows | 0.236 | 0.055 |
| GPU shadow maps | 0.238 | 0.232 |
| All four | 0.830 | 0.631 |
| CPU frame | 2.216 | 1.628 |

They were 16 views and are one now. On DX12 they still are 16, and nothing changed
(one start).

**Why the main pass got slower** (captures of both, at a lower clock, where the pass went
from 230 to 258 µs): each pixel now looks up what the 16 draws knew before.

| | main | #149 |
|---|---|---|
| Draws | 16 | 1 |
| Pixel waves, and how long each lives | 32,742, 2.97 µs | 32,765, 3.79 µs |
| Clocks of a pixel wave | 6,162 | 8,040 |
| of which finding its image | none | 365 |
| of which the constants, and the wait for the image | 219 | 1,293 |
| of which reading the image, with the loop around it | 80 | 92 |
| Buffer loads of a pixel wave | 9 | 17 |

- **It is the constants, not the image.** They are the same in this scene, but the shader
  for other images reads them for each pixel as well. A wave waits for where they are,
  and then for what they are.
- **The loop around the image read costs nothing here**: it ran 1.06 times for each wave,
  since nearly all of them see one image.
- About 430 of the 1,880 clocks are not explained. They are spread over the whole shader.

Equal entities, entities in other colours, trees, and one entity which fills the
picture, with single values or with an image, are within 0.001 ms in every pass. So is
the editor (`oneiroi-perf check`, clock held, `d529dd0` against `6b0993a`): its passes
are within 0.5 µs, also culling the palace at 52.1 µs, which #148 had made slower.
