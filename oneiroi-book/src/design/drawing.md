# Drawing

`DrawStage` draws elements straight out of the pages they are stored in. No
mesh is made: every vertex is worked out in the shader from its patch and its
index.

It has no light and no passes of its own. Whoever draws with it brings both: the
`Renderer` of `oneiroi-render`, which the editor uses, or a game engine like [Bevy](./bevy.md).

| | `DrawStage` | `Renderer` |
|---|---|---|
| Finds what is seen and how fine it is | ✓ | |
| Compiles shaders, holds images and material values | ✓ | |
| Depth buffer, passes, the shadow map of the sun | | ✓ |
| What a material looks like in the light | | ✓ |

## A frame

Before the draw, compute passes find what there is to see, for all views
together and without any readback:
1. **Split:** cut large primitives into pieces.
2. **Look:** evaluate 21 points of each piece, to find how many steps its sides
   and its inside need, and whether it can be seen at all.
3. **Sort** the pieces by how many steps they take.
4. **Draw** them with indirect draws. Neighbouring pieces agree on their shared
   edges, so there are no cracks.

Finding the detail once per piece replaced finding it for every vertex.

**One encoder:** the compute passes are recorded right before the draw, into the
same encoder. A submit of their own left the GPU idle for about 0.06 ms longer.

**All views at once:** arguments are written once per frame for all views, and
each step is one pass for all of them. When every value had submits and
writes of its own, the palace with its 19 values took 34 ms of preparing per
frame on a laptop.

## How fine

The algorithms behind it are in [Detail](../algorithms/detail.md).

Detail is the **distance from the true surface on screen**, in pixels: half a
pixel by default. A flat patch takes a single step however large it is.
- **Small shapes have a limit:** nothing gets finer steps than a circle with a
  radius of 16 pixels would. Without it, the meadow needed almost twice the
  triangles, and 4.7 ms instead of 3.0, for detail nobody sees. The price is
  that small rings stay a little angular.
