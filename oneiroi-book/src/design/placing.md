# Placing and varying

Most of what an artist does with references is one of two things: put them somewhere,
and make them look less alike. Both used to take graphs of math. One random spot
for one tree of the meadow took 32 nodes, run again for every tree.

## Points on simple shapes

**Points on Line**, **Points on Grid** and **Points on Circle** give points to put
references on, without a curve to sample first.

- **Nothing is a new type.** They give the same points as Sample Curve, so
  everything which takes points takes them.
- **Each point is worked out from its index alone**, so all of them run on the
  GPU in one pass, and there is no work to share.
- **The frames say something useful.** On a line they head along it, around a
  circle they look outward, and on the ground their normal is up, like the points
  Distribute Points puts on a plane.
- **Jitter keeps each point of a grid in its own cell.** So things stand loosely and
  no two of them stand in the same place, without looking for neighbours.
- **A grid is centred on the origin.** Two grids of three by two and two by three
  points fill each other's gaps, which is how the meadow plants its two kinds of
  trees.

## References which differ

The random numbers are from the [hash](../algorithms/points.md#hash).

Reference on Points has a **random scale**, a **random turn** and a **seed**:

- **They are part of the node**, next to scale and align, and work the same for
  references which are stored and references which are only made where they are drawn.
- **Random scale only makes references smaller**, down to a share of `scale`. Whatever
  bounds the shape at its full scale still bounds every reference, so culling needs no
  change and stays as tight.
- **Random turn is about what points up:** the `y` of upright and unturned references,
  and the `x`, which goes along the normal, of ones turned as their pose.
- **The random numbers come from the point.** For stored references this is a hash of the
  seed and the index, for the others the hash of the cell the point is in. A reference
  keeps its size and turn when more points come or the camera moves.
- **Two nodes with the same seed vary alike.** The petals under each cherry of the
  meadow cover as much ground as the tree over them is large.
- **The turn costs one sine and one cosine per reference, and none where it is off.** The
  RDNA Performance Guide asks to keep these few, as they run at a quarter of the
  rate. The hash was there already, spreading the points needs it.

- **Whether references vary is asked once per run**, not for each reference. Asking for each
  made placing them on the CPU 7 to 9% slower, also for all which do not vary.

## What it costs

On an RX 7800 XT at 1440p, the meadow as it was drew as fast as before, 3.5 to
5.5 ms from three views, with the same triangles. The meadow which uses these nodes
draws 3.2 to 6.0 ms. It is slowest where a large tree now stands right in front of
the camera: 4.0 million triangles there instead of 2.6.

## Numbers

- **Random Value** gives a list of random numbers between two limits. Each one
  belongs to its index, so a longer list starts with the same numbers.
- **Map Range** moves numbers from one range into another. It took four Math nodes
  before, which were 52 of the 79 Math nodes of the meadow.
- **Vector Math** and **Distance** work on vectors as a whole, instead of through
  Separate XYZ, three Math nodes and Combine XYZ.
- **Math** got Power, Modulo, Snap, Absolute, Sine and Cosine, at the end of the
  list, since saved graphs hold the number of a choice.
- **Each works on lists and per pixel**, with the same function in both.
- **A result is always a number.** Modulo by `0` gives `0`, and Power counts what is
  below `0` as `0`. One wrong number in a list would take a reference away, and nobody
  would know why.
- **Angles are in degrees**, as in Transform.
- **What waves or jumps is baked at full size** where a material is baked: how
  finely a sine or a Modulo changes depends on what it is given.

## Tried or rejected

| Idea | Why not |
|---|---|
| Random numbers from Noise of whole numbers | It worked, and took 7 nodes for each number. Nobody would find it |
| A graph `spot`, run once for every tree | 32 nodes for what one grid with jitter does in one pass |
| A node of its own which varies references | It would need all references to be stored, and the scattered ones never are |
| Checking for each reference whether it varies | It is one comparison, and still made placing them 7 to 9% slower |
| A size for each point, linked as a list | Scattered points have no list, only a recipe. The same node would take a link in one case and refuse it in the other |
| Random scale both ways, larger and smaller | Every bound would have to grow by the largest there can be |
| A random turn about any axis | A tree which falls over is never wanted, and a stone can be put onto a shape made of turned ones |
| A distance between points, for a jitter which keeps them apart | Needs to know the neighbours. Cells do it with each point on its own |
