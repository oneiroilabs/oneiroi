# Many references

How a view draws millions of references to a shape. What each part gained is in
[Drawing](../design/drawing.md#many-references-at-once).

## Clusters and sections

Leaves out many references at once, without reading them.

1. **Cluster:** 64 rows which follow each other. Take the box around the spheres of all of
   them. The middle of that box is the center of the cluster, and the radius reaches to the
   farthest point of any sphere. Keep the largest radius of a single one next to it.
2. **Section:** the same around up to 32 clusters. The units of [places in
   places](../design/drawing.md#places-in-places) are put into clusters in the same way.
3. **Test** a sphere against the four planes beside the view, which are sums and differences
   of the rows of the camera's matrix, and against the plane through the camera. How long
   the rows and the normals of the planes are is worked out once for a view.
4. **Size:** the largest radius, where the nearest point of the cluster is, says how large
   any reference in it can be on screen. So those which are [thinned out](#thinning-out)
   even at that size are left out as well.

**Cost:** one test for 64 or up to 2048 references. How much it saves depends on whether
rows next to each other are close in space.

**Source:** J. H. Clark, [*Hierarchical geometric models for visible surface
algorithms*](https://history.siggraph.org/?p=102051), Communications of the ACM 19(10),
1976, for a hierarchy of bounds. U. Haar and S. Aaltonen, [*GPU-Driven Rendering
Pipelines*](https://advances.realtimerendering.com/s2015/aaltonenhaar_siggraph2015_combined_final_footer_220dpi.pdf),
SIGGRAPH 2015, for clusters of one size which the GPU culls. The planes from the matrix are
by G. Gribb and K. Hartmann, *Fast Extraction of Viewing Frustum Planes from the
World-View-Projection Matrix*, 2001.

**Ours differs:** theirs are clusters of triangles, ours are clusters of references.

**Code:** `oneiroi-shaders/src/wgsl/cluster_find.wgsl`, `section_find.wgsl`,
`cluster_seen.wgsl`, `frustum.wgsl`.

## Thinning out

Draws fewer references where they are small, each larger, so that together they cover as
much as before.

- **In:** a reference with a place `p` in an order, from 0 to 1, and how many pixels `d` it
  is across.
- **Out:** how many times its size it is drawn, 0 if it is left out.

1. The part which stays is `s = 1.25 × (d / 6)²`, and at least 1/16. So those which stay are
   about 6 pixels across.
2. A reference is there if `p < s`. It grows in as it comes closer:
   `g = (s / p - 1) / 0.25`, kept from 0 to 1.
3. The area of all of them together is `A`, the integral of `g²` over all places. It has a
   closed form, with a logarithm.
4. The size is `g / √A`.

The order has nothing to do with the camera, so coming closer only adds references.

**Cost:** constant for a reference, from its size alone.

**Source:** R. L. Cook, J. Halstead, M. Planck and D. Ryu, [*Stochastic Simplification of
Aggregate Detail*](https://graphics.pixar.com/library/StochasticSimplification),
SIGGRAPH 2007.

**Ours differs:**
- They pick a part for a whole object, we for each reference from its own size on screen.
- What grows in does so by its length and not by its area, so `A` has to be worked out.
- They also move colours towards their mean, as few large elements show more contrast than
  many small ones. We do not yet.

**Code:** `oneiroi-shaders/src/wgsl/thin.wgsl`.

## Quads

**Ours.** Draws a shape of a few pixels as a single rectangle, so that many of them together
look like many of the shape: as much area, the same colours, the same light.

**Once for a shape,** on the CPU:
1. Cut all patches into flat pieces, each with its area, its middle and its normal.
2. **Axis:** the way the shape is longest. That is the largest eigenvector of the covariance
   of the middles, weighted by area, found by multiplying a vector by that matrix 32 times.
3. **16 points:** sort the pieces by their normals, along a Morton curve over an octahedron
   folded flat. Go through them and take one after each 16th of the area. So the points face
   every way the shape does, and each stands for as much area.
4. **81 directions:** the nodes of a grid of 9 by 9 over the folded octahedron. For each
   draw the shape into a picture of 32 by 32 pixels, and note which of the 16 points are
   seen, and which part `h` of the area facing there is not behind another part. The
   farthest layer of a picture is what is seen from the other side, so half of the pictures
   are enough.

**For each reference,** once for all four corners:
1. Turn the way the camera looks into the space of the shape: `w`. Blend `h` between the
   four directions around `w`, and take the points which are seen from one of them at
   random.
2. The area which is seen is `F = h × a × Σ |n · w|`, over all 16 points with normals `n`,
   each of which stands for the area `a`.
3. **Length and width:** take the shape for a round rod with half the length `l` along the
   axis. What is seen of the axis is `m`, and `c²` is the part of `l²` which goes along the
   sight. A rectangle with half the width `b` and half the length `√(m² + b² c²)` has the
   area `4 b √(m² + b² c²)`. Solve that for `b` so that it is `F`.
4. **Colour:** pick one of the seen points at random, each as often as it faces the camera.
   The quad has its normal and its place on the surface, so the material is worked out there
   as ever.
5. **Depth:** put it in front of the shape, but not far in front of the plane of the picked
   point.

**Cost:** for each reference three loops over 16 points, and 16 bytes. For a shape about a
thousand bytes, and a millisecond when it changes.

**Closest published work:** P. W. Maciel and P. Shirley, [*Visual navigation of large
environments using textured clusters*](https://dx.doi.org/10.1145/199404.199420), 1995, for
a picture in place of a far object. X. Décoret et al., [*Billboard Clouds for Extreme Model
Simplification*](https://graphics.cs.yale.edu/publications/billboard-clouds-extreme-model-simplification),
SIGGRAPH 2003. Both draw stored pictures. Ours stores none: a quad has a single colour, and
only many of them together show what the shape looks like. So a material can change without
anything being made again.

The octahedron folded flat is from Q. Meyer et al., 2010, and compared with others by Z. H.
Cigolle et al., [*A Survey of Efficient Representations for Independent Unit
Vectors*](https://jcgt.org/published/0003/02/01/paper.pdf), Journal of Computer Graphics
Techniques 3(2), 2014. The curve is by G. M. Morton, *A computer oriented geodetic data base
and a new technique in file sequencing*, IBM 1966.

**Code:** `oneiroi-nodes/src/surface/quad.rs`, `oneiroi-shaders/src/wgsl/quads.wgsl`,
`quad.wgsl`.

## Fitting into the room

**Ours.** Draws any number of references with memory for a fixed number of them, by
[thinning out](#thinning-out) as much as it takes, in the same frame.

- **In:** units of up to 2048 references each, a view, room for `N` references.
- **Out:** at most `N` references, thinned out with one setting for all of the view.

1. **Count:** each unit which can be seen has a size: that of its largest reference where it
   is nearest. Put it into one of 88 bins, four for each time the size doubles.
2. **Fit:** a row of 64 settings thins out more and more. In the first 24 the least part
   which stays falls from 1/16 by half every second step, which only takes the smallest. In
   the others the size from which references are thinned out grows, twice as large every
   sixth step. A thread for each setting adds up over all bins how many references would
   stay. The first which fits is taken, blended with the one before it, so nothing jumps
   while the camera moves.
3. **Spread:** each unit keeps `⌈s × rows - o⌉` references, with the part `s` for its size
   and an offset `o` from 0 to 1 which is always the same for a unit. So where less than one
   for each unit stays, some units have one. They are cut into packets of 64, and few of
   them are listed one by one.
4. **Cull** the references to each packet. Which ones stay follows from [their
   rank](#an-order-which-is-never-stored), so the others are never read.

**Cost:** a test for each unit, 88 sums on 64 threads, and one test for each reference which
stays. It does not depend on how many references there are in a unit.

**It never has too many:** all references to a unit count as large as its largest one, and
all of a unit counts where some of it is seen. What does not fit even so is left out.

**Closest published work:** the budget of [Funkhouser and
Séquin](https://pixl.cs.princeton.edu/pubs/Funkhouser_1993_ADA/index.php), SIGGRAPH 1993,
who pick the detail of each object on the CPU so that a frame fits into its time. Ours picks
one setting for all from a histogram, so the GPU finds it in one pass, and it is for memory.

**Code:** `oneiroi-shaders/src/wgsl/blocks.wgsl` (`cs_fit`, `cs_spread`, `cs_references`),
`block_units.wgsl`, `block_outer.wgsl`.

## An order which is never stored

**Ours.** Gives the rows of a unit an order in which any number of first ones is spread
evenly over it, and in which row and rank follow from each other without a table.

- **In:** `n` rows, a multiple of 64. A number of the unit.

1. **Rank** of row `i`: `(i × k + t) mod n`. `t` is a hash of the unit.
2. **Row** of rank `r`: `((r - t) × k') mod n`, where `k × k' = 1 mod n`.
3. **`k'`** is how far apart the rows of two ranks are which follow each other. Take the one
   from `n / 2` to `n` which shares no factor with `n` and whose largest quotient in
   Euclid's algorithm with `n` is the smallest. For the golden ratio all quotients are 1,
   and its steps are known to spread most evenly.
4. **Mix** the 64 rows of each cluster, as even steps make stripes in what is laid in rows
   itself: add a random number, `x ^= x >> 3`, `x = 27 x`, `x ^= x >> 3`, add another one,
   all modulo 64. It is undone backwards, with 19 for 27, as `27 × 19 = 1 mod 64`.

**Cost:** a few whole-number instructions both ways. `k` and `k'` are found once for each of
the 32 values `n` can have.

**Closest published work:** sequences of even steps by the golden ratio, as in M. Roberts,
[*The Unreasonable Effectiveness of Quasirandom
Sequences*](https://extremelearning.com.au/unreasonable-effectiveness-of-quasirandom-sequences/).
They take fractions. Ours is on whole numbers, so that every row has one rank and it can be
turned around.

**Code:** `oneiroi-shaders/src/args.rs` (`STEPS`), `oneiroi-shaders/src/wgsl/blocks.wgsl`
(`row_of`, `mixed`, `unmixed`).

## Settling into planes

**Ours.** A reference which is drawn `k` times as large, as it stands for others, is also
`k` times as thick, and would stick out of the wall it is in. This moves each of its points
so that its faces are in the planes they have at their own size, and the picture of the
reference stays the same.

1. A point is at `q` from the middle of the reference, with the normal `n`. Its plane is too
   far out by `|q · n| × (1 - 1/k)`.
2. Move the point away from the camera along the line of sight `w`, by that divided by
   `|w · n|`. So it stays at the same place on screen.
3. Not further than the reference is large, as a plane which is seen from its edge may be
   anywhere.

**Cost:** a few instructions for each vertex, and its normal.

**Closest published work:** we know of none. It follows from thinning out, which was
published for leaves and hair, where thickness does not show.

**Code:** `oneiroi-shaders/src/wgsl/settle.wgsl`. Only Godot uses it. Elsewhere
[quads](#quads) solve the same in another way.
