# Algorithms

These pages define the algorithms Oneiroi is made of: what goes in, what comes out, which
steps are in between, and where they are published. The [design
pages](../design/overview.md) say why something is the way it is, and what it gained. These
say what it does.

## Think in algorithms

- **Name the problem before the code.** Say what goes in and what has to come out, without a
  node, a scene or a buffer in it. Then look for who solved it before.
- **Use a published algorithm where there is one,** and link the paper. What we do in
  another way is written down next to it, with the reason.
- **An algorithm of our own is marked as ours.** It is defined as closely as a paper would
  define it, and names the closest published work, so that the next one who looks can tell
  what is new about it.
- **Say how the time grows,** with what and on which processor.
- **The entry comes with the code,** in the pull request which adds or changes the
  algorithm.

## An entry

| Part | Says |
|---|---|
| Definition | The problem, in one or two sentences |
| In, out | What it is given and what it makes |
| Steps | Enough to write it again without the code |
| Cost | How time and memory grow |
| Source | The paper, or *ours* and the closest published work |
| Ours differs | What we do in another way than the source |
| Code | Where it is |

Paths are from the root of the repository. Where an algorithm runs on the CPU and on the
GPU, the two do the same steps, and tests compare them.

Counts and limits in these pages are those of the code when the page was written. Measured
times stay in the design pages.

## All of them

| Algorithm | Source |
|---|---|
| **[Curves and surfaces](./curves.md)** | |
| [NURBS into Bézier segments](./curves.md#nurbs-into-bézier-segments) | de Boor 1972, blossoming |
| [Rotation minimizing pose](./curves.md#rotation-minimizing-pose) | Wang et al. 2008, the join of segments is ours |
| [Length of a curve](./curves.md#length-of-a-curve) | Guenter and Parent 1990 |
| [Monotone curve through points](./curves.md#monotone-curve-through-points) | Fritsch and Carlson 1980 |
| [Exact arcs and Revolve](./curves.md#exact-arcs-and-revolve) | Piegl and Tiller 1989 |
| [Loft](./curves.md#loft) | Skinning, as in Piegl and Tiller; Catmull and Rom 1974 |
| [Sweep](./curves.md#sweep) | Ours |
| **[Random numbers and points](./points.md)** | |
| [Hash](./points.md#hash) | O'Neill 2014, Jarzynski and Olano 2020 |
| [Noise](./points.md#noise) | Perlin 1985, Norton et al. 1982 |
| [Points in tiers](./points.md#points-in-tiers) | Ours |
| [Points for a view](./points.md#points-for-a-view) | Ours |
| **[Detail](./detail.md)** | |
| [Steps of a piece](./detail.md#steps-of-a-piece) | Filip et al. 1986, Fisher et al. 2009, the measure is ours |
| [Steps which slide](./detail.md#steps-which-slide) | Moreton 2001 |
| [Pieces which face away](./detail.md#pieces-which-face-away) | Shirmun and Abi-Ezzi 1993, from samples in ours |
| [Sorting pieces into buckets](./detail.md#sorting-pieces-into-buckets) | Counting sort, Hillis and Steele 1986 |
| [Grids for whole references](./detail.md#grids-for-whole-references) | Ours |
| [Strain of a frame budget](./detail.md#strain-of-a-frame-budget) | Ours |
| **[Many references](./references.md)** | |
| [Clusters and sections](./references.md#clusters-and-sections) | Clark 1976, Haar and Aaltonen 2015 |
| [Thinning out](./references.md#thinning-out) | Cook et al. 2007 |
| [Quads](./references.md#quads) | Ours |
| [Fitting into the room](./references.md#fitting-into-the-room) | Ours |
| [An order which is never stored](./references.md#an-order-which-is-never-stored) | Ours |
| [Settling into planes](./references.md#settling-into-planes) | Ours |
| **[What is hidden, what is clicked](./visibility.md)** | |
| [Occlusion culling in two parts](./visibility.md#occlusion-culling-in-two-parts) | Greene et al. 1993, Haar and Aaltonen 2015 |
| [Depth mips in two dispatches](./visibility.md#depth-mips-in-two-dispatches) | AMD's Single Pass Downsampler |
| [Trying whether culling pays](./visibility.md#trying-whether-culling-pays) | Ours |
| [What is under a point](./visibility.md#what-is-under-a-point) | Olano and Greer 1997 |
| **[Running graphs](./running.md)** | |
| [Keys of results](./running.md#keys-of-results) | Merkle 1987, Mokhov et al. 2018 |
| [Planning from the outputs](./running.md#planning-from-the-outputs) | Mokhov et al. 2018 |
| [Levels and batches](./running.md#levels-and-batches) | Looks et al. 2017, Neubig et al. 2017 |
| [Uneven calls](./running.md#uneven-calls) | Ours |
| [Room in the store](./running.md#room-in-the-store) | Best fit, Wilson et al. 1995 |
| [Eviction](./running.md#eviction) | Least recently used, Sleator and Tarjan 1985 |
| [CPU or GPU](./running.md#cpu-or-gpu) | Ours |
| [Which bakes get memory](./running.md#which-bakes-get-memory) | Dantzig 1957 |
| [Bounds before a node runs](./running.md#bounds-before-a-node-runs) | Interval arithmetic, Duff 1992 |

## Not here yet

These pages began with the core: running graphs, shapes, detail, culling and drawing. The
light of the preview renderer, baking and materials beyond noise, the hosts and the editor
have algorithms too, which are still to be written down.
