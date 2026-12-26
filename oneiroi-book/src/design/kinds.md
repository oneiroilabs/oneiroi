# What artists see

There are 141 data types. They are what makes a sphere cheap to store and a sweep
quick to draw, but none of them helps whoever links two nodes. So everything
people see says one of seven **kinds**:

| Kind | Covers |
|---|---|
| Number | numbers, whole numbers, numbers per pixel |
| Vector | vectors, 2D vectors, vectors per pixel |
| Points | poses, control points, points spread over a surface |
| Curve | segments, circles, rectangles, and references to them |
| Surface | primitives, tubes, swept and NURBS surfaces, and references to them |
| Material | materials |
| Image | images |

A pin which takes curves and surfaces alike takes a **Shape**.

## The rule

A detail is shown only if it does one of these:
1. It changes the result, like how many there are.
2. It costs something the artist can act on, like references which are made into
   surfaces.
3. It decides whether a link is possible, like a value which only exists per
   pixel.

How a value is stored does none of them.

## How it works

- **Each type names its kind** where it is described (`describe_type!`), and
  each trait the kinds of its types (`describe_trait!`). The kind has the label,
  the color and the words for errors, so there is nothing to choose for a new type.
- **The types inside do not change.** Kernels, shaders and saved graphs know
  nothing of kinds, and `oneiroi-meta` is not part of what runs a graph.
- **An output shows what goes through it here.** A Transform takes any shape, but
  with a circle linked it gives a curve, in the color of curves. The editor asks
  the lowered graph for it (`Graph::carried`). That takes about 0.5 ms for the
  meadow, once after an edit which changes links. A drag, also one of a parameter
  of the graph, keeps what was found out before, as another number in the same place
  changes no type. The first version forgot it for parameters, which made each
  frame of such a drag of the meadow 0.3 ms longer.
- **Many parts are one pin.** The tooltip says how many, like *Surface, 7 parts,
  2 materials*, since each part is a draw of its own.
- **The exact type is in one place:** small, next to the outputs in the inspector.
- **Brackets say how many shapes there are.** References are a list, however they are
  grouped inside. Points spread over a surface are a list too, though all that is
  stored is how to make them.
- **Only a link which makes shapes of references is dotted**, as it takes memory for
  every reference. A circle which becomes a curve looks like any other link.
- **Errors use the words of the sockets:** *Profile of Sweep takes a curve, and
  this is a surface.* `LowerError` itself keeps the ids, for code and for logs.
- **What a graph shows is named after the label of the socket.** The curve of a
  NURBS node comes out as `curve` and not as `segments`. Names in saved graphs stay.
- **Conversions are not in the palette:** To Curve, Points to Poses, Realize
  Instances and To NURBS Surface happen at the link. Files which have them still
  open.

## Tried or rejected

| Idea | Why not |
|---|---|
| Fewer types inside | Each one has kernels and shaders made for it. A sphere as a NURBS surface would take 2 KB instead of a few words |
| One kind for curves and surfaces | A Sweep, a Loft and a Sample Curve only take curves. The color says so before a link is tried |
| References as a kind of their own | A tree which was moved is still a tree. How many there are is what the brackets are for |
| A color for each type, similar ones next to each other | Nobody can tell nine greens apart, and a curve and the profile it fits into had two colors |
| Hiding that a value is per pixel | It can not make geometry, so links would be refused without a reason |
| Showing how many references a dotted link makes | The count is known only after it ran, and may only be known by the GPU |
