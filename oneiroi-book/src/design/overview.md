# Design decisions

These pages say how Oneiroi is built and why, and which ideas were tried or
considered and left out. They are for whoever wants to change something: an
idea which looks new may have been measured already.

## Rules

- **Recompute on the GPU rather than store.** Geometry stays parametric.
  Points, normals and detail are worked out in the shader from a few
  parameters. Something is stored only when it is costly to work out and
  rarely changes, or when storing it avoids a readback.
- **No readbacks from the GPU.** One needs a very good reason, and never
  blocks a frame. See [Work on the GPU](./gpu-work.md).
- **Interactive always comes first.** No edit waits for a shader to compile, a
  file to load or a value to come back.
- **Data first.** Values are flat arrays of plain types. Choices are
  `#[repr(u32)]` enums, and a bare `u32` only exists in what is stored for
  the GPU.
- **Think in algorithms.** Work is described by what goes in, what comes out and the
  steps in between, before it is code. A published algorithm is used where there is one,
  with its paper. One of our own is defined as closely. See
  [Algorithms](../algorithms/overview.md).
- **Follow AMD's [RDNA Performance Guide](https://gpuopen.com/learn/rdna-performance-guide/)**
  for GPU work, and name the guideline where a design departs from it.

## Words

Each term means one thing, in the code and in the book. All of them are defined in
[Terminology](./terminology.md), and a new one is approved before it is used.

## Writing decisions down

Every design decision and every failed idea is written down in the page of its
subject, in the pull request which makes or drops it:
- **A decision** says what was chosen, why, and what it costs.
- **A failed idea** goes into *Tried or rejected* at the end of the page, with
  the reason and, if it was measured, the number and the machine.
- **An algorithm** has an entry in [Algorithms](../algorithms/overview.md), with its source
  or marked as ours, in the pull request which adds or changes it. The page of the
  subject says why it was chosen and links to the entry.
- When a decision is replaced, the page describes the new one, and the old one
  moves to *Tried or rejected*.

Unless a page says otherwise, GPU numbers are from an RX 7800 XT with Vulkan
and CPU numbers from a Ryzen 7 7700. They were taken when the decision was
made, and only compare within their own table.

## Pages

| Page | About |
|---|---|
| [Terminology](./terminology.md) | What each term means, and how a new one is added |
| [Crates](./crates.md) | What hosts depend on, and how the engine is split |
| [Files](./files.md) | Saving and loading graphs, and running what was loaded |
| [Bevy](./bevy.md) | How a renderer of another engine draws our surfaces |
| [What artists see](./kinds.md) | Seven kinds instead of the types inside |
| [One item per node](./one-item-per-node.md) | What a pin carries |
| [Joins](./joins.md) | Many values as one, also of several types |
| [Constants](./constants.md) | What is not worked out again |
| [Scenes](./scenes.md) | Many graphs and instances |
| [Choosing the cheaper way](./cost.md) | CPU or GPU, threads, dispatches |
| [Work on the GPU](./gpu-work.md) | Levels, passes, readbacks, pipelines, the store |
| [Work on the CPU](./cpu-work.md) | Threads, SIMD, alignment |
| [Bounds of values](./bounds.md) | Where something is, known before it is made |
| [Surfaces](./surfaces.md) | Exact shapes, NURBS, poses along curves |
| [Drawing](./drawing.md) | Detail, culling, mesh shaders, shadows |
| [Placing and varying](./placing.md) | Points on simple shapes, random sizes and turns, math |
| [Scatter](./scatter.md) | References made while drawing |
| [Materials](./materials.md) | Values per pixel, shaders, textures, baking |
| [Editor](./editor.md) | Panes, drags, files |
| [Gizmos](./gizmos.md) | Handles in the viewport |
| [Measuring and testing](./measuring.md) | Benchmarks, captures, tests of drawing |
