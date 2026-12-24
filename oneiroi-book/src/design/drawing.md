# Drawing

`DrawStage` draws elements straight out of the pages they are stored in. No
mesh is made: every vertex is worked out in the shader from its patch and its
index.

It has no light and no passes of its own. Whoever draws with it brings both: the
`Renderer` of `oneiroi-render`, which the editor uses, or a game engine like [Bevy](./bevy.md).

| | `DrawStage` | `Renderer` |
|---|---|---|
| Finds what is seen and how fine it is | ✓ | |
| Compiles shaders, holds images and constants | ✓ | |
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

Detail is the **distance from the true surface on screen**, in pixels: half a
pixel by default. A flat patch takes a single step however large it is.
- **Small shapes have a limit:** nothing gets finer steps than a circle with a
  radius of 16 pixels would. Without it, the meadow needed almost twice the
  triangles, and 4.7 ms instead of 3.0, for detail nobody sees. The price is
  that small rings stay a little angular.
- **Small copies skip the look**, see [below](#one-detail-per-copy). That is most of a meadow seen from above. Together with looking at every
  point only once, it took the look from 3.6 to 1.0 ms there.

It used to be a fixed length of a step in pixels. The change made the palace
41,000 instead of 167,000 triangles, and a close view of a million copies 34%
faster.

### One limit for every screen

What is too small to see does not depend on pixels but on the angle they have for
the eye. So all limits are **in pixels of a usual screen** at arm's length, and are as
much larger as the window is scaled. On a 4K screen at 150% that is 0.75 pixels for a
surface, 18 for a copy which becomes a quad and 9 for one which is thinned out.
- **The system knows the scale already,** and nobody has to be asked for a distance.
  Only a television reports nothing useful: there a game sets `Oneiroi::coarseness`.
- **There is one number, not one per limit.** The size of the view which the shaders
  measure with is divided by the scale once, so no shader has more to do. At 100% the
  picture is the same as before, bit for bit.
- **The editor had a picker** from *finest* to *coarsest*, and one for 20,000 triangles.
  It moved the first limit only. *Finest* cost up to 29% more GPU time close to a
  meadow, with nothing to see for it. *Coarsest* saved nothing in a forest, where small
  copies are at their fewest steps already. Who wants to look closer zooms in.
- **An artist can still see the steps** with the *detail* colours.
- **The shadow map keeps its own limit,** a texel. It is not on the screen.
- **Grass gets sparser on a dense screen,** as sparse as it is on a usual one. Its points
  fade out by the same limit, and the blades which stay are not made wider as thinned
  out copies are. With twice the pixels at 200% that is easy to see in a meadow.
- **A picture which is enlarged,** as with DLSS, has larger pixels than the screen.
  Bevy takes that into account, so nothing is finer than what is drawn and nothing is
  made coarser twice.
- **Not in Godot yet,** which reports the scale of the screen on some systems only.

On an RX 7800 XT with the clock held, a picture of 3840 by 2160, in µs:

| Scene | As at 100% | At 150% | Triangles as at 100% | At 150% |
|---|---:|---:|---:|---:|
| Forest of 800 trees, from within | 2999 | 1733 | 4.3 M | 1.7 M |
| The same from above | 1398 | 1279 | 1.3 M | 1.2 M |
| Meadow | 1695 | 962 | 2.2 M | 0.7 M |
| Palace | 264 | 258 | 59 k | 51 k |

So a frame at 4K takes little longer than one at 1440p, where the forest takes 1667.

Judged with [FLIP](https://research.nvidia.com/publication/flip), half a pixel
changes 0.4% of a palace in a way one may see, a pixel 1.4%: round arches begin to show
straight pieces.

## One side

Surfaces have one side, where their normals point. Pieces which face away are
left out in the look, and triangles by the rasterizer. A material can ask for
both faces, as leaves and grass do. The *facing* colours of the viewport show
what is turned the wrong way in red.

## Many copies

A piece which is looked at has a record of 36 bytes. Reserving one for each patch
of each copy, seen or not, crashed the editor: 180 cherry trees in the meadow
needed more than the 128 MiB a device binds by default. The blossoms of 400 of
them have 16.2 million patches, and in the views we measured none of those needed
a record.
- **Copies which skip the look have no record.** Their patches go right into the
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
- **Materials with one side** look at small copies as well while there is room
  for all, since the look leaves out what faces away. With more copies than
  that the rasterizer does it.

## One detail per copy

Looking at a patch takes about 7 ns, more than drawing the few triangles of a small
one. So the culling picks **one detail for a whole copy** while it is small, and
only large copies have their patches looked at.
- **Three grids of steps for a shape,** at most 32 cells each. The CPU finds them
  from the patches, once for as long as the shape stays the same: how far they
  bend and twist says how large a copy may be on screen for each grid to be close
  enough.
- **No grid has too few steps for the shape to be there.** A leaf which ends in a
  point both ways gets two, a tube four around. With one, nothing of them is left.
  Patches without any size, which a sweep has where a cap or a joint of its scale
  is not there, do not count: they looked like points and gave every tube with one
  of them two steps along, so twice the triangles.
- **All patches of a copy have the same steps,** so nothing cracks along their
  edges. Where an edge runs along one patch and across the next, both ways get as
  many steps.
- **Each grid is one draw for all copies which use it,** as large as the shape. The
  vertex shader works the points out as before, and nothing is stored. The copies
  are in four lists in two buffers, which fill from both ends: a list needs no size
  before, and nothing is read back. A workgroup takes its places in all lists at
  once.
- **There is room to look at 2^20 patches** where a shape has grids. Copies beyond
  that are drawn with the finest grid.
- **Not used** for shapes of more than 16384 patches, where groups of different
  lengths would leave most of a draw empty, and where one side is shown but the
  patches of a shape go around different ways. Those are looked at as before.
- **Copies are always drawn with vertex shaders,** as mesh shaders take almost three
  times as long for a few triangles.
- The [RDNA guide](https://gpuopen.com/learn/rdna-performance-guide/) asks for few
  barriers: the grids add no pass, as their draws are written along with the ones of
  the buckets. It also asks to leave out empty draws with a count. We do not: there
  are always 67 draws, of which most are empty, as there were 64 before.

On an RX 7800 XT with the clock held, 1440p, the frame in ms:

| Scene | Before | With one detail per copy | And an index buffer |
|---|---:|---:|---:|
| Forest of 800 trees, from within | 31.2 | 10.3 | 5.2 |
| The same from above | 19.6 | 7.0 | 3.6 |
| Meadow | 4.5 | 1.5 | 1.1 |
| A million scattered spheres, close by | 2.6 | 2.8 | 1.4 |

What is left of the forest is the draw itself, 75 to 82%, and the culling, 12 to 18%.
A million leaves are in `benchmarks/leaf.md`.

## Far copies

Blossoms of two pixels each still take two triangles for each of their 13
patches. So copies smaller than 6 pixels are **thinned out**: the smaller they
are, the fewer stay, and those are drawn larger, so that all together cover as
much as before. This is the stochastic simplification of Cook et al. (2007).
- **Which ones stay** follows from a number of the copy, not from the camera:
  coming closer only adds some, which grow in. Nothing pops.
- **At least one in 16 stays**, four times as large. Leaves used to vanish below
  a pixel and left bare trees. Now they do so at a quarter of the size.
- **Only in values of 8192 copies or more.** Fewer cost little, and are more
  often things of their own, like the posts of a fence. Of entities which are
  drawn at once in Bevy, it is how many copies each of them has, so that a tree
  looks the same however many others there are.
- The culling decides it, for each view on its own, so the shadow map has its own
  selection. What it decides goes next to the row in the list of visible copies.

A meadow with 800 trees went from 63 to 20 ms seen from above and from 172 to
32 ms from within (RX 7800 XT at held clocks, 1440p). A million scattered copies,
which are thinned out by their own generator already, take 1 to 2% longer: their
size is read as well, though it is always 1.

## Quads for the smallest copies

A twig of three pixels took 80 triangles, and two thirds of the triangles of a forest
were twigs. So copies up to **12 pixels** across are a **single quad** each, in a
colour of their shape.
- **The quad faces the camera.** It is as long as the shape seen from there, and as
  wide as it takes to cover as much: the CPU looks at the shape from 81 directions
  and notes how much of its area is behind another part.
- **Its colour is the one of a single point.** The shape has 16 points spread over its
  area, and the number of the copy picks one of those which are seen. So nothing is
  averaged, no material needs a second shader, and the light is worked out as for any
  other point. Many copies together have the colours of the shape.
- **Only points which are seen.** Blossoms in the grass are flat bowls, seen from the
  side. With the points on the inside of their front petals they were 19% too bright.
  Now it is 9%, as the directions are 22 degrees apart.
- **The quads have the list of the coarsest grid,** so the culling knows nothing of
  them. What is larger starts with the coarsest grid which is fine enough beyond 12
  pixels.
- **Quads for the sun are behind the shape.** They face the sun and not the camera, so
  they would stick out of the quads of the camera and shade half of each.
- **624 bytes for each shape,** worked out when the shape changes, and uploaded then.
  That took 2 to 10 ms at first, which is a lot while someone drags a slider. Now
  it is about 1 ms on a slow machine: 32 pixels each way are enough to see what
  hides what, and the picture from behind is the one from the front.
- **Only in values of 8192 copies or more,** like thinning out. Quads take the place of a
  grid, so what is larger than 12 pixels may get a finer one than before. In the palace,
  which has few small copies, that was half as many triangles again.
- **A quad is an ordinary point of its shape, put elsewhere.** The vertex shader finds
  which point and where, and then goes on as for any patch. The first version worked out
  the whole vertex on its own, and the same shader needs its registers for every copy:
  194 instead of 118 in the palace, so half as many threads at once, and 7% more time for
  its draw.
- **Not used** for shapes of more than 64 patches or of several groups, and not for
  values in many places, as in Bevy and Godot, which would each need their own.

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

With quads for few copies as well, the forest from above took 1038. But a fence post or a
fruit on its own is no part of a crowd, and one flat colour would show. A draw of many tiny
copies which are no quads takes 2 µs longer, 38 instead of 35: the vertex shader asks for
each whether it is one, and reads a little more.

## Many copies at once

Most copies of a forest are left out: beside the picture, or thinned out far away.
Finding that took a read of 40 bytes for each. But copies which follow each other
are mostly close together, as the leaves of a twig are made one after the other. So
64 of them are a **cluster**: a sphere around all of them, and the radius of the
largest one.
- **A workgroup looks at its cluster first.** If that is outside of the view it is
  done. If not, the cluster says how large a copy in it is at most on screen, and
  the ones which are thinned out even then are left out before their row is read.
- **The picture is exactly the same.** A cluster only leaves out what the test of
  the copy would leave out too. A test compares both, pixel by pixel.
- **The GPU finds the clusters** when a view shows the same copies a second time in
  a row. While a tree is dragged they would change with every frame, and
  finding them takes longer than they save. All views share them.
- **From 65,536 copies on.** With ten thousand the culling waits for memory, but is
  not busy with it, and a cluster is one more wait: the meadow and the palace took
  5 to 7 µs longer. Fewer copies have the shader they had before, without a cluster
  in it.
- **Not for values in many places,** as in Bevy, whose clusters would have to be
  moved to each place first, nor for copies on points, which leave out whole cells
  already.

On an RX 7800 XT with the clock held, 1440p, in µs:

| Scene | Culling before | After | Frame before | After |
|---|---:|---:|---:|---:|
| Forest of 800 trees, from within | 655 | 227 | 5253 | 4618 |
| The same from above | 642 | 209 | 3638 | 3031 |
| Meadow | 59 | 59 | 1071 | 1071 |

The RDNA guide asks to read memory next to each other and to end threads early.
Forest close by, the culling reads 48 instead of 215 MB per frame.

## Trees as places

A forest is few trees many times. Instance on Points gave each leaf of each tree a row
of 40 bytes all the same: 129 MB for 800 trees, 3.2 GB for 20,000. Now it keeps **the
rows of one tree and a row for where each tree stands**.
- **A value is still one table of rows,** the places first and then the rows of one
  block. How many are places is the fourth word of the total, which every value of
  copies has had before. No new type, no port an artist could see, and nodes which
  only pass copies on did not change.
- **Copy `i` is row `i % block` in place `i / block`.** That is the row it had
  before, so the random numbers of materials, which copies are thinned out, and the
  clusters stay what they were. A test compares pictures with those of a row for
  each: at most 3 pixels differ, by rounding.
- **From 65,536 copies on, and only if it takes fewer rows.** Smaller values keep a
  row for each copy: it is one read instead of two, and there is little to save.
- **Never more than two levels.** Copies of places are either more places of the same
  block, or places of a block which is all of the given copies, whichever has fewer
  rows. So however a graph nests its copies, a leaf reads two rows at most.
- **The choice follows from lengths alone,** which the CPU knows before a kernel
  runs. Nothing is read back for it.
- **Transform moves only the places,** so dragging a forest writes a row for each tree.
- **The shader which culls has a version for it,** as others would pay for it with
  registers. The ones which draw have a branch: the RDNA guide asks for few
  pipelines, and each material would have needed another one.
- **What all copies share is worked out once, on the CPU:** how long the rows of the
  camera's matrix and the normals of its planes are, and one divided by the rows of a
  block. RDNA 3 has no scalar unit for floats and no whole division, so every copy
  paid for both. See [what it took first](#tried-or-rejected).
- **Hosts say whether they can draw it,** with `NodeRegistry::with_places`. Only the
  editor does so far. Bevy and Godot get a row for each copy as ever.

| Forest | Copies | A row for each | Places |
|---|---:|---:|---:|
| 20 by 20 trees of each kind | 3.2 million | 129 MB | 5 MB |
| 50 by 50 | 20 million | 809 MB | 4 MB |
| 100 by 100 | 81 million | 3235 MB | 11 MB |

Values just below the limit keep their rows, which is why the first forest takes more
than the second.

On an RX 7800 XT at held clocks, against a row for each copy:

| Scene | Culling before | After | Frame before | After |
|---|---:|---:|---:|---:|
| Forest from above | 210 µs | 182 µs | 2.70 ms | 2.69 ms |
| Forest close by | 227 µs | 187 µs | 4.15 ms | 4.10 ms |
| Meadow | 59 µs | 56 µs | 1.06 ms | 1.06 ms |
| Palace | 64 µs | 61 µs | 0.225 ms | 0.222 ms |

The draw of the forest from above takes 1% longer, as each corner reads two rows.
The split and the look of the palace take 0.5 µs longer each. Captures show the same
waves, but up to 4 more registers. That is most likely the branch for places in the
shaders which draw, which is there whether copies are places or not. The culling
saves three times as much in the palace.

The lists of visible copies still have room for all of them, 16 bytes for each and view.

## Values larger than a binding

A shader reads at most 128 MiB through one binding on the devices of the editor,
and a buffer has at most 256 MiB there. A copy takes 40 bytes, so 1330 apple trees
have more leaves than fit into a binding. That crashed the editor.
- **More than 3.3 million copies are drawn in parts,** each a view of its own which
  binds only its rows. Parts are whole clusters, or whole blocks of
  [places](#trees-as-places).
- **Kernels do not reach such a value,** so the node which makes it runs on the CPU,
  as do those which read it. It is slower to edit, but it works.
- **Smaller values stay out of its page,** even once it is free. They are bound with
  all of their page, which could not be done there.
- **What does not fit into a buffer is not drawn,** and the preview says so. That
  begins at 6.7 million copies, or 2660 apple trees.
- **Uploads and downloads are split** at the size of a buffer as well.

## Mesh shaders and vertices

Both ways draw the same picture and are about equally fast: 2.59 ms each for a
close view of a million copies. Mesh shaders are used where the device has them,
but not for copies.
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
- Scattered copies cast no shadows yet, and neither does the sun of an `.hdr`.

## Tried or rejected

| Idea | Why not |
|---|---|
| Task shaders | A compact payload of 32 or 16 pieces each took 3.55 to 4.4 ms, where the larger one took 3.07. Without task shaders it is 2.59 |
| Submitting the compute work on its own | It hid a race of the AMD driver between compute and task shaders. Without task shaders it only cost time |
| Drawing only the visible part of a surface | By an estimate on the CPU, patches which face away as a whole are 42% of the area of the palace. Cutting exactly would find 45%, and bring cracks and patterns which swim |
| `first_vertex` to tell draws apart | Wrong on DX12, see above. The palace was drawn as stretched triangles |
| One draw after the other for each bucket | 64 draws per value and frame |
| Holding all points of a piece in one thread | It spilled registers into memory: 54 MB of writes per frame. A thread for each point took the look from 362 to 162 µs |
| Finer steps for everything small | See the limit above |
| Longer steps for small copies only | 4% faster. Measuring the error replaced it |
| Asking for larger bindings in the fork of iced | It moves the crash to more trees, and 400 cherry trees would hold 2 GB of records |
| Counting the visible copies first and making room for those | The CPU only learns the number by a readback |
| Each thread of the culling takes its own place in one of the lists | It took up to 0.27 instead of 0.06 ms for a million leaves, as they waited for memory most of the time. An atomic for each list by its own name helped on DX12 only |
| A single step for small copies, and a look for all which need more | A leaf needs two steps at least, so every leaf was looked at however small it was |
| The level of a grid out of the bits of its steps, not `ceil(log2(steps))` | It was to keep 4 steps from becoming 8 where `log2(4)` is rounded up. Both drivers of the RX 7800 XT get whole powers of two right, so it left out 0.03% of the triangles |
| The average colour of a material for quads | It needs a second shader for each material, or a readback, and a new average with every change. One point for each copy gives the same average |
| Quads as wide as the average from all sides | Leaves and blossoms seen from their edge were far too large |
| Quads up to 24 pixels | 1.29 instead of 1.46 ms for a forest, and single leaves begin to look flat |
| Thinning out from 3 or 4 pixels on, now that a copy is cheap | A quad takes 1.4 ns, and there are many: 3.30 and 2.33 instead of 1.46 ms |
| Drawing copies from a mesh which was made once | It is as fast as working the points out: 1.20 ms each for a million leaves. [One detail per copy](#one-detail-per-copy) does make them faster |
| Places of a block as a type or an output of their own | Every node which takes copies would have had to take both, and an artist would have seen the difference |
| Finding tree and leaf by a whole division, and the planes of the camera for each copy | The culling fetched 10 instead of 38 to 54 MB per frame, but 40 more vector instructions per wave made it 8 to 13% slower (RX 7800 XT, held clocks): it no longer waited for memory, but for its own arithmetic |
| Dividing once for a workgroup | A block may end inside of one, and telling its two trees apart took more instructions than it saved |
| Any number of levels of places | A leaf would read a row for each level, and the shader would loop. Two levels are at most a few rows more for what artists nest |
| A detail for each view which holds a number of triangles | Triangles are not time, and it only changed how far surfaces may be off, which does nothing for a forest |
| Finer limits for outlines than for what is inside | From 0.5 to 2 pixels everywhere saves only 7% in a palace, so this saves less |
| A light and a shadow map inside of `DrawStage` | A host with its own light carried ours along: 16 MB of shadow map for each camera, and a sky nobody saw. See [Materials](./materials.md) for how a light is plugged in |

**A trap:** an edge which ends where it starts takes at least 4 steps, or nothing would be
left of a tube. The tip of a blade of grass is such an edge too, as rounding leaves it a
length of about a millionth. So blades, petals and leaves had up to four times the
triangles for a tip nobody can see, on DX12 more of them than on Vulkan. What is shorter than a twentieth of a pixel
is a point now. It only shows where each patch is looked at, as in Godot, where a frame of
the meadow got 7 to 21% faster: small copies of
[one detail each](#one-detail-per-copy) never had those steps. The limit must not follow the error: with a large one, whole tubes were gone.

**Another one:** the Vulkan driver of the RX 7800 XT got an `if` inside a loop of the
look wrong and drew hidden pieces, where DX12 got it right. The loop is written
with `select` now.

## Next

- **A budget for the time of a frame.** While it takes longer than a host wants, the same
  limits grow by one factor, and go back once there is room.
- **Fixed room for what is seen.** The lists of visible copies have room for every copy
  there is. Whole trees could be culled first, and thinned out until what is left fits.
- **[Places](#trees-as-places) in Bevy and Godot.**
- **Quads for values in many places,** as in Bevy and Godot: a table with what is known
  of each shape instead of a uniform.
- **Vertex shaders may beat mesh shaders for other surfaces as well,** now that they
  share corners. The two were only compared before that.
- With a million copies close up, the draw itself is most of the frame.
- Meshes made on the CPU do not cut large patches into pieces, so a patch gets
  a limited number of steps, however large it is.
