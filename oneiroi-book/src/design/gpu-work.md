# Work on the GPU

`GpuExecutor` runs the nodes of a graph as compute shaders. Its costs are
mostly not in the shaders: they are in waiting, submitting and barriers.

## Readbacks

Waiting for the GPU costs about 100 µs each time, while all levels of the
fence took 18 µs of work on the device. So lengths have to be known before a
kernel runs:
- **The length of every output is set by the CPU**, from the lengths of the
  inputs and the values it has. Offsets follow the same way.
- **A count does not depend on values.** A Polyline makes a segment for every
  edge, also for one without length, and a circle which was put somewhere is
  always four segments. To NURBS makes a fixed number of patches
  per shape, also where a face has shrunk to a point.
- **What the interface shows**, like triangle counts and timings, is copied in
  the encoder of the frame, mapped without waiting and picked up some frames
  later. The shape of references comes back that way too, and so does what is in no
  [bounds we know](./bounds.md), to put the camera in front of it. Until they do, the scene
  before is drawn as a whole. So does what was clicked at
  [in Godot](./godot.md#clicking-a-surface), only for that click.

- **A number measured from a shape is no count.** Linking one to a count is an
  error, see [What a link does on its own](./one-item-per-node.md#what-a-link-does-on-its-own).

**Where it still waits:** when a node which only runs on the CPU reads what the
GPU made, like Mesh, Arc or To Curve. So does Sample Curve with a spacing, whose
count depends on the length of the curve. It waits once for all calls of a node in
a level, not once for each: with 256 fences and as many palaces that was 1024 waits.

## Levels, passes and submits

The algorithms: [Levels and batches](../algorithms/running.md#levels-and-batches) and
[Uneven calls](../algorithms/running.md#uneven-calls).

- **Levels:** work is sorted by what reads what. All calls of one node in a
  level share a dispatch, whichever graph they are of: everything which is
  evaluated together is sorted together. The deepest graph says how many levels
  there are, and the others add none.
- **Joins:** those between two work lists share a dispatch too, unless a long one next
  to many short ones would start more empty workgroups than another dispatch
  costs. Each had its own before. 256 fences, palaces and curves which change at
  once took 2859 dispatches, and 46 since.
- **A work list without work still counts:** a join of a join has no nodes in between,
  and a backend may run joins of one list at the same time. wgpu hid this, as it
  puts a barrier between all dispatches. Others would read what is not there yet.
- **Passes:** a level is one compute pass per stage. Kernels have stages where
  one reads what the one before wrote, like carrying the pose along a curve.
- **Submits:** a flush is handed over once, after all of its work lists. Joins
  of the same depth run after the same list, so many joins side by side do not
  split the work up.
- **Small work stays on the CPU:** calls of a node whose inputs the CPU has run
  there if it is [done sooner](./cost.md). An edit of a fence of 10 pickets
  takes 52 µs this way and 736 µs all on the device, one of the palace 128
  and 608 µs.
- **Uneven calls:** a dispatch gives every call as many workgroups as its
  largest one. It is split only where that saves more empty
  workgroups than start in the time another dispatch costs (5 to 8 µs), about
  16000. The first guess, 4096, made some batches slower.

wgpu puts a barrier between any two dispatches whose bindings can be written,
also inside a pass. The pages of the store are always bound like that, so fewer
passes save work on the CPU but no barriers on the GPU.

## Backends

What runs where, in which order and in which dispatch is worked out in
`oneiroi_core::device`, without any graphics API. A backend implements its
`Device` trait and adds what differs between APIs: buffers, pipelines,
barriers and timestamps. `GpuExecutor` does that with wgpu,
[`GodotExecutor`](./godot.md) with Godot's `RenderingDevice`.

- **The plan is data:** a level is a list of dispatches and one list of the
  words of all calls. A dispatch names its node and pass, not a pipeline.
  The backend looks up its own while it records.
- **Rounds:** a backend records the dispatches of a level round by round. Those of
  one round may run at the same time, so there is one barrier for a round, as
  AMD's RDNA guide advises (batch barriers).
- **Tested without a GPU:** the tests of `device` have a backend of a hundred
  lines, whose kernels read only what was there before their round.

## Pipelines

- **Nothing waits for a compile.** The pipelines of all kernels and drawable
  types are known from the registry, and are compiled on background threads
  from the start. Until a kernel is ready, its node runs on the CPU. One exception is left: the
  shaders which make scattered references are compiled in the first frame which
  shows any.
- **What is on screen goes first:** whatever is asked for moves to the front of
  the queue. Before, a tube showed up 21 s late on a laptop, behind types
  nobody had used.
- **Different pipelines compile at the same time**, also where stages share them,
  like a camera and its shadow maps. The shared ones were behind one lock which was
  held while compiling, so four threads took turns, in an order nobody chose: a tube
  on screen waited behind the materials of shapes which were not in the scene. FXC
  takes 2 to 4 s for a large shader, so on DX12 the tubes showed up after 59 to
  126 s and their shadows after 126 to 145 s. Now both take 5 to 6 s (RX 7800 XT,
  four starts each). Only who asks for the same pipeline waits for it.
- **A material is asked for along with the shaders of its type**, not once those are
  there.
- **Fixed steps stand in** for a surface until the shader which picks its detail is
  there: 8 by 8 on every patch, without the material. It was 64 by 1 before,
  the steps of lines, which left a tube without any width. That is as many
  triangles. Where that would be more than half a million for a view they are fewer, down
  to 2 by 2, and beyond that nothing is shown until the shader is there: a million bricks were
  88 million triangles instead of 0.4 million, for the camera and once more for each shadow
  map. In Bevy the first frames of a city took over two seconds, and Windows reset the driver.
- **The cache on disk** is written only when a pipeline was compiled which is
  not in it. The keys of its pipelines are kept in a file next to it, because
  AMD's driver returns different bytes on every run.

## The store

The algorithms: [Keys of results](../algorithms/running.md#keys-of-results),
[Room in the store](../algorithms/running.md#room-in-the-store) and [Eviction](../algorithms/running.md#eviction).

- Values live in pages of `u32` words, and generated code reads them word by
  word. The alignment rules of WGSL do not apply, so types have no padding for
  their sake.
- Only what was written is uploaded. Uploading the gaps between writes
  overwrote results which only the GPU had.

## Tried or rejected

| Idea | Why not |
|---|---|
| Spreading the levels of a graph over frames | The levels take microseconds. The waiting was the cost, and it is gone |
| Letting nodes wait for a later level which runs the same kind anyway, where it makes no graph deeper | 0 to 13% fewer dispatches in the examples, and no clear gain in time on an RX 7800 XT: references to a graph are in step already. In a simulation of 16 to 256 random graphs with 20 kinds of nodes it was 23 to 31%, so it is worth another look once scenes have that many different graphs. The [cost model](./cost.md) then sees larger batches, and moved some work to the GPU which was as fast on the CPU |
| Making every node wait as long as it can | More dispatches than before, 37 instead of 27 for an edit of the palace: what was in step at the start is not at the end |
| Recording with `wgpu-hal`, to leave out barriers | It takes pipelines and bind groups of our own beside wgpu's. No gain was shown which is worth that |
| Reading back in the middle of a flush to find a length | Line and Polyline did this once per node: 13 readbacks in one edit of the palace |
| Polyline as a NURBS curve, instead of a kernel of its own | Never faster on the GPU: 1.4 against 1.8 ms at 4096 points. 25 to 50 times slower on the CPU |
| Joining 16 segments in an array which loops index | Joining took 4 to 7 times as long on the RX 7800 XT. The driver probably keeps such an array in memory and not in registers. Read and joined with 16 names instead |
| Making the directions of a Polyline on the CPU, as a stage | Where its points come from the GPU it needs a readback. Running small nodes on the CPU as a whole covers the other case |
| The material on the fixed steps which stand in | On DX12 it takes as long as the one which stays, and holds it up. Compiled up front for every type it was half of the time all materials take |
| Comparing the pipeline cache with what is on disk | AMD's driver shuffles it on every run |
| Types aligned to 16 bytes | See [Work on the CPU](./cpu-work.md#alignment-of-the-store) |
| A copy of the planning in each backend | It is where most of the tuning went: batches, uneven calls, the choice between CPU and GPU. Copies would drift apart |
| A crate of its own for the planning | It only needs what `oneiroi-core` has, and brings no dependency. Another crate would be one more name to look in |
| GL as a backend | AMD's OpenGL driver crashed while a process exited, and GL lacks what Oneiroi needs. `WGPU_BACKEND=gl` still asks for it |

**A trap:** a stage adds a pass, and so a barrier, to its whole level, also
when the CPU fills it. A single number is better derived from what is there,
like the length of the output. A batch of 4000 sweeps with a scale each went
from 9.9 ms to 0.1 ms with that, because every patch had looped over all of
the scales to find the longest.

## Open

Polyline carries its pose by walking over all segments before it, so its time on the GPU
grows with the square of the points. Its directions could be joined by
[turns](../algorithms/curves.md#rotation-minimizing-pose) like those of NURBS, 16 at a time.
