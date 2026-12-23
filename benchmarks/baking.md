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
