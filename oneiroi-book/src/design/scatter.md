# Scatter

**Distribute Points** spreads points over a surface, and **Reference on Points**
puts references on them. Neither makes the points or the references: each view makes the
ones it can see, on the GPU, in every frame. A meadow with a million references
takes as long to edit as one with ten thousand.

## A type says what happens while drawing

- Distribute Points gives a `distribution`: the surface itself, and a recipe of
  16 words. Reference on Points turns it into `scattered`, which is drawn.
- **Lowering decides by type**, the way it does for every generic node. There is
  no setting, since storing the references has no advantage in speed.
- The surface is part of the value and does not come along beside it.

## Points which stay where they are

The algorithms are [Points in tiers](../algorithms/points.md#points-in-tiers) and
[Points for a view](../algorithms/points.md#points-for-a-view).

- **A tree over each patch:** every cell of it has a point. Its number is a hash
  of the seed, the group, the element and the cell. It does not depend on the
  camera, the density or the key of the value.
- **Coarser is a subset of finer.** More density or coming closer only adds
  points, and none ever moves.
- **Far away** the finest tiers fade out. A new one grows in.
- **Even over the area:** a random point is kept by how much the patch is
  stretched there. A grid is not thinned that way, since it would get holes.
- **The spacing of a grid** is even by default: the first cells of each patch
  fit its size.
- **Random numbers of a reference** come from its point. They once came from its row,
  which the GPU hands out anew each frame, and flowers changed their colours.
  The [size and turn](./placing.md) of a reference come from the same number.
- **The pose of a point turns the same way round as the pose of a curve:** normal,
  binormal and tangent like `x`, `y` and `z`. It once was the mirror image, which no
  rotation can be, and references turned as their pose lay in odd directions.

## Limits on the GPU

Each scattered value has room for 2^18 references per view, and fewer for a
shape of many patches. Where more would be seen, the GPU raises the fade until
they fit, without the CPU knowing. For a few frames, some references may flicker.

The rows of the references are written to a buffer in every frame, against the rule
to recompute. Otherwise every vertex of every blade would evaluate the ground
again.

## Tried or rejected

| Idea | Why not |
|---|---|
| Seeds from the key of a node | Every step of a slider would move every reference |
| Cells in world space | References would swim when the ground is edited |
| Finding out in the whole graph whether a value is only drawn | A graph would have to be lowered once for each place it is used in |
| One node for scattering | It costs the same, and artists know the two |
| The same number of points in each tile | Far tiles would cost as much as near ones |
| Working out rows in the vertex shader | The surface would be evaluated for every vertex |
| A pipeline for each pair of surface and shape | One generator per surface and the usual draw per shape do it |
| Room from counts on the CPU | A readback |
| A setting to store the references | Never faster. Only a node which needs them as data should do it |
| A limit on the depth of the tree | Cells which fit the patch to begin with keep it shallow |
| One workgroup for a large cell | It looped over 4096 parts: 303 µs, and 6 with a workgroup for every 64 |

## Next

- **Realize**, to store the references where a node needs them. The number of references
  is only known on the GPU, so it waits for values with such a length.
- **Inside and Edges** of a shape can be chosen, but no surface supports them yet.
  They are planned where they have a closed form. The inside of any free-form
  surface has none.
- **References, curves and other scatters** to spread points on.
- **Other shapes far away**, one room for all scatters of a view, and settings
  for room and fade.
