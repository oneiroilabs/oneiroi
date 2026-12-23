# A million leaves

What drawing copies of a small shape costs, as it is done now, as a mesh made once,
and with its points worked out but its detail picked per copy. The benchmark is the
example `mesh_bench` of `oneiroi-render` on the branch `leaf-mesh-bench`.

## 2026-12-23: a mesh, or picking the detail per copy

RX 7800 XT, driver 26.12.1, 2560×1440, `333de73`. The leaf of the meadow, two
patches, in crowns of 2500. Seen from both sides, without light. The ways take
turns from frame to frame. GPU time in ms, medians of 200 frames; the middle of 3
starts on Vulkan, the mean of 2 on DX12.

- **Now:** cull copies, then look at every patch, sort the patches, draw.
- **Mesh:** cull copies and pick one of five levels for each, then draw it from
  stored points.
- **Evaluated:** the same as the mesh, but the vertex shader works every point out
  from the control points. Nothing is stored.

| View | Now | Now, without mesh shaders | Mesh | Evaluated |
|---|---:|---:|---:|---:|
| Vulkan, under a tree | 3.82 | 2.29 | 0.56 | 0.56 |
| Vulkan, from the edge | 18.24 | 11.52 | 1.20 | 1.20 |
| Vulkan, above it all | 18.05 | 11.42 | 1.32 | 1.28 |
| DX12, under a tree | | 3.29 | 0.53 | 0.53 |
| DX12, from the edge | | 16.17 | 1.15 | 1.14 |
| DX12, above it all | | 15.87 | 1.07 | 1.07 |

Triangles from the edge on Vulkan: 9.7 million now, 8.4 million in the other ways.
With twice as many steps, 16.4 million, the mesh takes 1.90 and evaluating 2.00 ms.

Where the time goes now, from the edge:

| Pass | Vulkan | Vulkan, without mesh shaders | DX12 |
|---|---:|---:|---:|
| Look | 6.2 | 6.2 | 11.4 |
| Sort | 0.7 | 0.7 | 0.8 |
| Draw | 10.8 | 4.0 | 3.0 |
| Others | 0.4 | 0.3 | 0.3 |

- **The mesh and evaluating draw the same picture**, pixel for pixel but for a
  few. Above it all, 0.002% of the pixels differ from now by more than 24 of 255. In
  the other views it is 2%, thin lines on the leaves, as other steps are picked.
- **The leaf needs two steps at least.** Its sides meet at both ends, so with one
  step nothing of it is left. The first round had that wrong.
- Music played during all starts, with 6 to 8% load on the GPU.