- **Small references skip the look**, see [below](#one-detail-per-reference). That is most of a meadow seen from above. Together with looking at every
  point only once, it took the look from 3.6 to 1.0 ms there.

It used to be a fixed length of a step in pixels. The change made the palace
41,000 instead of 167,000 triangles, and a close view of a million references 34%
faster.

### One limit for every screen

What is too small to see does not depend on pixels but on the angle they have for
the eye. So all limits are **in pixels of a usual screen** at arm's length, and are as
much larger as the window is scaled. On a 4K screen at 150% that is 0.75 pixels for a
surface, 18 for a reference which becomes a quad and 9 for one which is thinned out.
- **The system knows the scale already,** and nobody has to be asked for a distance.
  Only a television reports nothing useful: there a game sets `Oneiroi::coarseness`.
- **There is one number, not one per limit.** The size of the view which the shaders
  measure with is divided by the scale once, so no shader has more to do. At 100% the
  picture is the same as before, bit for bit.
- **The editor had a picker** from *finest* to *coarsest*, and one for 20,000 triangles.
  It moved the first limit only. *Finest* cost up to 29% more GPU time close to a
  meadow, with nothing to see for it. *Coarsest* saved nothing in a forest, where small
  references are at their fewest steps already. Who wants to look closer zooms in.
- **An artist can still see the steps** with the *detail* colours.
- **The shadow map keeps its own limit,** a texel. It is not on the screen.
- **Grass gets sparser on a dense screen,** as sparse as it is on a usual one. Its points
  fade out by the same limit, and the blades which stay are not made wider as thinned
  out references are. With twice the pixels at 200% that is easy to see in a meadow.
- **A picture which is enlarged,** as with DLSS, has larger pixels than the screen.
  Bevy and Godot take that into account, so nothing is finer than what is drawn and nothing is
  made coarser twice.
- **In Godot** it is the scale of the screen the main window is on. A project which is
  stretched to its window is as fine as the pixels it really has, not as the size it was made
  for.

On an RX 7800 XT with the clock held, a picture of 3840 by 2160, in µs:

| Scene | As at 100% | At 150% | Triangles as at 100% | At 150% |
|---|---:|---:|---:|---:|
| Forest of 800 trees, from within | 2999 | 1733 | 4.3 M | 1.7 M |
| The same from above | 1398 | 1279 | 1.3 M | 1.2 M |
| Meadow | 1695 | 962 | 2.2 M | 0.7 M |
| Palace | 264 | 258 | 59 k | 51 k |

So a frame at 4K takes little longer than one at 1440p, where the forest took 1667. All of
this was timed before there was a [fixed room](#fixed-room-for-what-is-seen), which makes
the culling faster.

Judged with [FLIP](https://research.nvidia.com/publication/flip), half a pixel
changes 0.4% of a palace in a way one may see, a pixel 1.4%: round arches begin to show
straight pieces.

### A budget for the time of a frame

The algorithm: [Strain of a frame budget](../algorithms/detail.md#strain-of-a-frame-budget).

A host can say how long the device may take for a frame. While it takes longer, everything
is drawn coarser than what can be seen, up to twice, and finer again once there is time. It
is off unless a host sets it: *Frame rate* under the preview of the editor,
`Oneiroi::frame_budget` in Bevy, and the project setting `oneiroi/drawing/frame_budget_ms` in
[Godot](./godot.md#a-budget-for-a-frame).

- **It is one factor, the strain.** It divides the size of the view once more, like the
  scale of the window. So it moves all limits together, and no shader knows of it.
- **It is about the whole frame,** with everything the host draws, and is meant to be the
  time between two frames. The next paragraph says why.
- **It learns from timestamps,** two for each frame, which arrive some frames late. This is a
  readback of 16 bytes, only with a budget, and nothing waits for it. The CPU
  can't know the time in another way: what is drawn is only counted on the device.
- **It stays between 80 and 95% of the budget** and changes nothing in there, so it does not
  swing. It rises within a few frames, falls by one in a second, and one slow frame alone
  does nothing.
- **Shadow maps keep their detail,** except in Godot. Shadows which change with the load are easy to see.
- **The editor refines what stands still:** 150 ms after the last change it draws once more as
  fine as can be seen. That frame is not measured, and the next drag goes on with
  the strain of the last one.

**A device lowers its clock when it has time to spare,** and the same work takes longer
then. This was measured before anything was built, on an RX 7800 XT with its clock free,
going through a forest at 3840 by 2160:

| Frames a second | Passes, ms | Fixed work next to them, µs |
|---|---:|---:|
| As many as it can | 1.58 | 92 |
| 240 | 2.37 | 139 |
| 60 | 2.46 | 142 |

A budget of our own passes alone, 20% above what they take at the full clock, was
misled by that: at 60 frames a second it drew the forest 1.3 times coarser at this size and
1.75 times at 2560 by 1440, where each frame had more than 80% of its time left. With a budget
of the whole time between two frames that did not happen. The clock was only low while
the passes took less than about 60% of it, and there the budget has nothing to do anyway. Where
they needed all of it, at 7680 by 4320 with 240 frames a second, the clock stayed up.

Going around a forest of 800 trees and closer to it on the same card, its clock free,
a minute for each row, in turns without and with a budget (`RATE`, see
[the benchmarks](https://github.com/oneiroilabs/oneiroi/blob/main/benchmarks/README.md)):

| Picture | Frames a second | Too long without | With | Slowest 1% without, ms | With | Coarser, median |
|---|---:|---:|---:|---:|---:|---:|
| 3840 by 2160 | 60 | 0% | 0% | 6.26 | 6.26 | 1.00 |
| | 165 | 0% | 0% | 4.22 | 4.21 | 1.00 |
| | 480 | 56.1% | 0% | 4.06 | 2.03 | 1.34 |
| 7680 by 4320 | 60 | 18.1% | 0% | 19.04 | 16.16 | 1.00 |
| | 165 | 29.3% | 0.1% | 18.80 | 5.93 | 1.23 |
| | 240 | 100% | 22.3% | 18.79 | 5.00 | 1.81 |

The frames which are still too long at 240 are all at the limit of twice as coarse. With 20,000
trees and 408 frames a second, where 3.06 ms had to become 2.45, almost every frame was at the limit and 73% were
still too long. The strain never went up and down from one frame to the next, and its
largest step was 0.017. Without a budget no frame takes longer than before.

What it can't do:
- It never saves the first slow frame, as it only learns of it afterwards.
- What does not depend on detail stays: culling, and all the host draws itself. If that
  alone is over the budget, everything of ours is drawn twice as coarse for little.
- Detail comes back slowly on purpose. After a close look it was still 1.76 times coarser
  where the frame already had a third of its time left.
- A budget much shorter than the time between frames draws coarser for nothing.
- The picture depends on the speed of the machine. So nothing which has to look the same
  twice, such as a picture which is saved or a benchmark, should have one.

## One side

Surfaces have one side, where their normals point. Pieces which face away are
left out in the look, and triangles by the rasterizer. A material can ask for
both faces, as leaves and grass do. The *facing* colours of the viewport show
what is turned the wrong way in red.

## Many references

A piece which is looked at has a record of 36 bytes. Reserving one for each patch
of each reference, seen or not, crashed the editor: 180 cherry trees in the meadow
needed more than the 128 MiB a device binds by default. The blossoms of 400 of
them have 16.2 million patches, and in the views we measured none of those needed
a record.
- **References which skip the look have no record.** Their patches go right into the
  sorted list, 4 bytes each. Its first bucket is the one of a single step and
  starts at 0, so their places are known before anything is sorted, and the
  sort does not go over them again.
- **Which way such a patch goes around** is kept in its entry. The mesh shader
  found it at first, from five more points: it took up to 135 instead of 89 vector
  registers, so fewer of them ran at once, and small scenes were drawn 2 to 4%
  slower.
- **There are records for 2^20 pieces at most** where every patch can be drawn
  with a single step. Should they run out, the rest is drawn with one: coarser,
  but there.
- **Materials with one side** look at small references as well while there is room
  for all, since the look leaves out what faces away. With more references than
  that the rasterizer does it.

## One detail per reference

The algorithm: [Grids for whole references](../algorithms/detail.md#grids-for-whole-references).

Looking at a patch takes about 7 ns, more than drawing the few triangles of a small
one. So the culling picks **one detail for a whole reference** while it is small, and
only large references have their patches looked at.
- **Three grids of steps for a shape,** at most 32 cells each. The CPU finds them
  from the patches, once for as long as the shape stays the same: how far they
  bend and twist says how large a reference may be on screen for each grid to be close
  enough.
- **No grid has too few steps for the shape to be there.** A leaf which ends in a
  point both ways gets two, a tube four around. With one, nothing of them is left.
  Patches without any size, which a sweep has where a cap or a joint of its scale
  is not there, do not count: they looked like points and gave every tube with one
  of them two steps along, so twice the triangles.
- **A flat patch takes a single step, however it is twisted within its plane.** The
  fan of a cap is far from a parallelogram, which would bend an image at the diagonal
  of every cell. It bends nothing else, so it counts only for a material which reads
  where it is along the surface, found in its shader. Before, the caps of a brick
  made all of its patches take eight cells: 192 triangles instead of 24. A patch
  counts as flat if its normals are within a degree. What is looked at patch by patch
  still takes the steps: the shader would have to know the material, and those are
  few.
- **All patches of a reference have the same steps,** so nothing cracks along their
  edges. Where an edge runs along one patch and across the next, both ways get as
  many steps.
- **Each grid is one draw for all references which use it,** as large as the shape. The
  vertex shader works the points out as before, and nothing is stored. The references
  are in four lists in two buffers, which fill from both ends: a list needs no size
  before, and nothing is read back. A workgroup takes its places in all lists at
  once.
- **There is room to look at 2^20 patches** where a shape has grids. References beyond
  that are drawn with the finest grid.
- **Not used** for shapes of more than 16384 patches, where groups of different
  lengths would leave most of a draw empty, and where one side is shown but the
  patches of a shape go around different ways. Those are looked at as before.
- **References are always drawn with vertex shaders,** as mesh shaders take almost three
  times as long for a few triangles.
- The [RDNA guide](https://gpuopen.com/learn/rdna-performance-guide/) asks for few
  barriers: the grids add no pass, as their draws are written along with the ones of
  the buckets. It also asks to leave out empty draws with a count. We do not: there
  are always 67 draws, of which most are empty, as there were 64 before.

On an RX 7800 XT with the clock held, 1440p, the frame in ms:

| Scene | Before | With one detail per reference | And an index buffer |
|---|---:|---:|---:|
| Forest of 800 trees, from within | 31.2 | 10.3 | 5.2 |
| The same from above | 19.6 | 7.0 | 3.6 |
| Meadow | 4.5 | 1.5 | 1.1 |
| A million scattered spheres, close by | 2.6 | 2.8 | 1.4 |

What is left of the forest is the draw itself, 75 to 82%, and the culling, 12 to 18%.
A million leaves are in `benchmarks/leaf.md`.

## Far references

The algorithm: [Thinning out](../algorithms/references.md#thinning-out).

Blossoms of two pixels each still take two triangles for each of their 13
patches. So references smaller than 6 pixels are **thinned out**: the smaller they
are, the fewer stay, and those are drawn larger, so that all together cover as
much as before. This is the stochastic simplification of Cook et al. (2007).
- **Which ones stay** follows from a number of the reference, not from the camera:
  coming closer only adds some, which grow in. Nothing pops.
- **At least one in 16 stays**, four times as large. Leaves used to vanish below
  a pixel and left bare trees. Now they do so at a quarter of the size.
- **They grow around their middle.** Around their origin, what is far from it moved
  away: the chimneys of a city floated above its roofs, as the origin of each is at the
  ground. Values in many places, as in Bevy and Godot, still grow around their origin.
- **In Godot they stay in the planes they are in at their own size.** Four times as large is also
  four times as thick: bricks stuck out of their wall, covered the windows next to them and
  shaded the wall. Now each point is pushed away from the camera, or from the sun in its shadow
  maps, until its face is where it is without that (`settle.wgsl`). That is along the line of
  sight, so nothing moves on the screen, and only what is hidden changes. It takes the normal of
  each vertex, which is most of what one costs in the depth and shadow passes, so only shapes
  thicker than a quarter of their length get it, like bricks, and of those only enlarged
  references. Leaves and twigs stick out of nothing. Our own [quads](#quads-for-the-smallest-references) solve the same in another way.
- **Which ones stay has nothing to do with their colour.** It once followed from the same
  number which Random per Reference gives a material with seed 0, so far away only references
  with low numbers were left, and with them only some of the colours.
- **Only in values of 8192 references or more.** Fewer cost little, and are more
  often things of their own, like the posts of a fence. Of entities which are
  drawn at once in Bevy, it is how many references each of them has, so that a tree
  looks the same however many others there are.
- **Without perspective** a reference can be thinned out however large it is, as nothing is
  too near for it: the test for that took a distance which is always 1 there.
- The culling decides it, for each view on its own, so the shadow map has its own
  selection. What it decides goes next to the row in the list of visible references.

A meadow with 800 trees went from 63 to 20 ms seen from above and from 172 to
32 ms from within (RX 7800 XT at held clocks, 1440p). A million scattered references,
which are thinned out by their own generator already, take 1 to 2% longer: their
size is read as well, though it is always 1.

## Quads for the smallest references

The algorithm: [Quads](../algorithms/references.md#quads).

A twig of three pixels took 80 triangles, and two thirds of the triangles of a forest
were twigs. So references up to **12 pixels** across are a **single quad** each, in a
colour of their shape.
- **The quad faces the camera.** It is as long as the shape seen from there, and as
  wide as it takes to cover as much: the CPU looks at the shape from 81 directions
  and notes how much of its area is behind another part.
- **It leans like the shape and is in front of it.** It goes through the shape's axis as
  it is in space, moved to the closest point of a box around the shape. At first it
  went through the middle, flat to the camera. A brick is set into mortar up to a
  centimetre below its face, so from the side half of each quad was behind it, and walls were
  grey from afar.
- **What is flat lies in the plane of the point it takes its colour from,** if that is
  behind the front. The top of a slab inside of a house is behind the walls, while its
  front is before them: in a city from above the stone bands of the floors covered a third
  of the picture instead of a hundredth. How far in front of that plane a quad may be follows
  from how thick the shape is against its width, so a brick stays in front of its mortar.
  One which stands for many others lies in the plane as well, whatever it is: it is as wide
  as several, and bricks came out of the wall over the windows of far houses.
- **All of it is worked out as the shape is turned itself,** where its axes, points and
  planes are known, and only the result is turned into the world. The first version turned
  each of them, and found the plane from the point the surface gave: 160 more vector
  instructions and 2 more registers for each vertex, and forests and the city took 2.4 to
  2.9% longer on an RX 7800 XT. Now there are fewer instructions than without the plane.
  What is left is 0.5 to 0.6% in the forests, and 0.7 to 1.5% in the city.
- **Its colour is the one of a single point.** The shape has 16 points spread over its
  area, and the number of the reference picks one of those which are seen. So nothing is
  averaged, no material needs a second shader, and the light is worked out as for any
  other point. Many references together have the colours of the shape.
- **Only points which are seen.** Blossoms in the grass are flat bowls, seen from the
  side. With the points on the inside of their front petals they were 19% too bright.
  Now it is 9%, as the directions are 22 degrees apart.
- **The quads have the list of the coarsest grid,** so the culling knows nothing of
  them. What is larger starts with the coarsest grid which is fine enough beyond 12
  pixels.
- **Quads for the sun are behind the shape.** They face the sun and not the camera, so
  they would stick out of the quads of the camera and shade half of each.
- **912 bytes for each shape,** worked out when the shape changes, and uploaded then.
  That took 2 to 10 ms at first, which is a lot while someone drags a slider. Now
  it is about 1 ms on a slow machine: 32 pixels each way are enough to see what
  hides what, and the picture from behind is the one from the front.
- **Only in values of 8192 references or more,** like thinning out. Quads take the place of a
  grid, so what is larger than 12 pixels may get a finer one than before. In the palace,
  which has few small references, that was half as many triangles again.
- **Each quad is worked out once, for all of its corners.** Which point is seen, how long and
  how wide the quad is, and how far it is in front takes three loops over the 16 points and is
  the same for its four corners. So a compute pass does it for every quad which
  is drawn, once the patches are sorted, and the vertex shader only reads the result. Before, four
  corners were four times the work.
- **What is kept of a quad are 16 bytes:** which way it is long in the world, half its length
  and width with 14 bits each, the number of its point, and how far each corner is in front.
  All lengths are fractions of the length of the shape. That is off by less than a hundredth of a
  pixel at 12 pixels. The position, the normal and the colour are worked out again from the row of the
  reference, which the vertex shader reads anyway: with them it was 48 bytes. The quads are
  behind the lists of visible references, so nothing more is bound.
- **One shader for all shapes.** A quad needs only the row of its reference and what is known
  of the shape, not the shape itself. No type and no material waits for another pipeline.
- **Nothing is dispatched for a view without quads,** and the pass which sorts the
  patches writes how many workgroups it takes. The CPU never learns it.
- **Not used** for shapes of more than 64 patches or of several groups, and not for
  values in many places, which would each need their own: all in Godot, and in Bevy those
  without [very many references](./bevy.md#very-many-references).

**What to compare with matters.** Against the drawing of today, quads made trees 4 to 8%
darker, and it looked like a mistake of theirs. Against a picture with 16 times as many
pixels, the quads are right to 1%, and it is the shapes drawn as they are which come out
4% too bright. While the camera turns by less than a pixel per frame, trees change
20% less from frame to frame than they did, and grass as much.

On an RX 7800 XT with the clock held, 1440p, in µs:

| Scene | Frame before | After | Triangles before | After |
|---|---:|---:|---:|---:|
| Forest of 800 trees, from within | 4145 | 1710 | 10.2 M | 1.7 M |
| The same from above | 2696 | 1247 | 6.2 M | 1.2 M |
| Meadow | 1061 | 832 | 1.5 M | 0.7 M |

Since each quad is worked out once, on the same card in the same way:

| Scene | Frame before | After | Of which the quads |
|---|---:|---:|---:|
| City of a billion bricks, from above | 5103 | 2880 | 244 |
| The same from inside | 10382 | 8483 | 254 |
| City of 9.4 million bricks, from inside | 6324 | 5355 | 120 |
| Forest, across | 1588 | 1187 | 56 |
| Forest, from above | 1130 | 885 | 35 |
| Meadow | 785 | 745 | 12 |

What has no quads takes as long as before.

In the first version, with quads for few references as well, the forest from above took 1038. But a fence post or a
fruit on its own is no part of a crowd, and one flat colour would show. A draw of many tiny
references which are no quads takes 2 µs longer, 38 instead of 35: the vertex shader asks for
each whether it is one, and reads a little more.

## Many references at once

The algorithm: [Clusters and sections](../algorithms/references.md#clusters-and-sections).

Most references to a forest are left out: beside the picture, or thinned out far away.
Finding that took a read of 40 bytes for each. But references which follow each other
are mostly close together, as the leaves of a twig are made one after the other. So
64 of them are a **cluster**: a sphere around all of them, and the radius of the
largest one.
- **A workgroup looks at its cluster first.** If that is outside of the view it is
  done. If not, the cluster says how large a reference in it is at most on screen, and
  the ones which are thinned out even then are left out before their row is read.
- **The picture is exactly the same.** A cluster only leaves out what the test of
  the reference would leave out too. A test compares both, pixel by pixel.
- **The GPU finds the clusters** when a view shows the same references a second time in
  a row. While a tree is dragged they would change with every frame, and
  finding them takes longer than they save. All views share them.
- **From 65,536 references on.** With ten thousand the culling waits for memory, but is
  not busy with it, and a cluster is one more wait: the meadow and the palace took
  5 to 7 µs longer. Fewer references have the shader they had before, without a cluster
  in it.
- **Not for values in many places,** as in Bevy, whose clusters would have to be
  moved to each place first, nor for references on points, which leave out whole cells
  already.

On an RX 7800 XT with the clock held, 1440p, in µs:

| Scene | Culling before | After | Frame before | After |
|---|---:|---:|---:|---:|
| Forest of 800 trees, from within | 655 | 227 | 5253 | 4618 |
| The same from above | 642 | 209 | 3638 | 3031 |
| Meadow | 59 | 59 | 1071 | 1071 |

The RDNA guide asks to read memory next to each other and to end threads early.
Forest close by, the culling reads 48 instead of 215 MB per frame.

## Places of a block

What references stand for is often references itself: windows of houses, stones of walls, leaves of trees.
Reference on Points gave each reference to each of them a row of 40 bytes: 129 MB for the
leaves of 800 trees, 3.2 GB for 20,000. Now it keeps **the rows of one block and a row
for each place it is put**. This is for references to anything, nothing asks what they are.
- **A value is still one table of rows,** the places first and then the rows of one
  block. How many are places are words of the total, which every value of
  references has had before. No new type, no port an artist could see, and nodes which
  only pass references on did not change.
- **Copy `i` is row `i % block` in place `i / block`.** That is the row it had
  before, so the random numbers of materials, which references are thinned out, and the
  clusters stay what they were. A test compares pictures with those of a row for
  each: at most 3 pixels differ, by rounding.
- **From 65,536 references on, and only if it takes fewer rows.** Smaller values keep a
  row for each reference: it is one read instead of two, and there is little to save.
- **A reference never reads more than two rows.** References to places are either more places of the same
  block, or places of a block which is all of the given references, whichever has fewer
  rows. Only where that is still very many, there are [places in places](#places-in-places).
- **The choice follows from lengths alone,** which the CPU knows before a kernel
  runs. Nothing is read back for it.
- **Transform moves only the places,** so dragging all of them writes a row for each place.
- **The shader which culls has a version for it,** as others would pay for it with
  registers. The ones which draw have a branch: the RDNA guide asks for few
  pipelines, and each material would have needed another one.
- **What all references share is worked out once, on the CPU:** how long the rows of the
  camera's matrix and the normals of its planes are, and one divided by the rows of a
  block. RDNA 3 has no scalar unit for floats and no whole division, so every reference
  paid for both. See [what it took first](#tried-or-rejected).
- **Hosts say whether they can draw it,** with `NodeRegistry::with_places`. The editor,
  [Bevy](./bevy.md#very-many-references) and [Godot](./godot.md#drawing-surfaces) do.

| Forest | References | A row for each | Places |
|---|---:|---:|---:|
| 20 by 20 trees of each kind | 3.2 million | 129 MB | 5 MB |
| 50 by 50 | 20 million | 809 MB | 4 MB |
| 100 by 100 | 81 million | 3235 MB | 11 MB |

Values just below the limit keep their rows, which is why the first forest takes more
than the second.

On an RX 7800 XT at held clocks, against a row for each reference:

| Scene | Culling before | After | Frame before | After |
|---|---:|---:|---:|---:|
| Forest from above | 210 µs | 182 µs | 2.70 ms | 2.69 ms |
| Forest close by | 227 µs | 187 µs | 4.15 ms | 4.10 ms |
| Meadow | 59 µs | 56 µs | 1.06 ms | 1.06 ms |
| Palace | 64 µs | 61 µs | 0.225 ms | 0.222 ms |

The draw of the forest from above takes 1% longer, as each corner reads two rows.
The split and the look of the palace take 0.5 µs longer each. Captures show the same
waves, but up to 4 more registers. That is most likely the branch for places in the
shaders which draw, which is there whether references are places or not. The culling
saves three times as much in the palace.

## Places in places

Bricks in walls, walls in houses, houses in districts: merged into one list of places, a thousand
walls in each of a thousand districts are a million places again. So where that would be
more than 2^19, the outermost places stay rows of their own, **in front of the inner ones,
which are there once**. 1000 bricks in 1000 walls in 1000 districts are 3000 rows instead
of 1,001,000, 120 KB instead of 40 MB, and to move a district changes one of them.

- **Outer places are paid for only where there are some.** A view of such a value has one more
  pass, *Outer*, which finds the outer places it sees, 64 of the inner units at a time.
  *Units* then opens those: it puts outer and inner place together, and looks at the sections
  as ever. Values without outer places run the shaders they had, and even the pipelines
  are only compiled once a view needs them.
- **The view makes the places it draws.** Units of which a reference stays get a row, in a buffer
  with the rows of the block behind them. So for the draw it is a value without outer places, and
  no shader which draws knows of them. That is room for as many places as references are
  drawn, 42 MB for each view, which is why few places are merged: their rows are less.
- **One list of outer places is enough for any nesting.** References to places in places only get more
  outer places. References are counted with 32 bits, so with 2^19 places of a block or more in
  front of them, there can't be many.
- **A block has less than 2^13 rows then,** as there are more than 2^19 places of it and
  less than 2^32 references. So the references to all places of a view can be counted as well.
- **Random numbers stay.** A place of the view keeps the number its first reference has among
  all, wherever its row ends up in this frame. A test compares pictures, with a colour for
  each number, with those of merged places: at most 2 pixels differ, by rounding.
- **More units may be seen than are listed.** Then those whose reference would stay last are
  left out at once, and the ones which are listed count for them. A view of 2.25 million
  blocks is covered as evenly as one of a quarter of a million.
- **Whether there are outer places follows from lengths,** like for places. Nothing is read back.
- **The box around it all looks at few places.** The editor asks for it to aim the camera.
  Only places whose box, turned with them, reaches further than what is known are looked at
  row by row. With a sphere for each block instead, every house on a plane seemed to reach
  higher than the others, and the CPU went through the rows of 920,000 houses, over 20
  seconds.

3.8 billion bricks in 48 by 48 districts, with 921,600 houses of each kind, on an RX 7800 XT
at a held clock, against the same places merged:

| | Merged | Outer places |
|---|---:|---:|
| Inside | 11.81 ms | 11.11 ms |
| From above, culling only | 9.32 ms | 5.78 ms |

From above every brick was too small to be drawn then, so that is what it took to find
out. Now [they do not vanish](#fixed-room-for-what-is-seen).

*Outer* takes 4 µs of that. *Fit* and *Spread* take 23 to 36 µs more than before, *Units* and
*References* milliseconds less. A value with fewer places than that is merged: a billion bricks
still are 16,384 houses with the bricks of one.

## Fixed room for what is seen

The algorithms: [Fitting into the room](../algorithms/references.md#fitting-into-the-room) and
[An order which is never stored](../algorithms/references.md#an-order-which-is-never-stored).

The lists of visible references had room for all of them, 16 bytes for each and view: more
than the rows once took, for the camera and the shadow map each. Of many references most are
never drawn, but which ones only the GPU knows. So a view of
[places](#places-of-a-block) has **room for 2^20 references to a value, 16 MiB**, and where
more are seen it thins them out until they fit. Four passes do that:
1. **Units.** The block is cut into sections of up to 2048 rows. A section in one of the
   places is a unit. Those which can be seen are counted by how large their
   largest reference is on screen, four steps for each doubling.
2. **Fit.** From these counts follows how many references stay. 64 threads try 64 ways to
   thin them out, from the most references to the fewest, and the picture takes the first
   which fits, in between two of them so that nothing jumps. While all fits it is as ever:
   from 6 pixels on, and to a sixteenth at least while those can be seen.
3. **Spread.** Units are cut into packets of 64 references. A near one has all its clusters. A
   far one has as many packets as references to it stay, and **the others are never read**.
   Up to 16 references to a far one are no packet but listed one by one, or most threads of a
   workgroup would have none.
   They go through the same dispatch as the packets. As one of their own it had to wait for
   the packets, as both write the same lists, and small forests lost 1% of their frame.
4. **References.** Each packet is culled reference by reference as before.

- **It is for any references in places,** and nothing in it asks for more than that. Sections
  leave out most where rows next to each other are close in space as well, as they mostly
  are after Reference on Points. Where they are not, more units are looked at, and the
  picture is the same.
- **The room follows from memory and pixels,** not from a scene: half as many references
  of 6 pixels cover a picture of 2560 by 1440 more than twice. It was only tried with
  forests and a city of bricks, though. Where more large references are seen than that, larger ones than 6 pixels
  are thinned out too, and that shows more on hard and regular things than on leaves.
- **Far references are thinned out before near ones.** The first 24 ways only let far ones go
  below a sixteenth: those are a fraction of a pixel, and end up as large as 6 pixels and
  no larger. Only then the size they are thinned out from grows. First both changed
  together, and in a view of a billion bricks walls 35 m away lost half of theirs to
  what was a kilometre behind them.
  On an RX 7800 XT a billion bricks from above take 2.9 instead of 7.1 ms, as few references
  of many blocks no longer take a workgroup each. From inside they take 13.7 instead of
  11.7 ms: the near bricks which were missing are drawn again. Forests stay the same.
- **What is too small does not vanish.** Of rows without places a sixteenth stays at
  least, four times as large, so below a quarter of a pixel they are gone. From far above
  that was all of a city at once, bare ground where every house was a third of a pixel.
  Here those which stay are 1.5 pixels at least, and as many as cover the same: there can
  only be as many as fill the picture. A test sees the same part covered down to references to
  a hundredth of a pixel. It ends at a thousandth.
  The city above shows as one again, in 2.1 ms, and a billion bricks from above take
  2.6 instead of 2.9 ms. Only the largest forest from above takes 2% longer, with leaves
  which were left out before. In motion such a city may shimmer, as each house has a
  brick or none.
- **Half of the room is only for large references.** While what is thinned out is small, 2^19
  references are the limit. From 6 pixels on more of them are allowed, and from 12 on all
  2^20, so no picture jumps in between. That closes gaps in walls some houses away, and
  what is behind them is hidden: the draw takes 6 to 27% fewer waves. With one limit for
  all, either walls had holes or forests drew leaves nobody can tell apart:

  | RX 7800 XT, held clock | 2^19 | 2^20 | 2^21 | 2^19, 2^20 for large ones |
  |---|---:|---:|---:|---:|
  | Billion bricks, inside | 13.6 ms | 10.5 ms | 14.0 ms | 10.3 ms |
  | 9.4 million bricks, inside | 7.1 ms | 6.9 ms | 7.5 ms | 6.3 ms |
  | 100 by 100 trees of each kind, across | 4.9 ms | 7.3 ms | 8.1 ms | 4.9 ms |
  | The same from above | 3.2 ms | 3.3 ms | 3.3 ms | 3.2 ms |

  It is not a smooth curve. Where the additional room started at 8.5 or at 17 pixels
  instead, the billion bricks took longer than without it, so another view may gain less.
- **The rows of each 64 are mixed.** Ranks are evenly apart along the rows, and bricks are
  laid in rows of their own: together those made diagonal stripes of missing ones. So
  each cluster of a unit has its rows in another order, which can be turned around like
  the rank itself. How many of each cluster stay is as even as before.
- **Which references stay follows from their rank,** `(row * step + turn) % rows`, and that
  can be turned around: the row of rank `i` is `(i - turn) * step_back % rows`. So the
  references which stay are found without looking at the others, and no order is stored.
  `step_back` is near the golden ratio of the section, so any number of first ones is
  spread evenly along it. `turn` is another for each unit, so two places do not
  keep the same references.
- **Near and far use the same rank,** so a place which comes closer only gets more.
- **The factor is found in the frame it is for.** Nothing is read back, and no frame
  has too many references or a hole because the last one had fewer.
- **It counts too many rather than too few:** the largest reference stands for all of a unit,
  and a unit partly in view for all of it.
- **Fewer references than units may stay.** Each unit has its ranks a random part of a step
  further than whole numbers. Where a tenth of a reference to each stays, one of ten units has
  one, always the same ones, and it is as large as to stand for the other nine. First at
  least one of each stayed, and a million walls in view left no room for most of them.
- **All views go through a step together,** a pass for each. So they wait for the step
  before once, where the RDNA guide asks for few barriers.
- **A prepass reads the lists themselves,** so the dispatch which wrote the arguments of
  an indirect draw is only there for draws without one, for all references.
- **The block's clusters are found by each view,** as they are a workgroup for 64 rows
  of one block. So they are there even while its places are dragged.
- **Places are no longer drawn in parts,** as their rows fit into a binding.
- **The colours of far references are no longer biased.** The number which said which ones
  stay was also the one Random per Reference gives a material with seed 0, so those with
  low numbers were left. A rank knows nothing of that number. Seen on the forest: leaves
  are now 7% too light and blossoms 2%, against a picture with nine times the pixels.
  Before, leaves were 7% and blossoms 13% too dark.

On an RX 7800 XT at held clocks, against room for every reference. Culling counts the waits
between its passes in the larger forests, and is the sum of them elsewhere:

| Scene | Culling before | After | Frame before | After |
|---|---:|---:|---:|---:|
| Forest from above | 182 µs | 55 µs | 1.23 ms | 1.13 ms |
| Forest close by | 188 µs | 67 µs | 1.67 ms | 1.57 ms |
| 50 by 50 trees of each kind, close by | 907 µs | 211 µs | 4.11 ms | 3.44 ms |
| 100 by 100, from above | 3056 µs | 475 µs | 4.58 ms | 3.23 ms |
| 100 by 100, close by | 3464 µs | 496 µs | 11.64 ms | 4.93 ms |
| Meadow | 56 µs | 5 µs | 0.84 ms | 0.79 ms |
| Palace | 61 µs | 3 µs | 0.237 ms | 0.175 ms |

The meadow and the palace win because the dispatch for the arguments of an indirect draw
is gone. 100 by 100 trees lost most of the far ones before. Now all of them are there, so
their draw pass from above takes 2.5 instead of 1.2 ms.

The editor took 9.5 GiB of GPU memory for 100 by 100 trees and takes 2.5 now. For 20 by
20 it took 1.5 before and takes 1.25 or 1.5 after, from run to run: memory comes in blocks
of 256 MiB.

### A city of bricks

The city of the examples asks for more than a forest: its references are larger, and the walls
behind the nearest one are all in the direction of view. [Occlusion culling](#occlusion-culling) leaves
most of them out. It found most
of what is said above about thinning out:
- **Walls lost bricks from about 40 meters on,** in diagonal bands of bare mortar. More room
  only moved that away, to about 130 meters with 2^21.
- **More room can take less time,** as fewer references are enlarged beyond the 12 pixels up to
  which they are quads.
- **Most of the frame was the flat caps of a brick,** see
  [one detail per reference](#one-detail-per-reference): 23.4 instead of 7.2 ms between the houses, and
  52.8 instead of 11.7 with a billion bricks, before any other change.
- **From far above it is still greyer than it should be.** Few enlarged bricks stand for all,
  at random places, so some of the mortar behind them shows.
- **Elements are counted up to 2^32,** and stay there: a brick has 12 patches, so more than
  358 million of them have no true count, and are drawn all the same.

## Occlusion culling

The algorithms are in [What is hidden, what is clicked](../algorithms/visibility.md).

Between the houses of a city a million bricks were drawn, of which about 5,800 are seen: the
rest is behind the nearest walls. The frame spent most of its time on those. Now each frame
is drawn in two parts:

1. **What the last frame did not hide.** The culling tests every sphere it looks at against
   the **depth mips** of the last frame: mips of its depth buffer, in which each texel has the
   farthest depth of those it stands for. What is behind that, from where the camera was
   then, is left out.
2. **What came into view.** From the depth buffer after that the depth mips of this frame are
   made. Of what was left out, all is drawn now which those do not hide.

- **Nothing is missing, however fast the camera moves.** What the last frame says only
  decides in which of the two parts something is drawn. A test compares both ways pixel by
  pixel while a camera steps out from behind a wall, for every way references are kept.
- **It leaves out whole units and clusters,** and so never reads their rows. The room of
  [what is seen](#fixed-room-for-what-is-seen) is left to what really is.
- **Nothing is kept of what was left out.** The second part tests against both depth mips and
  finds the same again. A list would have to have room for all references which are
  hidden, and those are most of them. Whatever is in a hidden sphere has to be hidden by
  itself as well, so the test only has steps which hold for any smaller sphere.
- **Both parts use the same buffers.** Nothing reads the lists and the pieces of the first
  draw any more once it is done, so the second one only takes time where it finds something.
- **The CPU leaves it out where it does not pay.** The depth mips and the second part take time in
  every scene, and where little is hidden they save none. So the culling counts about how many
  triangles it left out, and from 2^19 on the next frames draw in two parts, until fewer than half as many
  are hidden. Everywhere else two frames out of 36 or so try it, one which makes the depth mips and one
  which tests against them. All others are exactly what they would be without: the same shaders, passes
  and barriers.
- **That count is read back, 4 bytes for each view, and nothing waits for it.** Only the CPU can leave
  passes out: a pass without any work still has its barriers, and those took more time than
  occlusion culling saves in a forest, see [below](#tried-or-rejected).
  The count arrives some frames late, and until then all is drawn at once. However late it is, that only costs time and never changes a picture.
- **Each view counts for itself.** Dispatches which write to the same buffer wait for each other, so
  one count for all of them put every view behind the one before.
- **Its shaders are compiled in the background** once a scene has enough references, and until they are
  there all is drawn at once.
- **Only views of 8192 references and more take part,** and only those whose references are kept
  as rows or places. All others are drawn first, and hide what is behind them.
  References [on points](scatter.md) are made by each view for itself, so they would have to be made twice.
- **Two dispatches make all depth mips.** Each workgroup reads 64 by 64 pixels and goes on with what its
  own threads found, five mips at once, so there is one barrier and not one for each mip. That and
  `textureGather` instead of single reads are what AMD's RDNA Performance Guide asks for.
- **They are in a texture,** the smaller mips next to the first one, not in a buffer: culling places in places
  binds 7 storage buffers already, and the device of the editor allows 8.
- **Shadow maps are not culled that way.** What the camera can not see may still cast a shadow.

On an RX 7800 XT with its clock held, at 1440p, from the first pass of a frame to the last:

| µs | Before | Now | |
|---|---:|---:|---:|
| City, inside | 5364 | 1873 | -65 % |
| City, inside, a billion bricks | 8477 | 2312 | -73 % |
| City, across | 2535 | 1481 | -42 % |
| City, close | 1669 | 1210 | -27 % |
| City, overview | 1262 | 1096 | -13 % |
| Forest, across | 1182 | 1196 | +1 % |
| Forest, overview | 884 | 896 | +1 % |
| Meadow, across | 745 | 749 | +1 % |
| Palace, overview | 145 | 146 | 0 % |

Where it does not pay, the frame which tries it takes 0.13 to 0.27 ms longer than the others, less than
twice a second at 60 frames a second. A camera which moves through the city takes 1.50 instead of
3.92 ms, and through the forest 2.01 instead of 1.99.

With 13 % the overview of the city gains the least of what is above 2^19, at 680 thousand triangles
hidden, and the forest with 150 thousand would lose: culling and drawing twice takes it
0.22 ms. So the number is between those.

## Values larger than a binding

A shader reads at most 128 MiB through one binding on the devices of the editor,
and a buffer has at most 256 MiB there. A reference takes 40 bytes, so 1330 apple trees
have more leaves than fit into a binding. That crashed the editor.
- **More than 3.3 million references are drawn in parts,** each a view of its own which
  binds only its rows. Parts are whole clusters. [Places](#places-of-a-block) are few
  rows and drawn at once.
- **Kernels do not reach such a value,** so the node which makes it runs on the CPU,
  as do those which read it. It is slower to edit, but it works.
- **Smaller values stay out of its page,** even once it is free. They are bound with
  all of their page, which could not be done there.
- **What does not fit into a buffer is not drawn,** and the preview says so. That
  begins at 6.7 million references, or 2660 apple trees.
- **Uploads and downloads are split** at the size of a buffer as well.

## Mesh shaders and vertices

Both ways draw the same picture and are about equally fast: 2.59 ms each for a
close view of a million references. Mesh shaders are used where the device has them,
but not for references.
- There is **no task shader**. The compute passes already know how many mesh
  shaders to start.
- The way with vertices has an **index buffer**, so that a corner of a patch is
  worked out once and not for each of its up to six triangles. The RDNA guide asks
  for vertices which are used again soon.
- It reads its bucket from a **vertex buffer**. On DX12,
  `vertex_index` misses the first vertex of an indirect draw, unless the host
  turned on wgpu's validation. iced does not.

## Shadows

The sun has a shadow map of 2048², fitted around the scene. It is **kept until
something in it changes**, since nothing in it moves with the camera. That
saves about 1 ms per frame in the meadow.
- `Renderer::keep_shadows` takes a number for everything which casts a shadow.
  **Whatever changes a shadow has to go into it**, or the shadow goes stale.
- Points are looked up a little off the surface: up to three texels, plus two
  pixels, because the map may be drawn finer than the screen.
- Scattered references cast no shadows yet, and neither does the sun of an `.hdr`.

## Tried or rejected

| Idea | Why not |
|---|---|
| Task shaders | A compact payload of 32 or 16 pieces each took 3.55 to 4.4 ms, where the larger one took 3.07. Without task shaders it is 2.59 |
| Submitting the compute work on its own | It hid a race of the AMD driver between compute and task shaders. Without task shaders it only cost time |
| A budget for our own passes only | A low clock makes them look 1.6 times as slow as they are, see [above](#a-budget-for-the-time-of-a-frame) |
| Fixed work in every frame to measure the clock by | It works: the passes divided by it stay the same within a few percent. But it is work in every frame, 0.09 ms in the test, for what a budget of the whole frame does not need |
| Drawing only the visible part of a surface | By an estimate on the CPU, patches which face away as a whole are 42% of the area of the palace. Cutting exactly would find 45%, and bring cracks and patterns which swim |
| `first_vertex` to tell draws apart | Wrong on DX12, see above. The palace was drawn as stretched triangles |
| One draw after the other for each bucket | 64 draws per value and frame |
| Holding all points of a piece in one thread | It spilled registers into memory: 54 MB of writes per frame. A thread for each point took the look from 362 to 162 µs |
| Finer steps for everything small | See the limit above |
| Longer steps for small references only | 4% faster. Measuring the error replaced it |
| Asking for larger bindings in the fork of iced | It moves the crash to more trees, and 400 cherry trees would hold 2 GB of records |
| Counting the visible references first and making room for those | The CPU only learns the number by a readback |
| Each thread of the culling takes its own place in one of the lists | It took up to 0.27 instead of 0.06 ms for a million leaves, as they waited for memory most of the time. An atomic for each list by its own name helped on DX12 only |
| A single step for small references, and a look for all which need more | A leaf needs two steps at least, so every leaf was looked at however small it was |
| The detail level of a grid out of the bits of its steps, not `ceil(log2(steps))` | It was to keep 4 steps from becoming 8 where `log2(4)` is rounded up. Both drivers of the RX 7800 XT get whole powers of two right, so it left out 0.03% of the triangles |
| The average colour of a material for quads | It needs a second shader for each material, or a readback, and a new average with every change. One point for each reference gives the same average |
| Quads as wide as the average from all sides | Leaves and blossoms seen from their edge were far too large |
| Quads as far in front as the shape is long | Nothing hides them, but bricks were drawn over the windows, which are two centimetres in front of them |
| Quads of all shapes in the plane of the point which gives them their colour | Exact where that is the front of a brick. A third of the points are on its top or its ends, and those quads were far behind or in front of the wall. It is right for flat shapes and enlarged references |
| Enlarged references no closer than the closest point of the shape at its own size | Even fewer bricks over windows, but far walls lost a quarter of theirs to the mortar behind them |
| The normal of every vertex, for enlarged references to stay in their planes in Godot | The shader for depth grew from 1554 to 2559 instructions, and the meadow took 6% longer on an RX 7800 XT, a forest 9%. Working it out again in a branch cost 22% where nearly all references are enlarged |
| Keeping only references in their planes which are more than 1.5 times as large | 0.5% faster, and bricks were over some windows again |
| Pulling the back of enlarged references towards the sun, to the planes it is in | It came out in front of the wall and shaded it worse than before. The back is pushed away as far as the front |
| A quad worked out in each of its corners | It needed no memory, but the city from above took 5.10 instead of 2.88 ms |
| The point of a quad worked out once as well, with 48 bytes for each | The prototype did, and was slower than 16 bytes, where the point is found again from the row of the reference: 3.28 instead of 2.88 ms for the city from above, and 1.28 instead of 1.19 ms for the forest |
| 4 reads of the shadow map instead of 9 | Between texels, four reads with weights are the same filter as nine. The picture was the same, but the frame took between as long and 6% longer on an RX 7800 XT |
| Drawing only the depth first | Every surface goes through the vertices twice, and in the city and the forest those are what takes long. The draw took 19 to 84% longer on an RX 7800 XT in the city, the forest and the meadow, and only a palace from close by was 6% faster |
| Drawing what has fewer references first | It shaded 42% more pixels of the city, as the ground came first. The best order of values, found by hand, saves up to 22% of a frame in a palace and 12% in the city, and 0 to 4% elsewhere. No rule is known which finds it |
| Quads up to 24 pixels | 1.29 instead of 1.46 ms for a forest, and single leaves begin to look flat |
| Thinning out from 3 or 4 pixels on, now that a reference is cheap | A quad takes 1.4 ns, and there are many: 3.30 and 2.33 instead of 1.46 ms |
| Drawing references from a mesh which was made once | It is as fast as working the points out: 1.20 ms each for a million leaves. [One detail per reference](#one-detail-per-reference) does make them faster |
| Places of a block as a type or an output of their own | Every node which takes references would have had to take both, and an artist would have seen the difference |
| Finding place and row by a whole division, and the planes of the camera for each reference | The culling fetched 10 instead of 38 to 54 MB per frame, but 40 more vector instructions per wave made it 8 to 13% slower (RX 7800 XT, held clocks): it no longer waited for memory, but for its own arithmetic |
| Dividing once for a workgroup | A block may end inside of one, and telling its two places apart took more instructions than it saved |
| The random number of each reference for which ones stay of far places | It can not be turned around, so every reference in every far place has to be looked at |
| Room for the count of the last frame | It takes a readback, and the first frame after a cut would have holes |
| Letting the GPU decide when to cull what is hidden, with indirect dispatches | Passes and barriers stay where nothing is dispatched. On an RX 7800 XT at 1440p the meadow took 15 % longer and the forests 28 %, though nothing was tested in 16 of 18 frames |
| Counting hidden references for that instead of triangles | A forest hides many which are a quad of 2 triangles each, and drawing those takes next to no time |
| Dispatches of all steps one after the other in one pass | Each view would wait for the one before it at every step |
| A row for each list of places in the shaders which draw | A reference which reads three rows instead of two takes 166 instead of 97 vector instructions and 14 instead of 10 reads (compiler statistics), in every corner, and the shader loops or branches for everyone. [Places in places](#places-in-places) are put together before instead |
| The finished transform of each visible reference | More than 20 MB for each view and value, also for those without outer places |
| A detail for each view which holds a number of triangles | Triangles are not time, and it only changed how far surfaces may be off, which does nothing for a forest |
| Finer limits for outlines than for what is inside | From 0.5 to 2 pixels everywhere saves only 7% in a palace, so this saves less |
| A light and a shadow map inside of `DrawStage` | A host with its own light carried ours along: 16 MB of shadow map for each camera, and a sky nobody saw. See [Materials](./materials.md) for how a light is plugged in |

**A trap:** an edge which ends where it starts takes at least 4 steps, or nothing would be
left of a tube. The tip of a blade of grass is such an edge too, as rounding leaves it a
length of about a millionth. So blades, petals and leaves had up to four times the
triangles for a tip nobody can see, on DX12 more of them than on Vulkan. What is shorter than a twentieth of a pixel
is a point now. It only shows where each patch is looked at, as in Godot, where a frame of
the meadow got 7 to 21% faster: small references to
[one detail each](#one-detail-per-reference) never had those steps. The limit must not follow the error: with a large one, whole tubes were gone.

**Another one:** the Vulkan driver of the RX 7800 XT got an `if` inside a loop of the
look wrong and drew hidden pieces, where DX12 got it right. The loop is written
with `select` now.

## Next

- **Occlusion culling in Bevy and Godot.** For Bevy the draw stage has all of it, but the pass of
  Bevy we draw into would have to be there twice. Godot culls with shaders of its own.
- **Rows of a cluster closer together in space.** Rows stay in the order nodes make them. That is
  good for trees, but 64 bricks are two courses across a whole wall: 4.1 m around the middle
  of a cluster on average, and 1.2 m if the rows of each section followed a Hilbert curve. Counted on the
  CPU with the camera inside the city, a third fewer rows would be read. That is about 3% of the frame at
  best, before the time to sort, and other scenes gain next to nothing. So it is worth it once
  culling is what limits a scene. A workgroup can sort a section when its clusters are found. It should only
  keep the order and leave the rows where they are, as random numbers, picking and which references
  stay follow from the row.
- **Quads for values in many places,** as those of few references in Bevy and all in Godot: a
  table with what is known of each shape instead of a uniform.
- **Vertex shaders may beat mesh shaders for other surfaces as well,** now that they
  share corners. The two were only compared before that.
- With a million references close up, the draw itself is most of the frame.
- Meshes made on the CPU do not cut large patches into pieces, so a patch gets
  a limited number of steps, however large it is.
