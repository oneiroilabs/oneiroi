# Random numbers and points

What artists get from these is in [Scatter](../design/scatter.md) and [Placing and
varying](../design/placing.md).

## Hash

Turns numbers which are close to each other into ones which look random, the same on every
processor.

- **In:** a 32-bit word, or several. **Out:** a 32-bit word.

1. `state = value * 747796405 + 2891336453`
2. `word = ((state >> ((state >> 28) + 4)) ^ state) * 277803737`
3. The hash is `(word >> 22) ^ word`.

**Several words** are hashed one after the other: `hash = pcg(hash ^ word)`. **A number from
0 to 1** is the upper 24 bits divided by 2^24, which an `f32` holds exactly.

**Cost:** two multiplications of integers for each word.

**Source:** M. E. O'Neill, [*PCG: A Family of Simple Fast Space-Efficient Statistically Good
Algorithms for Random Number
Generation*](https://pcg-random.org/pdf/hmc-cs-2014-0905.pdf), 2014. As a hash for shaders:
M. Jarzynski and M. Olano, [*Hash Functions for GPU
Rendering*](https://www.jcgt.org/published/0009/03/02/paper.pdf), Journal of Computer
Graphics Techniques 9(3), 2020.

**Code:** `oneiroi-core/src/wgsl/pcg.wgsl`, `oneiroi-nodes/src/distribute.rs` (`pcg`,
`hash`, `unit`), `value/noise.rs`.

## Noise

A smooth random number from 0 to 1 for every point in space, with finer bumps on top of
larger ones, and none which are finer than a pixel.

- **In:** a point, the detail (how many octaves on top), the roughness, the footprint (how
  far apart pixels are, or 0), and after how many cells it repeats.

1. **Value noise:** each corner of a grid of whole numbers has a number from the hash of its
   coordinates. A point blends the 8 corners of its cell, with `f² (3 - 2 f)` for each axis.
2. **Octaves:** add noise of twice the frequency each time, `roughness` times as strong as
   the one before, at most 16. A detail which is no whole number adds the last one partly.
   Each is moved by its own offset, so their grids do not line up.
3. **Footprint:** an octave counts by `2 - 4 × frequency × footprint`, kept from 0 to 1. So
   it begins to fade at a quarter of a cell for each pixel and is gone at half of one. What
   is gone has its mean instead, so the noise does not get darker far away.
4. **Repeating:** corners are taken modulo the period, which doubles with the frequency.

**Cost:** 8 corners of 3 hashes for each octave. One which is finer than a pixel costs
almost nothing.

**Source:** K. Perlin, [*An image synthesizer*](https://history.siggraph.org/?p=107418),
SIGGRAPH 1985, for noise from a lattice and for adding octaves. A. Norton, A. Rockwood and
P. Skolmoski, [*Clamping: A method of antialiasing textured surfaces by bandwidth limiting
in object space*](https://history.siggraph.org/?p=106332), SIGGRAPH 1982, for fading what is
finer than a pixel to its mean.

**Ours differs:** Perlin blends gradients at the corners, we blend numbers. That is cheaper,
and shows the grid a bit more.

**Code:** `oneiroi-nodes/src/value/noise.rs`.

## Points in tiers

**Ours.** Spreads points over a surface so that each has a place and random numbers of its
own, which do not change when more points are asked for.

- **In:** an element with parameters from 0 to 1 (one for a curve, two for a surface), the
  density, a seed, a strategy: *random*, *grid*, or *grid* moved at random.
- **Out:** for any cell, whether it has a point, where it is and its hash. So any part can
  be made alone.

1. **Measure the element.** The *stretch* at a place is how much area a unit of the
   parameters covers there, from differences. The size is its integral, by Gauss-Legendre
   quadrature with 3 points in each of 4 intervals along each parameter. The largest stretch
   is the largest of those samples, and a tenth more.
2. **Base grid:** as many cells along each parameter as make them about square, at most 256.
3. **Tree:** each cell of the base grid is tier 0 and has one candidate. A cell of a tier
   has 4 children in the next one (2 on a curve). The first of them stands for the candidate
   of its parent and adds none. So tier `t` adds `3 × 4^(t-1)` candidates, and all tiers up
   to it have `4^t`.
4. **Depth:** go down until there are as many candidates as wanted. Of the deepest tier only
   a part is kept, those whose hash is below it.
5. **Hash:** of seed, group, element, cell of the base grid, tier and cell in the tier.
6. **Place:** for a grid the corner of the cell, for a moved one a random step from there.
   For *random* it is anywhere in the *parent* cell: its 3 new candidates and the ones
   before are spread evenly over it.
7. **Even over the area:** *random* starts with as many candidates as the largest stretch
   needs, and keeps each with the probability `stretch / largest stretch`. This is rejection
   sampling. A grid is not thinned, as it would get holes.

**Cost:** constant for a candidate, whichever it is, without any memory. Measuring is 144
samples of a surface, once for each element.

**What holds:**
- A coarser choice is a subset of a finer one: more density only adds points.
- No point depends on the camera, on other points, or on the order in which they are made.

**What does not hold:** points are not kept apart from each other. *Random* has clumps like
any independent points.

**Closest published work:** J. Kopf, D. Cohen-Or, O. Deussen and D. Lischinski, [*Recursive
Wang Tiles for Real-Time Blue Noise*](https://johanneskopf.de/publications/blue_noise), ACM
Transactions on Graphics 25(3), 2006. Their points can be made for any part alone and get
denser without moving too, and keep apart from each other. That takes tiles which are made
before and stored. Ours need no table, follow the parameters of a surface, and have a hash
which stays. The rejection is by J. von Neumann, [*Various techniques used in connection
with random
digits*](https://mcnpx.lanl.gov/pdf_files/InBook_Computing_1961_Neumann_JohnVonNeumannCollectedWorks_VariousTechniquesUsedinConnectionwithRandomDigits.pdf),
in 1951.

**Code:** `oneiroi-core/src/compute/wgsl/distribute.wgsl`,
`oneiroi-nodes/src/distribute.rs`.

## Points for a view

**Ours.** Makes those [points in tiers](#points-in-tiers) which one view can see, at a
density which follows the distance, in a fixed amount of memory.

- **In:** elements with their measures, a view, room for a number of references.
- **Out:** rows of references. Nothing is known of them on the CPU.

1. **Base cells:** for each make a sphere around 9 of its points, a quarter larger. Leave
   out those the view can not see.
2. **Tiers of a cell:** `log2(p / fade)`, where `p` is how many pixels the points of tier 0
   are apart where the cell is nearest, and `fade` how many pixels points have to be apart.
   Each tier halves the distance.
3. **Subcells:** a tree which is more than 5 tiers deep is cut at the tier 5 above its
   deepest one, into at most 64 by 64 subcells. Each is tested like a base cell. So a large
   cell is left out in parts, where only some of it is seen.
4. **Tiles:** each tier of what is left is cut into tiles of 64 cells. A workgroup adds up
   how many each of its threads needs with a [prefix
   sum](./detail.md#sorting-pieces-into-buckets), and reserves all of them with one atomic.
5. **Points:** a workgroup for each tile, a thread for each cell. A point is kept if its
   tier is below `log2(p / fade)` at its own depth, and grows in over the last tier before
   that.
6. **Room:** count how many points were wanted. Where that is more than there is room for,
   or tiles ran out, multiply `fade` by `1.05 × √(wanted / room)` for the next frame, as the
   number of points falls with the square of their distance. Below half of the room lower it
   again, by at most a half in a frame and never below what was asked for.

**Cost:** grows with the cells which are seen, not with the points there are.

**Closest published work:** J. van Muijden, [*GPU-Based Run-Time Procedural Placement in
Horizon: Zero
Dawn*](https://www.guerrilla-games.com/read/gpu-based-procedural-placement-in-horizon-zero-dawn),
GDC 2017. It makes plants around the player on the GPU, with a prepared pattern of
thresholds tested against maps of density. Ours has no pattern and no maps, works on any
parametric surface, and picks the density for each view from what it shows.

**What it can't do:** `fade` is one frame late, so a frame which suddenly sees far more has
points missing at random.

**Code:** `oneiroi-shaders/src/wgsl/scatter.wgsl`.
