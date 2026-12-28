# Surfaces

## Right-handed

`x` goes to the right, `y` up, and `z` towards whoever looks at the front. Angles,
normals and the order of triangles all follow from that: a triangle turns
counter-clockwise seen from outside, and Revolve turns right-handed about its
axis. Bevy, Godot and glTF have it the same way, so a host takes over points as
they are.

The camera of the editor was left-handed once. It showed every graph and every
image of the light around as its mirror image, and nobody noticed until we put it
next to Bevy. A test keeps it right-handed now. DX12 does not ask for either: only its clip space
is given, and wgpu has the same one on every backend.

## Exact shapes

A sphere is stored as its pose and its radii, and drawn from that. Torus,
Cylinder, Cone, Disk and Plane are types of their own too.
- **NURBS patches are only for free-form surfaces**, like those of Revolve and
  Loft.
- **To NURBS Surface** is put in by lowering, only where a node needs control
  points. It makes the same number of patches for every shape of a type, so its
  length is known without reading anything back.
- **Partial shapes**, like half a sphere, are not there yet. They would be
  angles on the same types.

## Evaluating a patch

A surface is evaluated in two steps: `row(u)` finds what all points at one `u`
share, `at(row, u, v)` gives a point. For a sweep, most of the work is the
pose along the curve, which is the same all around a ring. This made meshes on
the CPU nearly twice as fast without changing a bit of the result. Mesh shaders
keep a row for each ring in workgroup memory for the same reason.

## Segments of curves

How they are made and what is found of them: [NURBS into Bézier segments](../algorithms/curves.md#nurbs-into-bézier-segments),
[Rotation minimizing pose](../algorithms/curves.md#rotation-minimizing-pose), [Length of a curve](../algorithms/curves.md#length-of-a-curve). For
what is made of curves: [Loft](../algorithms/curves.md#loft), [Sweep](../algorithms/curves.md#sweep) and
[Revolve](../algorithms/curves.md#exact-arcs-and-revolve).

- A segment stores its coefficients, its length and the normals at both ends.
- **Tangents at its ends are not stored.** They follow from the coefficients
  with a few additions. Evaluating the curve three times for them was the cost:
  without that, a frame took 60 instead of 109 ns on a cloud machine.
- **A pose takes one evaluation and no quaternions,** see
  [At a `u`](../algorithms/curves.md#rotation-minimizing-pose). It is most of what a vertex
  of a tube computes: 561 instead of 1114 vector instructions, counted with Mesa's compiler
  for a Radeon.
- **`Pose` has no padding.** It takes 48 instead of 64 bytes, because
  the store is read word by word.

## UVs

- Every surface has a **surface UV**, from 0 to 1 on each patch.
- **UV in Meters** keeps a pattern at its size on any shape. It is worked out in
  closed form for primitives, and from the lengths a sweep already has for tubes
  and sweeps.
  - It is exact where a surface can be laid flat. A sphere is exact only along
    its equator and from pole to pole.
  - At mitered corners nothing flat follows both sides, so it stays unbroken
    and stretches near the cut.
  - Free-form NURBS surfaces give their surface UV for now.
- Tangents for textures are not stored.

## Tried or rejected

| Idea | Why not |
|---|---|
| Making every primitive a NURBS surface | It loses the exact shape, and a sphere would take 2 KB instead of a few words |
| Leaving out the patches of faces without size | The number of patches would depend on values, which takes a readback |
| Storing the tangents at the ends of a sweep for each ring | All vector arithmetic was only about a quarter of drawing 2000 tubes (0.38 ms), and this is a small part of it. It was judged from a capture, and not built |
| Left-handed, as is common with Direct3D | Every host we have is right-handed. Each would have to turn `z` around, and so would a game for every point it hands to a graph or reads from one |
| A stored material in each patch | See [Materials](./materials.md#tried-or-rejected) |
| Finding how far a segment twists as an integral, instead of stepping along it | The angle is the area its tangents enclose on a sphere, so a few points of a Gauss rule should do. With 5 to 16 of them it was exact on gentle segments, but up to more than 80° off on wild ones, where the tangent nearly turns around |
