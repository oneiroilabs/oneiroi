# Joins

**Join** takes any number of values and gives one. Whatever comes after it can
not tell that it was several, and it has no settings: to leave something out,
unlink it.

## How it works

- **An operation of the engine**, not a node. The inputs of a node are fixed
  when it is written, those of an operation are a list.
- **Order counts:** the key is made of the keys of the inputs in their order.
  Editing one input runs only that input again.
- **It copies on the device.** All lengths are known from the store, so nothing
  is read back. Many joins [share a dispatch](./gpu-work.md#levels-passes-and-submits).
- **Groups** are kept for composite types: three curves and a list of two
  make five curves. Everything else becomes one longer list.
- **In a graph** its inputs are named by their place and always close up. A link
  to `+` adds one.

## Several types

A join of spheres and a torus is a join for each type. A node after it is made
once for each, and where the results have the same type they are joined again.
- **The cost grows with the number of types**, never with the number of inputs.
  Each type runs the same kernels and pipelines as on its own.
- **A node which takes all of them as one type**, after conversions, gets them in
  their original order. So a Loft through a curve, a circle and a curve works as
  expected.
- **Nothing is converted** unless a node needs it: a sphere stays a sphere.
- **Not yet:** a value of several types can not go into a parameter of a graph,
  since a graph is lowered once, with one type for each parameter.

## References in a join

References to shapes, like the blossoms of a tree, stay side by side: each input is
a member of its own, also when they are of the same type. A node after the join
is made once for each, just as if each had been linked on its own.
- **A whole object is one output.** A tree of the meadow joins its trunk, limbs,
  leaves and apples, and whoever puts it somewhere places one shape.
- **It costs nothing.** What is drawn has the same keys as with an output for
  each part, so the engine makes the same values once. The join itself is not
  an operation then.
- In the meadow this took 22 outputs and 22 nodes out of the graph.

Shapes with different materials are joined all the same, see
[Materials](./materials.md#joins-of-several-materials).

## Tried or rejected

| Idea | Why not |
|---|---|
| A list of handles instead of a copy | Every read of every node after it would have to search for its input first, to save one small copy |
| Elements with a tag, in one buffer | Every element branches on its type and takes the room of the largest |
| Choosing types when planning instead of lowering | The same work on the GPU, but the editor could not show wrong types at a link anymore |
| Nodes for two, four or eight inputs | Artists would have to swap nodes when they run out, and see empty sockets until then |
| Muting or hiding inputs | A join has no settings |
| Replacing Line by Join and Polyline as it was | 35 to 70 µs slower per edit, which was too much. It was done once joins went out with the work around them and small work ran on the CPU. With all work on the GPU it is still 5 to 10% slower |
| Merging the rows of references into one list | The rows would have to point into a joined list of shapes, which is a reference to all of them to save a draw per part. Shapes with materials of their own need that draw anyway |

## Next

- Write an input which only the join reads right where the join wants it, once
  the copy shows up in a profile.
- Lower a graph once for each set of types it is used with.
