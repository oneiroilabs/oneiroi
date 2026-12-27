# Choosing the cheaper way

Often the same result can be made in more than one way: on the CPU or on the
GPU, on one thread or on several, in one dispatch or in two. `oneiroi-core` has
one place which picks, `cost.rs`.

## How it picks

The algorithm: [CPU or GPU](../algorithms/running.md#cpu-or-gpu).

- **A node says how much work it does.** `GpuKernel::work` gives the time of one
  CPU thread, and how many steps follow from each other. Most nodes name one of
  four classes, from 5 ns an element (writing the row of a reference) to 350 ns
  (making a segment of a NURBS curve).
- **A function of a material says what it does for each pixel**, in instructions
  and image reads.
- **`Prices` say how long work takes on a machine**: a submit, a dispatch and
  its barrier, a word read, written or uploaded, an instruction and an image read
  for one of many pixels.
- **The smaller sum wins.** The time of the CPU and of the GPU count the same.

The choice is a pure function of what is handed in. It measures nothing while
running and remembers nothing, so the same edit always runs the same way, and a
test can check a choice without a GPU.

**It is in the core** because nodes, the lowering of materials and every
executor can only share what is there. It knows no backend.

**No choice needs a readback.** What only the GPU has stays there, however little
work is left.

## What it decides

| Choice | How |
|---|---|
| A batch of calls on the CPU or on the GPU | Both times are compared. A submit is free when one happens anyway |
| A join on the CPU or on the GPU | The same way |
| How many threads | A chunk is worth at least 200 µs of the same work |
| Baking a material into images or working it out for every pixel | Both times for a pixel are compared, and the images have to save 0.25 ns: they take memory. See [Materials](./materials.md#baking) |
| One dispatch or several, for uneven calls | Another one has to save more empty workgroups than its barrier costs |

## How good it is

35 edits of single nodes were timed both ways on 2026-12-10. Together they take:

| | |
|---|---:|
| Always the faster one | 5478 µs |
| The model | 5521 µs |
| The rule before: up to 4096 words on the CPU | 5705 µs |
| Always on the GPU | 6034 µs |

The prices were fitted to these same edits. They need not be exact: with all
times of the CPU three times too high or too low, the model loses 42 or 129 µs
instead of 43. What the old rule got wrong were mostly single swept curves,
which make many words with little work.

Timed as a whole on 2026-12-23, against the old rule, 19 of 116 edits got faster,
most of them by more than half: an edit of the palace takes 128 instead of
387 µs, one of a polyline with 1024 points 46 instead of 428. One was slower,
within what it varies on its own. All of them are in `benchmarks/placing.md`.

`cargo run --release -p oneiroi-bench --bin costs` runs every node on the CPU
and marks those whose work is more than four times off. Run it after adding a
node or making one faster. One is marked and stays so: Distribute Points on a
plane. It says the same work for every shape, and a plane is the cheapest.

## What it does not see

- It picks one batch after the other. It does not see that a node on the CPU
  would keep the next one there too.
- **Integrated GPUs use the prices of a desktop card.** On the one in a Ryzen 7
  7700 a word takes 0.1 to 0.2 ns instead of 0.02, but so much more work is worth
  a submit that it changes nothing: over 40 edits the model loses 9 µs of
  48 ms. With up to seven times the price of a word, every edit of the
  benchmark still runs where it did.
- An edit of the fence with 10000 pickets takes 5.0 ms on that GPU, where one
  thread takes 2.8 and the device alone 3.6. Most of what is added is spent
  waiting for the device, outside of its compute passes. The card is not
  affected (3.0 ms). Why is not known.
- The CPU counts with one thread, also where a host lends more.

## Tried or rejected

| Idea | Why not |
|---|---|
| Up to 4096 words on the CPU | A word says little about work: 9 elements which Distribute Points measures are few words and up to 370 µs, a swept circle is many words and 7 µs |
| A model for each choice, like one for materials only | The same prices would be kept twice, and drift apart. The threads already had a time for NURBS curves which was four times too high, as nobody corrected it when they got faster |
| Baking a mesh of a shape with many references | A million leaves take 1.2 ms as a mesh, and just as long with every point worked out in the shader. What took 11.5 ms was finding the detail patch by patch, see [Drawing](./drawing.md#one-detail-per-reference) |
| A second set of prices for integrated GPUs | They pick the same as the ones of the card, see above |
| A crate of its own | It is one small file, and everyone who needs it depends on the core anyway |
| In `oneiroi-wgpu`, next to the executor | Nodes and the lowering of materials do not depend on it |
| Measuring the machine at the start | It delays the first picture, and a busy machine gives wrong prices for the whole session |
| Learning from the timestamps while running | The same edit would run differently from one time to the next, and a slow one could not be reproduced. The [budget for a frame](./drawing.md#a-budget-for-the-time-of-a-frame) does learn from them, but only changes how fine things are drawn, and only if a host asks for it |
| Counting instructions and image reads as one number | How much each costs differs a lot between GPUs |
