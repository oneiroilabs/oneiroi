# Surfaces

## Exact shapes

A sphere is stored as its frame and its radii, and drawn from that. Torus,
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
frame along the curve, which is the same all around a ring. This made meshes on
the CPU nearly twice as fast without changing a bit of the result. Mesh shaders
keep a row for each ring in workgroup memory for the same reason.

## Segments of curves

- A segment stores its coefficients, its length and the normals at both ends.
- **Tangents at its ends are not stored.** They follow from the coefficients
  with a few additions. Evaluating the curve three times for them was the cost:
  without that, a frame took 60 instead of 109 ns on a cloud machine.
- **`EvaluatedFrame` has no padding.** It takes 48 instead of 64 bytes, because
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
| A stored material in each patch | See [Materials](./materials.md#tried-or-rejected) |
