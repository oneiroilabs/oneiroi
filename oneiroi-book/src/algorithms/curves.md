# Curves and surfaces

Why shapes are kept exact, and what that gained, is in [Surfaces](../design/surfaces.md).

## NURBS into Bézier segments

Turns a cubic NURBS curve into rational cubic segments, each of which can be evaluated on
its own.

- **In:** control points with weights, and knots. Without knots they are uniform, and
  repeated at both ends, so the curve starts and ends at its outer points.
- **Out:** a segment for each span of knots which is longer than nothing, as the
  coefficients of a homogeneous cubic.

1. Move the four control points of the span so that the first is at the origin.
2. For the span from knot `a` to knot `b` find the *blossom* at `(a,a,a)`, `(a,a,b)`,
   `(a,b,b)` and `(b,b,b)`: the Bézier points of the segment. A control point is the
   blossom at three knots which follow each other, so moving one of them at a time to `a`
   or `b` gets there with 6 blends of two points. De Boor's algorithm for each of the four
   takes 24.
3. Turn those into coefficients, and measure the segment there.
4. Move it back to where it is.

**Cost:** constant for a segment, and each is independent of the others.

**Source:** C. de Boor, [*On calculating with
B-splines*](https://doi.org/10.1016/0021-9045(72)90080-9), Journal of Approximation Theory
6(1), 1972. For blossoms: H.-P. Seidel, P. Barry, R. Goldman and L. Ramshaw, [*Blossoming,
The New Polar-Form Approach to Spline Curves and
Surfaces*](https://history.siggraph.org/?p=46393), SIGGRAPH course.

**Ours differs** in steps 1 and 4. A curve can be far from the origin while its segments are
small, and what all numbers of a segment share would take the precision of what differs.

**Code:** `oneiroi-nodes/src/curve/nurbs.rs` (`bezier_points`,
`local_span_segment`),
`curve/nurbs.wgsl`.

## Rotation minimizing pose

Gives a curve a pose at every point which turns with its tangent, but never around it, so
that what is swept along the curve does not twist.

- **In:** the segments of a curve.
- **Out:** a normal at both ends of each segment, from which the pose at any `u` follows.

**A step** carries the normal `r` from a point `x` with tangent `t` to the next, `x'` with
`t'`:
1. Mirror `r` and `t` at the plane between `x` and `x'`, with the normal `v = x' - x`.
2. Mirror the result once more, at the plane which takes the mirrored tangent to `t'`.

**Along a segment** there are 15 such steps. Turning with the tangent never changes the angle
between two normals. So how one normal gets from the start of a segment to its end says it
for all of them: the *start normal*, which is orthogonal to the tangent and to the axis of
the world the tangent is farthest from. On the CPU eight lanes each take a run of steps as a
3 by 3 matrix, and carry it through all of them.

**Joining** the segments: at the end of a segment its normal goes to the tangent at the
start of the next one by the shortest rotation. How far it is turned there from the start
normal of that segment is a turn in the plane, a cosine and a sine, and each segment finds
its own *turn* without knowing how those before it turn. Then a segment is turned by the product of
all turns before it, and its length adds up with them. A piece of a curve which is just a
point counts as heading along `x`.

**On the GPU** a segment reads the 16 turns before it at once, not one after the other, then
the next 16. For curves with more than 128 segments a pass joins each *segment run* of 16
before that.

**At a `u`** both normals of the segment are turned to the tangent there by the shortest
rotation, blended by `u` and made orthogonal to the tangent. A normal `n` is orthogonal to
the tangent `e` at its end, which leaves one fraction of that rotation: `n` becomes
`n - e (t · n) / (|e| + e · t)`, up to a multiple of the tangent `t` at `u`, which is taken
out anyway. `e` can have any length, so it needs no division.

**Where a curve stands still,** as at an end where control points repeat, its tangent is its
first derivative which is not 0. In the second half of a segment the second one counts backwards.
A derivative is a sum of three terms, and rounding leaves something of it where they cancel
out. So it counts as 0 if it is less than a millionth of its terms. Compared with a tiny
number instead, a curve which ended on a repeated point headed anywhere there.

**Cost:** 16 points for each segment, in parallel, and a product of two turns for each while
joining. On the GPU each segment goes over those before it, 16 at a time, so joining still
grows with the square of the segments, but 16 times slower for long curves.

**How many steps:** the error falls with the fourth power of them. On 4000 random segments
99 of 100 are within 0.03 degrees with 16 steps, and within 0.003 with 31.

**Source:** W. Wang, B. Jüttler, D. Zheng and Y. Liu, [*Computation of Rotation Minimizing
Frames*](https://doi.org/10.1145/1330511.1330513), ACM Transactions on Graphics 27(1), 2008:
the double reflection method.

**Ours differs:** one turn for each segment, and only the normals at its ends are kept. So
the pose does not depend on how finely something is drawn. In between it is close to the one
the steps would give, not the same.

**Code:** `oneiroi-nodes/src/curve/nurbs.rs` (`Transport::along`, `turn_to`, `join`,
`pose`, `carried`),
`curve/nurbs.wgsl`, `curve/polyline.wgsl`, `curve/curve.wgsl`.

## Length of a curve

Finds how long a segment is up to `u`, and at which `u` it has a given length.

1. **Length:** the integral of the speed from 0 to `u`, by Gauss-Legendre quadrature with 5
   points.
2. **The other way around:** start at `u = distance / length`. Repeat
   `u = u - (length(u) - distance) / speed(u)`, kept from 0 to 1, until it moves by less
   than 0.00001, at most 8 times. This is Newton's method.

**Cost:** 5 points for a length, 6 for a step of Newton's method: the speed at `u` is
evaluated along with the others, and all of them fit into the 8 lanes of a CPU.

**Source:** B. Guenter and R. Parent, [*Computing the arc length of parametric
curves*](https://doi.org/10.1109/38.55155), IEEE Computer Graphics and Applications
10(3), 1990.

**Ours differs:** they cut the curve in halves until the length is exact enough, and keep a
table of it. We take each segment as a whole and store one length for it. That is less exact
where the speed changes a lot within a segment, and needs neither a table nor a loop of
unknown length.

**Code:** `oneiroi-nodes/src/curve/nurbs.rs` (`length_until`, `u_at_distance`),
`curve/curve.wgsl`.

## Monotone curve through points

A smooth curve `y(x)` through points, which never goes beyond the points: it rises only
where they rise.

1. The slope of each interval is `d = Δy / Δx`.
2. The tangent at a point is the mean of the slopes beside it, or 0 where one of them is 0
   or they have different signs. At both ends it is the slope of the only interval.
3. For each interval take both tangents divided by its slope, `a` and `b`. Where
   `a² + b² > 9`, scale both down to a circle of radius 3.
4. Each interval is a cubic Bézier segment with these tangents.

**Cost:** two passes over the points.

**Source:** F. N. Fritsch and R. E. Carlson, [*Monotone Piecewise Cubic
Interpolation*](https://doi.org/10.1137/0717021), SIAM Journal on Numerical Analysis
17(2), 1980.

**Code:** `oneiroi-nodes/src/curve/curve2d.rs` (`smooth`). It is used by [curves drawn at an
input](../design/one-item-per-node.md#curves-drawn-at-an-input).

## Exact arcs and Revolve

Writes an arc as a rational cubic, without any error, and with it the surface a curve leaves
behind when it is turned around an axis.

1. Cut the angle into equal arcs of at most a quarter turn. Beyond half a turn an arc has no
   such form with positive weights, and points are spread unevenly long before that.
2. An arc with half the angle `h` is a rational quadratic: its two ends with weight 1, and
   where the tangents there meet, with weight `cos h`.
3. Raise its degree to 3: the inner points are `(q0 + 2 q1) / 3` and `(2 q1 + q2) / 3`.
4. **Revolve** does that to each of the four Bézier points of each segment, times its
   weight. That gives the 16 points of a patch.

**Cost:** a patch for each segment and arc. The number of patches follows from the angle
alone.

**Source:** L. Piegl and W. Tiller, [*A menagerie of rational B-spline
circles*](https://doi.org/10.1109/38.35537), IEEE Computer Graphics and Applications
9(5), 1989.

**Code:** `oneiroi-nodes/src/nurbs_surface.rs` (`arc_around`, `cubic`, `revolve`),
`nurbs_arc.wgsl`, `primitive/dim3/to_nurbs.rs`.

## Loft

A surface through several curves, one after the other.

1. **Cut all curves into as many pieces:** the least common multiple of their numbers of
   segments, at most 1024. Each segment is cut evenly by de Casteljau's algorithm, so no
   curve changes its shape.
2. **Along the curves** a patch has the four points of its piece on one curve and on the
   next.
3. **From curve to curve** it is a cubic. *Ruled* puts the inner points on the straight line
   between. *Smooth* lets every point head from the curve before to the one after, half as
   far as they are apart, as in a Catmull-Rom spline. At the first and the last curve it
   heads to its only neighbour.

**Cost:** a patch for each piece and pair of neighbouring curves, each worked out from its
index alone.

**Source:** Skinning, as in L. Piegl and W. Tiller, [*The NURBS
Book*](https://link.springer.com/doi/10.1007/978-3-642-59223-2). E. Catmull and R. Rom, [*A
class of local interpolating
splines*](https://scilit.com/publications/bc819bdccb85da8340b7af0ff6f524ec), Computer Aided
Geometric Design, 1974.

**Ours differs:** skinning as usual puts the knots of all curves together and solves a
system of equations for a surface which bends evenly. We cut by count and look only at
neighbours, so each patch can be made on its own on the GPU. Curves are matched segment by
segment, not by length.

**Code:** `oneiroi-nodes/src/nurbs_surface.rs` (`loft_columns`, `loft_column`,
`lofted_patch`).

## Sweep

**Ours.** The surface a profile leaves behind when it is moved along a curve, the spine,
with sharp corners where the spine has some, and a scale which can change along the way.

- **In:** the segments of the spine with their poses, a profile, a curve of the scale over
  the length.
- **Out:** the same number of patches for every segment of the spine, whatever its values
  are.

1. **A point** of a patch is the pose of the spine at `u`, plus the profile at `v` across
   it, times the scale at `u`.
2. **Corners:** where two segments meet at an angle, both are cut by the plane between them,
   whose normal `m` is the sum of both tangents. A point which is `p` off the spine is moved
   along the tangent `t` by `-(p · m) / (t · m)`, which puts it onto that plane. So both
   sides meet there. In between the move is blended from one end of the segment to the
   other.
3. **Scale:** a segment is cut where the curve of the scale has a joint. On each piece the
   scale is one cubic, which has the right value and slope at both ends (a Hermite cubic).
4. **Slots:** every segment gets as many pieces as the longest curve of the scale has
   segments. Those it does not need have no size. So which patch is where follows from its
   index.

**Cost:** segments × slots × pieces of the profile. On the GPU each patch is made on its
own.

**Closest published work:** sweeping along a rotation minimizing pose, as in F. Klok, [*Two
moving coordinate frames for sweeping along a 3D
trajectory*](https://doi.org/10.1016/0167-8396(86)90039-7), Computer Aided Geometric Design
3, 1986. The cut at corners is the miter joint of drawn lines, in space. What we add is that
the number of patches never depends on a value, which [saves a
readback](../design/gpu-work.md#readbacks).

**What it can't do:** where the spine bends tighter than the profile is wide, the surface
goes through itself.

**Code:** `oneiroi-nodes/src/curve/sweep.rs` (`cut`, `miters`, `Scaling`, `sweep_curve`),
`curve/sweep.wgsl`, `curve/cut.wgsl`.
