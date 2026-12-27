# What is hidden, what is clicked

## Occlusion culling in two parts

Leaves out what is behind something else, without ever leaving out what is seen.

**Depth mips** are mips of the depth buffer in which each texel has the farthest depth of
those it stands for.

**A frame:**
1. Test every sphere against the depth mips of the last frame, from where the camera was
   then. Draw all which those do not hide.
2. Make the depth mips of this frame from what is drawn.
3. Of what was left out, draw all which the new ones do not hide.

Whatever step 1 gets wrong, step 3 puts right. So a fast camera costs time and never a
picture.

**Testing a sphere** with the center `c` and the radius `r`:
1. Put `c` through the matrix of the camera. Each of `x`, `y`, `z` and `w` can differ by `r`
   times the length of its row for any point of the sphere.
2. If `w` can be 0 or less, it is not hidden.
3. The rectangle on screen goes from the least to the most `x / w` and `y / w` which these
   allow.
4. Take the finest mip in which that rectangle touches at most 2 by 2 texels, and of those
   the farthest depth.
5. The sphere is hidden if its nearest possible depth is behind that.

Each of these only gets smaller for a sphere inside of this one. So what is in something
hidden is hidden by itself as well, and step 3 of a frame can find again what step 1 left
out, without a list.

**Cost:** a multiplication by a matrix and 4 reads for each sphere. Whole units and clusters
are tested first.

**Source:** N. Greene, M. Kass and G. Miller, [*Hierarchical Z-Buffer
Visibility*](https://www.cs.princeton.edu/courses/archive/spring01/cs598b/papers/greene93.pdf),
SIGGRAPH 1993, for the mips and for starting with what was seen in the last frame. U. Haar
and S. Aaltonen, [*GPU-Driven Rendering
Pipelines*](https://advances.realtimerendering.com/s2015/aaltonenhaar_siggraph2015_combined_final_footer_220dpi.pdf),
SIGGRAPH 2015, for the two parts on the GPU.

**Ours differs:** no list is kept of what was left out, as it would need room for nearly all
references. The second part finds it again with the same test.

**Code:** `oneiroi-shaders/src/wgsl/occlusion.wgsl`, `oneiroi-wgpu/src/draw/occlusion.rs`.
Why it is built that way is in [Drawing](../design/drawing.md#occlusion-culling).

## Depth mips in two dispatches

Makes nine mips with one barrier in between, instead of one for each.

1. A workgroup of 16 by 16 threads reads 64 by 64 pixels, 4 by 4 for each thread, and takes
   the farthest. That is the first mip.
2. Four more follow in memory of the workgroup: of each 2 by 2 threads one goes on with the
   farthest of their four values. So 16, 8, 4, 2 and 1 values a side are written.
3. A second dispatch does the same with the last of those mips, for the four which are left.

**Cost:** every pixel is read once, and a third more texels are written than the first mip
has.

**Source:** AMD, [*FidelityFX Single Pass
Downsampler*](https://gpuopen.com/manuals/fidelityfx_sdk/techniques/single-pass-downsampler/).

**Ours differs:** theirs needs one dispatch, whose last workgroup goes on with what all the
others wrote, found with an atomic counter. That takes memory which is coherent across
workgroups within a dispatch, which WGSL does not have for textures. So we have two.

**Code:** `oneiroi-shaders/src/wgsl/depth_mips.wgsl`.

## Trying whether culling pays

**Ours.** Decides on the CPU whether the next frames are drawn in two parts, from a count
which arrives some frames late.

1. **Resting:** 32 frames without. Then one makes depth mips, and the next one tests against
   them and counts how many triangles are hidden.
2. **Waiting:** until that count is there, all is drawn at once.
3. **On** from 2^19 hidden triangles, and until there are fewer than half as many. Otherwise
   it rests again.

**Cost:** two frames out of about 36 take longer where it does not pay.

**Closest published work:** a switch with two thresholds is a Schmitt trigger. Asking the
GPU for a count and not waiting for it is how occlusion queries are used.

**Code:** `oneiroi-wgpu/src/draw/occlusion.rs` (`Gate`).

## What is under a point

Finds the nearest surface under one pixel, with the same triangles the draw has, in a
compute shader.

1. Move the view so that the point is at the origin.
2. The corners of a triangle are `a`, `b`, `c` before the division by `w`. Its weights at
   the origin are the cross products of `x` and `y`: `b × c`, `c × a`, `a × b`.
3. The triangle is there if all of them have the same sign, and the `w` they give is more
   than 0.
4. The depth is that of the corners, blended by the weights and divided by `w`. The nearest
   of all is kept with an atomic.

As nothing is divided before that, a triangle can go behind the camera and is not clipped.

**Cost:** constant for a triangle, and no picture is drawn.

**Source:** M. Olano and T. Greer, [*Triangle Scan Conversion using 2D Homogeneous
Coordinates*](https://userpages.cs.umbc.edu/olano/papers/2dh-tri/), Graphics Hardware 1997.

**Code:** `oneiroi-shaders/src/wgsl/pick.wgsl`. It is used [in
Godot](../design/godot.md#clicking-a-surface).
