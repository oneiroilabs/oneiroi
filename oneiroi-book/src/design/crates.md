# Crates

A host, like the Bevy plugin, depends on `oneiroi` and on no other crate of the
engine. `oneiroi` has no code of its own. It only says what of the engine is for
hosts:

| Path | Crate | Feature |
|---|---|---|
| `oneiroi::{compute, cost, device, engine, key, material, node, program, store, tasks, types, wgsl}` | `oneiroi-core` | always |
| `oneiroi::shaders` | `oneiroi-shaders` | always |
| `oneiroi::nodes` | `oneiroi-nodes` | always |
| `oneiroi::graph` | `oneiroi-graph` | always, see [Files](./files.md) |
| `oneiroi::gpu` | `oneiroi-wgpu` | `gpu`; `dxc` adds DXC for DX12 |
| `oneiroi::nodes::meta` | `oneiroi-meta` | `meta`, for editors |
| `oneiroi::glam` | `glam` | always |

- The modules of `oneiroi-core` are at the root. A module called `core` would
  shadow Rust's own for whoever imports everything.
- The GPU part is called `gpu`, so that it is not mistaken for the `wgpu` crate.
- wgpu is off by default. A host which only runs graphs on the CPU, or whose
  renderer is not on wgpu, does not build it. The [Bevy plugin](./bevy.md) turns
  it on.
- `glam` is passed on because hosts often have another version of it, as Bevy
  does. Values go across as plain arrays.

## Who depends on what

- Hosts depend on `oneiroi`.
- `oneiroi-core` knows no backend, but it plans the dispatches of
  [every backend](./gpu-work.md#backends) and writes WGSL: what a node, a type and a
  material compute. The shaders which run nodes are made in its `compute` module,
  with what a surface has to bring for points to be spread over it. What every
  shader is made of is in `wgsl`: how a value is declared, read and written, and
  functions such as rotations and hashes.
- `oneiroi-shaders` writes the shaders which draw, for every backend: detail,
  culling, references, scattering, and a material around them. It makes text and the
  structs which go with it, and checks it with naga. It has no graphics API.
- `oneiroi-wgpu` runs nodes and draws what they make, with wgpu: pipelines,
  bindings, passes, images. It does not know what light is.
- `oneiroi-render` is **the look**, for where no engine brings one: our light and
  sky, the shadow map of the sun, the tonemapper, the orbit camera. Only the
  editor and the benchmarks use it.
- `oneiroi-document` is **what every editor has in common**: the open graph and all
  that can be done to it, how nodes and pins are shown, what fits together, the
  texts of errors, gizmos as plain data, and undo. It knows no interface, no engine
  and no device, so our editor and one inside of Godot have the same rules. What
  runs and shows the graph is a trait, `Host`: it lends the programs of its engine
  and gets the program to show after each edit.
- A host with a renderer of its own takes `oneiroi-wgpu` and brings its own look,
  as [Bevy](./bevy.md) does. How a light is plugged in is on the page about
  [materials](./materials.md).
- The crates of the engine depend on each other directly, never on `oneiroi`:
  that would be a cycle.
- The editor and the benchmarks use the crates directly as well. They need
  parts which are not meant for hosts.

The document takes its host as a type and calls it directly. An edit with the views of
all nodes takes as long as before it was a crate of its own: 3.4 ms in the meadow,
3.0 ms in the palace (debug build, 2026-12-23). We decided against a document
with a set of programs of its own: programs which use each other do so by their
place in one set, so the engine needs the same one.

Taking the shaders out of `oneiroi-wgpu` changed none of them. All 389 which run
nodes and 805 others, which draw, cull, cut and scatter with and without
materials, were the same byte for byte before and after (2026-12-23), so there was
nothing to time.

Taking the drawing apart like this costs no frame time. Meadow and palace of the
editor, RX 7800 XT, Vulkan, 2560×1440, five runs each before and after
(2026-12-22): every view took the same on GPU and CPU within 0.02 ms, and the
pictures are the same up to rounding.

## The old Godot and C++ hosts

The plugin for Godot is being [ported](./godot.md). The old one, now in
`oneiroi-godot-4.4`, and the C++ host were written for the first engine, which used to be the `oneiroi`
crate. Its types are part of all of their code, so they need a port and not only
another dependency. Until then both are outside of the workspace and take the
old engine from the last commit which has it. They still build, on their own.

The old engine is worth a look for what the new one does not have yet: Box,
Polygon, Extrude and Bevel, colliders, and scripts on properties. It is in
`oneiroi/src` at commit `ecdb00b`:
`git show ecdb00b:oneiroi/src/nodes/modifiers/extrude.rs`.

## Tried or rejected

| Idea | Why not |
|---|---|
| All of the code in one crate | Crates are what Cargo builds side by side and again after an edit: an edit of a kernel would build the wgpu backend again too. The kernels are optimized in dev so that drags stay smooth, which Cargo sets per crate. And the compiler could no longer check that the core does not use wgpu |
| Drawing as a whole in `oneiroi-render` | Bevy draws with the same detail, culling and pipelines. It would depend on our look to get them |
| The shaders which draw in `oneiroi-core` | It was that way first, as all WGSL comes from there. No node, graph or CPU host needs them, and each change of how something is drawn would build every node again |
| The shaders which draw in `oneiroi-wgpu` | It was that way second, next to the pipelines which bind them. Godot draws on its own `RenderingDevice`: it would have to build wgpu for them, or have a reference to the detail and scattering which nobody keeps the same. The price of taking them out: a change of their bindings or arguments is in two crates again |
| `oneiroi_wgpu::shader` as another name for `oneiroi_shaders` | Two names for one thing. Only our own crates used the old one |
| All WGSL out of `oneiroi-core` | A material is written as WGSL while a graph is lowered, and Distribute Points evaluates surfaces in its kernel. Both run without wgpu as well |
| The look inside of `oneiroi-wgpu` | It was that way first. Hosts built a sky, a tonemapper and its image of 440 KB which they never use, and nothing kept our light out of what they draw with |
| Keeping the old engine as a crate of its own | Only the unported Godot and C++ hosts use it, and Git has it. Everyone would build and maintain its dependencies |
