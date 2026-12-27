# Bounds of values

Where something is decides how a camera is put in front of it, how far a shadow map
reaches, and whether it has to be drawn at all. Its values are on the GPU, and
[reading them back](./gpu-work.md) is what we do not do. But most nodes can say where what they
make will be before they run: the bounds of a sphere of radius 2 are a box from -2 to 2.

## What a node says

The algorithm: [Bounds before a node runs](../algorithms/running.md#bounds-before-a-node-runs).

- **A node can have a rule** which gives the bounds of its first output (`NodeDef::bounds`),
  from the bounds of its inputs and from those of their numbers which the CPU has. The
  engine asks it when it hands out the work, and keeps the bounds in the store beside
  the value: they are there as soon as the value has a key, and go with it.
- **Bounds may be larger than what is in them, never smaller.** A node which can't promise
  that says nothing, and then neither does what is made from it, unless its own numbers
  are enough. That is the case for a value moved by math on the GPU, NURBS with a weight which
  is not positive, and a sweep whose spine only the GPU has.
- **Nothing is read or waited for.** What is not known is found the way it was before, or
  counts as everywhere.
- **Joins and what is made for each element** have the bounds of all of their members.
- **What the rules use:** a NURBS curve is within its control points, a reference
  within the bounds of its shape put where its point is, and a sweep is as far from its spine
  as its profile reaches. At a corner the profile is longer by the miter, and between
  two points the spine itself may swing out, for which there is a quarter on top.

In the fence, the palace and the meadow everything which is drawn has bounds. Most are as
small as they can be, the worst is 1.9 times too large along a side.
`oneiroi-graph/tests/bounds.rs` makes the values of every node which has a rule, of 100 random graphs and
of the examples, and looks whether all of it is inside.

## Who uses them

- **The editor** puts the camera in front of a graph and the shadow map around it without
  reading its references back. It is right in the first frame, where the graph before was
  framed until the values had arrived. The bounds are also tighter than the box around
  spheres it was, so the shadow map is finer.
- **Godot** culls every surface by its bounds. It took all which only its device had to
  reach 1000 m, and culled none of it.
- **Bevy** prepares nothing for entities outside of a camera or a shadow map, see
  [Many entities](./bevy.md#many-entities).

References are culled on the GPU one by one as before, by spheres.

## Tried or rejected

| Idea | Why not |
|---|---|
| Transforms as something every node passes on, applied once at the end | Bounds need no order of nodes, and turning first or last is not the same for most: a sweep around turned control points was off by 0.27, as its poses start from the axes of the world. Its scale, spacing and density do not go with a transform either |
| Spheres instead of boxes | They cost the same for each node, about 150 ns, but walls, fences and ground are long and flat. Seen from random places, 90% of the spheres of the fence were in the picture and 53% of the boxes, where 37% of it really was. Palace 67% and 45%, where 31% was, meadow 91% and 80%, where 50% was |
| Both, and only what is in both | At most 1.5 points fewer |
| Boxes for single references on the GPU | 0.00 to 0.04% fewer references in the forest than with spheres, for more to read and to compute |
| Quads for small references turned by the bounds | They already turn with the reference |
| Bounds measured on the GPU and read back later | They come frames after the value. In a drag they would always be those of another shape |
| Not running the graph of what no camera sees | It still has to throw its shadow, and planning, about half of the cost, stays. May be worth it later for many graphs which change in every frame |
