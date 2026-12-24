# Godot

`oneiroi-godot` is being ported to the new engine, for Godot 4.8. So far it runs
nodes on Godot's `RenderingDevice` and draws their surfaces with Godot's light and
shadows. A node for scenes and the node editor follow. The plugin for the old engine and Godot 4.4 is in `oneiroi-godot-4.4` until the new one
can do what its editor does.

The crate is outside of the workspace, with a lock file of its own: only it needs
the bindings of Godot, which take long to build.

## Running nodes

`GodotExecutor` implements [`Device`](./gpu-work.md#backends), so what runs where and
together is the same as with wgpu. There is no wgpu in the plugin.

- **One buffer for everything.** A shader of Godot binds single buffers, never an
  array of them. So all pages of the store are one after the other in one buffer,
  the arena. In a call, the page is the word it starts at. The shaders are generated for
  either (`Memory::Pages`, `Memory::Arena`) from the same code.
- **The arena doubles** when a page does not fit, and what is in it is copied on
  the device. Godot counts the bytes of a buffer with 32 bits, so what is beyond 4 GiB
  runs on the CPU. So does a value larger than 128 MiB, which is what every
  device can bind: Godot does not tell what this one can.
- **One compute list for a run.** Levels are only collected while the engine plans.
  At the end their calls are uploaded at once, and all dispatches are recorded
  into one list, with one barrier for each step (RDNA Performance Guide: batch
  barriers). A dispatch finds its calls through a push constant.
- **Kernels compile on another thread.** Godot allows making shaders and pipelines
  from any thread. The CPU runs a node until its kernel is ready.
- **The render thread.** Everything else on the `RenderingDevice` which draws has to be
  called there.

One shader crashed AMD's Vulkan driver (32.0.32031.5009) while it was compiled, on an
RX 7800 XT: `curve.to_curve` of copies of circles, in the search for the row an element
belongs to. SPIR-V of another version, without names or with other bounds checks,
crashed as well. The search is written a little differently now and says why. The software
driver compiled both, so new kernels have to run on a real card too.

Left: timestamps, so levels only show their time on the CPU, and bringing values
back without waiting.

## Drawing surfaces

`SurfaceStage` draws what a graph makes. No mesh is stored: as in our own renderer,
compute passes find in each frame which pieces of a surface are seen and how fine each
has to be, and the vertex shader computes every point from the surface. The passes are
the ones of our renderer. What differs is how their result gets to a draw.

- **Godot draws an indirect MultiMesh.** A piece is one instance. All surfaces share one
  mesh with 15 grids of cells, from small to large, and a last compute pass
  (`cs_pieces`) sorts the pieces by the grid they need and writes the 15 draws. A
  vertex only says which cell of the piece it is a corner of.
- **Surfaces and pieces are read from images.** A spatial shader can't bind a storage
  buffer. Words are in `rgba16uint` images, two to a texel, since Godot refuses to share
  images of 32 bit integers with its materials. The arena has such an image next to it,
  and only the values which are drawn and changed are copied over, on the device.
- **Constants of materials are uniforms**, so dragging one does not compile anything.
  Shaders are shared by all surfaces of a type whose materials are built the same.
- **Two instances for each surface.** Godot draws an instance with the same vertices in
  the camera and in shadow maps, but what the camera does not see still throws
  shadows. So one is drawn by the camera only, with what it sees, and one only in shadow
  maps, with everything.
- **Shadows are as coarse as what the camera sees that far away.** Godot draws the same
  vertices into every split of the shadow of the sun, so their detail can't come from a
  shadow map. The passes have a second form for it (`prepass_around`, `cull_around`): the
  detail of a piece follows from how far the camera is from it, whichever way it looks,
  and nothing is beside the camera. In the meadow, the shadows take 1.7 ms like that, and
  20.7 ms if everything is as fine as its closest part has to be
  (`benchmarks/godot.md`).
- **A step for all surfaces.** The passes of all surfaces run in four compute lists,
  so there are four barriers in a frame however many surfaces there are (RDNA Performance
  Guide: batch barriers). While neither the camera nor the surface changes, nothing is
  computed at all.
- **The light is the one of Godot's own materials**, which use Burley's diffuse light. A
  shader which does not ask for it gets Lambert's.

The shaders are WGSL, turned to GLSL by naga and then to Godot's language in
`draw/shader.rs`. That language lacks some of GLSL, so the text is changed where it
does: names it has taken are renamed, a shift of a signed by an unsigned number calls a
function, and a `switch` becomes a chain of `if`, as Godot ends a `case` at the first
`return` in it, also in a nested block. What the chain can't say is an error and
not drawn, never drawn wrong.

Limits:

- Scattered copies, lines and the images of materials are not drawn yet. An image is white.
- One camera. Another viewport shows what the first one sees.
- At most 2^18 pieces of a surface with all its copies. A MultiMesh keeps 48 bytes for
  the transform of each, which are never read.
- The bounds of a surface which only the device has are 1000 m to each side, so Godot
  does not cull it.
- What is drawn is in memory twice, in the arena and in its image.

## Checking it

`oneiroi-godot/check` is a project which runs the examples of every kernel, the
fence, the palace and the meadow on a device of Godot and compares them with the
CPU. The pages of its store are small, so that values are in many of them and the
arena grows. CI runs it with Mesa's software driver.

```bash
cd oneiroi-godot
cargo build --features check
godot --path check --import
godot --path check -s check.gd
godot --path check -s draw.gd
```

`draw.gd` draws a turned sphere with its shadow and compares the picture with the same
sphere as a mesh of Godot. This is how the wrong diffuse light was found. It also draws
the fence, the palace and the meadow. CI fails when Godot prints an error, since a shader it can't
compile does not stop it. `shot.gd` saves a picture of a graph from anywhere.

From the same camera, the fence and the palace have the same outlines as in our editor:
of 19000 pixels of the palace, one lies outside. This was compared once by hand, with
`PICTURE` of the `frames` example.

Numbers may be 2e-4 apart, relative to their size. On an RX 7800 XT, `distribute.points`
of a swept surface is 1.5e-4 off with D3D12 and 1.4e-4 with Vulkan. With wgpu on Vulkan it is
the very same number as in Godot, so this is how the card rounds.

The software driver runs one dispatch after the other, so a missing barrier does
not show there. Where barriers go is tested with the plan, in `oneiroi_core::device`.

## Tried or rejected

| Idea | Why not |
|---|---|
| wgpu on the device of Godot | wgpu can't take over a device of DX12, which is the default of new projects on Windows. Judged from its code, not tried |
| wgpu on a device of its own | What is drawn would go through the CPU, or through memory shared between two devices, which Godot has no way for |
| Rewriting `pages[p].words[i]` in the finished text | The prototype did it. It breaks once the generator writes it another way |
| The calls in a uniform set for each dispatch | A binding of Godot is always a whole buffer, without an offset. Each dispatch would need a small buffer and a set of its own |
| A compute list for each level | Each one ends with a barrier over everything Godot tracks, and needs an upload of its calls first |
| A draw for every number of steps, 64 for each side | Every draw of an indirect MultiMesh is a surface of the mesh, which costs Godot time on the CPU also when it is empty. 15 sizes waste few triangles |
| Writing the points of all pieces into a mesh | Fills memory with what the vertex shader computes from a few words |
| Shadows as fine as the closest part of a surface needs | One view without perspective around all of it, which needed no other passes. Fine for a sphere, but the palace had 16 times the triangles in shadow maps it has on screen, and the meadow took 23 ms |
| Shadows as exact as what is seen, half a pixel | It takes 47 % more triangles in the meadow and 0.7 to 0.9 ms (`benchmarks/godot.md`). At a pixel the shadow of a sphere on a flat floor has faint corners (0.44 % of the pixels differ from Godot's sphere, 0.34 % at half a pixel). The fence looks the same, in the palace 0.06 % of the pixels change. `SHADOW_ERROR` in `draw.rs` sets it |
| Hiding what the camera does not see in the shadow maps too | Shadows of what is behind the camera would vanish |
