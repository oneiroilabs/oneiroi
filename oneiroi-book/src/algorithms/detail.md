# Detail

How fine a surface is drawn. Why the limits are what they are is in
[Drawing](../design/drawing.md#how-fine).

## Steps of a piece

Finds into how many steps each side of a piece of a surface has to be cut, so that what is
drawn is at most `e` pixels off the true surface, half a pixel by default. Neighbours have
to agree on the edge they share without knowing of each other.

- **In:** a piece of any parametric surface, a view, the error `e`.
- **Out:** steps for each of the four edges and for the inside both ways. They are no whole
  numbers, see [below](#steps-which-slide).

1. **Look at 21 points.** They are on six lines, five on each: the four edges and the two
   lines through the middle.
2. **Bend of a line:** for three points `a`, `b`, `c` which follow each other it is
   `|a - 2b + c|`, times how many pixels a unit has where the nearest of them is. A curve
   like an S bends most at its ends, where there is no such value. So go on from the last
   two as they changed: `2 × last - before`. The bend `B` of the line is the largest of all.
3. **Steps of a line:** `n = √(2.467 × B / e)`. With `n` steps a curve is off by its second
   derivative over `8 n²`. The bend is that derivative over 16, so it is off by `2 B / n²`.
   The factor is `π² / 4` instead of 2, which makes up for what the difference misses where
   the line goes all around a circle.
4. **At most** `length / √(128 e)` steps, with the length in pixels. That is what a circle
   with a radius of 16 pixels gets. **At least** 4 where a line ends where it starts, unless
   it is shorter than 0.05 pixels.
5. **An edge** has the steps of its own line and nothing else. Both pieces beside it find
   the same points there, so the same steps. Nothing cracks.
6. **The inside** has the most of its edges and of the line through the middle that way.
7. **Twist:** the four corners of each quarter of the piece are off a parallelogram by
   `|a - b - c + d|`, in pixels `T` for the worst one. The triangles of the piece are off by
   `T` over the number of its cells, so there have to be at least `T / e` cells. The side
   with fewer steps gets more of them first.
8. **Too many steps** for a grid: cut the piece into as many as it takes, a power of two
   each way. So neighbouring pieces have exactly the same corners.

**Cost:** 21 points for a piece, one thread each. Three pieces share a workgroup.

**Source:** D. Filip, R. Magedson and R. Markot, [*Surface algorithms using bounds on
derivatives*](https://doi.org/10.1016/0167-8396(86)90005-1), Computer Aided Geometric Design
3(4), 1986: how far a surface is off its triangles, from its second derivatives. M. Fisher
et al., [*DiagSplit: Parallel, Crack-Free, Adaptive Tessellation for Micropolygon
Rendering*](https://graphics.stanford.edu/~mdfisher/diagSplit.html), ACM Transactions on
Graphics 28(5), 2009: steps for each edge from the edge alone. Cutting what is too large and
stepping evenly through the rest is from R. L. Cook, L. Carpenter and E. Catmull, [*The
Reyes image rendering architecture*](https://graphics.pixar.com/library/Reyes),
SIGGRAPH 1987.

**Ours differs:** the derivatives are measured from few points and not bounded, so it works
for every surface which can be evaluated, but something narrow between two points can be
missed. The steps come from how far a line is off, not from how long it is. A flat piece
takes one step however large it is.

**Code:** `oneiroi-shaders/src/wgsl/lod_sub.wgsl` (`lod_bend`, `lod_edge_of`,
`lod_twist_steps`), `lod_prepass.wgsl` (`cs_split`, `cs_look`).

## Steps which slide

Draws a line with any number of steps `s`, also 5.3, with a grid whose steps are a power of
two, so that nothing pops while `s` changes.

1. The detail level is `L = ⌈log2 s⌉`. The line has the points `k / 2^L`.
2. Points with an even `k` are there with half the steps as well, and stay.
3. An odd one slides from the even one before it to its own place: by
   `(s - 2^(L-1)) / 2^(L-1)`.
4. A grid with more steps than that puts several of its points onto the same place. The
   triangles between those have no size.

**Cost:** a few instructions for a vertex.

**Closest published work:** H. Moreton, [*Watertight Tessellation using Forward
Differencing*](https://doi.org/10.2312/EGGH/EGGH01/025-032), Graphics Hardware 2001:
tessellation whose detail changes continuously, in hardware. Ours needs no tessellation
stage: all pieces of a detail level share one list of triangles, and only the vertex shader
knows of `s`.

**Code:** `oneiroi-shaders/src/wgsl/lod_common.wgsl` (`lod_morph`, `lod_uv`).

## Pieces which face away

Leaves out a piece if all of it faces away from the camera.

1. At each of the 21 points of [the look](#steps-of-a-piece) find the cosine between the
   normal and the way the camera looks at it. Keep the least, `c`.
2. Between neighbouring points find the largest turn of the normal and the largest turn of
   the way the camera looks.
3. Twice their sum, `α`, is taken for the most that both can turn between a point and
   anywhere beside it.
4. The piece faces away if `α < 90°` and `c > sin α`. A point without a normal keeps the
   piece.

**Cost:** nothing but the points which are there already.

**Source:** L. A. Shirmun and S. S. Abi-Ezzi, [*The Cone of Normals Technique for Fast
Processing of Curved Patches*](https://doi.org/10.1111/1467-8659.1230261), Computer Graphics
Forum, 1993.

**Ours differs:** their cone holds every normal of a patch for sure, and is made once from
control points. Ours is made for each view from samples, so it works for every surface and
nothing is stored. It is no proof: a surface with a bump between two points could be left
out by mistake.

**Code:** `oneiroi-shaders/src/wgsl/lod_sub.wgsl` (`lod_face`, `lod_turned_away`).

## Sorting pieces into buckets

Puts pieces with the same detail levels next to each other, so that each bucket is one
indirect draw.

1. The look counts each piece in its bucket.
2. A **prefix sum** over the at most 64 buckets says where each starts. In one workgroup
   with a thread for each bucket, every thread adds what the thread `r` before it has, for
   `r` = 1, 2, 4 up to 32.
3. Each piece takes the next place in its bucket with an atomic, and writes its number
   there.

**Cost:** two passes over the pieces, and 6 rounds for the sum. The order within a bucket is
not the same every time, which changes nothing in the picture as the depth buffer decides.

**Source:** counting sort, as in D. E. Knuth, *The Art of Computer Programming*, volume 3,
*distribution counting*. The sum in steps which double: W. D. Hillis and G. L. Steele,
[*Data parallel algorithms*](https://doi.org/10.1145/7902.7903), Communications of the ACM
29(12), 1986.

**Code:** `oneiroi-shaders/src/wgsl/lod_prepass.wgsl` (`cs_buckets`, `cs_sort`).

## Grids for whole references

**Ours.** Picks a few grids of steps for a shape before anything is drawn, each with the
size up to which it is fine enough. Then a small reference only needs its size on screen to
be drawn right.

- **In:** for the worst patch of a shape its bend, its twist and its longest line, measured
  once as in [the look](#steps-of-a-piece) but in units of the shape. The error `e`.
- **Out:** at most 3 grids, or 5 where they are found the second way, each `a` by `b` steps
  with a scale: how many pixels a unit of the shape may have.

**Scale of a grid:** solve the formulas of the look for the scale. With `a` steps a line
with the bend `B` allows `a² e / B`, or `a √(128 e) / length` if that is more. A twist `T`
allows `a b e / T`, with the same limit. The least of all counts.

**By doubling**, where the steps have to be powers of two: start with the fewest steps the
shape can have. Double the side which allows the larger scale. Keep a grid if it allows at
least twice the scale of the one before.

**By what is cheapest**, where any steps can be drawn:
1. Of all grids with 1, 2, 3, 4, 5, 6, 8, 12 or 16 steps each way, keep those which allow
   more than every grid with as few cells.
2. For references spread evenly over the ground, those with a scale of at least `s` are as
   many as `1 / s²`. So a grid used from scale `s` to `t` costs `cells × (1 / s² - 1 / t²)`.
3. References beyond the last grid are looked at patch by patch, which costs as much as 25
   more cells.
4. Find the choice with the least sum by dynamic programming: with one more grid allowed in
   each round, the best for all which is larger than a grid is known from the round before.

**Cost:** with `g` grids to pick from and up to 5 picked, `5 g²` sums, once for each shape
and view setting.

**Closest published work:** picking detail for a whole object from its size on screen is as
old as J. H. Clark, [*Hierarchical geometric models for visible surface
algorithms*](https://history.siggraph.org/?p=102051), Communications of the ACM
19(10), 1976. There the levels are models somebody made. Here they are steps, and their sizes follow
from the error. Dynamic programming is from R. Bellman, [*The theory of dynamic
programming*](https://www.ams.org/bull/1954-60-06/S0002-9904-1954-09848-8/S0002-9904-1954-09848-8.pdf),
in 1954.

**Code:** `oneiroi-shaders/src/grids.rs`, `oneiroi-nodes/src/surface.rs` (`patch_detail`).

## Strain of a frame budget

**Ours.** Draws coarser while the device takes too long for a frame, without swinging
between fine and coarse.

- **In:** how long the device took for a frame, some frames late, as a part `x` of the
  budget.
- **Out:** the strain, from 1 to 2. All limits of detail are that many times larger.

1. Take the last two times. Only if both are above 0.95 the strain rises, only if both are
   below 0.8 it falls. So one slow frame changes nothing.
2. It rises by `8 × (x - 0.95)` for each second, with the smaller `x` of the two and at most
   1 for the difference.
3. It falls by 1 for each second, too slow to be seen as a jump.
4. Times more than 100 ms apart count as 100 ms.

**Closest published work:** T. A. Funkhouser and C. H. Séquin, [*Adaptive Display Algorithm
for Interactive Frame Rates During Visualization of Complex Virtual
Environments*](https://pixl.cs.princeton.edu/pubs/Funkhouser_1993_ADA/index.php),
SIGGRAPH 1993. They pick the detail of every object so that the frame is predicted to fit. The CPU
does not know here what is in view, so ours only reacts, with one number for all.

**What it can't do:** see [what the budget can't
do](../design/drawing.md#a-budget-for-the-time-of-a-frame).

**Code:** `oneiroi-core/src/budget.rs`.
