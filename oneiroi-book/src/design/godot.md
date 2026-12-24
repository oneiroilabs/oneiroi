# Godot

`oneiroi-godot` is being ported to the new engine, for Godot 4.8. So far it runs
nodes on Godot's `RenderingDevice`. Drawing them and the node editor follow. The
plugin for the old engine and Godot 4.4 is in `oneiroi-godot-4.4` until the new one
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
```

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
