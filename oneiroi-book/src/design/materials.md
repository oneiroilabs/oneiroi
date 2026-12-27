# Materials

A material is made of nodes in the same graph as everything else. It never
becomes part of a shape, so no edit of a material runs a geometry node again.

## Values per pixel

- `shaded<f32>` and `shaded<vec3>` are a number or a vector for every pixel.
  Position, Normal or Random per Reference give them.
- Math, Mix and Noise are generic. On a list they run as kernels. On a value per
  pixel they become part of a shader. A single value becomes a value of the
  material. A list never becomes a value per pixel, since nothing says which
  element belongs to which pixel.
- Such values only exist while a graph is lowered and are never stored. They can
  not go through parameters or outputs of graphs yet.
- **Set Material** adds no operation and copies nothing. It only tells lowering
  what a shape is drawn with.

## Shaders

- **Each material has its own shader**, and all of its single values are material values. A
  slider never compiles anything. A new link compiles in the background, and
  until then the default material is drawn.
- **Standard Material** is one shader for all of its uses, compiled at the
  start. It has what is common, can not be baked, and costs nothing when it is
  not used: a tint per instance, and a second layer for moss or dirt. Rare things
  like clearcoat are left to materials of their own.
- **Noise** gives the same value in a kernel and in a shader. In a shader it
  leaves out what is finer than a pixel.

With 500 different shaders, a cold start took 110 ms for each and 7 ms with the
cache on disk. Standard Materials took none.

## Material values

Shaders read material values right where the graph left them, in the pages of the
store. Every material of a view is a draw of its own, so that a value is the
same for the whole draw. The way there:

| Material values are | Frame of 2000 materials |
|---|---|
| copied for every view in every frame | 65.6 ms: 30,000 tiny references with a barrier each |
| copied when they change | 26.5 ms, but still 50 ms while they all move |
| read in place | 16 ms while they all move. 1964 different shaders took 0.75 ms longer on the GPU, since AMD reads a value slowly if it could differ per pixel |
| read in place, a draw per material | The same, and 0.67 of those 0.75 ms are gone |

The rows are from different builds, and other things got faster in between.

## Joins of several materials

Shapes of one type are joined once, whatever they are made of. Beside the joined
value, lowering keeps which slice of it has which material. Nodes which keep the
elements in place keep the slices too. Others get the shapes of each material on
their own.

All slices are drawn as one view, with an indirect draw for each draw batch: the slices
whose materials have the same pipeline and images. 2000 joined tubes with one shader
took 1.7 ms per frame instead of 12.

A graph which uses another one gets its slices as they are, and may put references to
them somewhere. A slice is only another name for a part of a value, so it is cut
right after the join it is of, and needs no work list of its own. At first
nothing but drawing was thought to read slices, and a graph with a window of glass
and wood in a wall crashed.

Outputs of a graph which are drawn with one material inside still share it where
the graph is used. Each had a copy of its own before, so the meadow had 29
materials for the 13 there are, and its tooltips counted them all.

## Images

- All images are in **one array**, and a material stores an index. Devices
  without such arrays bind up to 8 images per draw.
- Files are read on a thread of their own and read again when they change. A
  checker is drawn until they are there.
- **Triplanar** textures need no UVs. In *rest* space they stick to a shape
  which is moved.

## Baking

The algorithm which shares out the memory:
[Which bakes get memory](../algorithms/running.md#which-bakes-get-memory).

A material which only depends on UVs is drawn into images once, and then with a
shader all baked materials share.
- **What can be baked:** what reads the surface UV, or UV in Meters in a pattern
  which repeats. Then one tile is baked. Everything which depends on the world,
  the instance or the view stays live.
- **How large** depends on how fine the pattern is, from 64² to 4096², or 1024²
  where lowering can not tell. A bake of 1024² takes 1.3 ms, one of 4096² 12 ms.
- **When it is worth it.** Only where a material is very expensive and a bake is
  much faster, in the editor and in every engine:
  - Each function a node calls for a pixel says about how many instructions and
    image reads it takes, by what lowering knows of its inputs. Noise counts its
    octaves, and whether it tiles. Only what the material reads counts, and only
    what is not the same for all pixels.
  - The [cost model](./cost.md) says what both take on a graphics card. They are
    apart, as what a read takes next to an instruction differs most from card to
    card.
  - A bake takes three reads. The cost model compares, and wants at least 250 ps
    for each pixel, about 0.5 ms of a picture at 1440p, which is five octaves of
    noise.
  - On an RX 7800 XT an octave of noise takes 65 ps for each pixel, 195 if it
    tiles, and the reads of a bake 15 together (`benchmarks/baking.md`).
  - It is a guess before anything ran: how many pixels are covered would be a
    readback, and octaves finer than a pixel are left out where it is drawn.
- **How many:** 256 MB of them by default. Those which save the most time per
  byte go first. How many pixels a material covers is not counted, as that would
  be a readback.
- **Material Output can choose:** always live, or always baked outside of the
  budget, however cheap it is.

## Light

The editor lights materials the way Bevy does, with the same exposure and
tonemapper, so that they will look alike once hosts draw them. The light is a
sky with a sun, or an `.hdr` file.

**Every light is plugged in the same way.** A light is some WGSL with two
functions, and the layouts of what it binds:

| Function | Says |
|---|---|
| `host_eye` | Where the camera is |
| `host_light` | The colour of a pixel, from the colour, roughness and so on which the material worked out |

Ours is `our_light`, [Bevy's](./bevy.md) is made of Bevy's shader modules. A
generated shader knows neither of them, so nothing in it is special for a host.

| Group | Holds | Changes |
|---|---|---|
| 0 | The patches, the arguments, the table of material values | with each draw |
| 1 | Images, samplers and pages, the same for all materials | when an image is loaded |
| 2, 3 | What the light needs | with each camera |

Our light has a group of its own, so the editor's device needs three. Its
arguments are a uniform again: they used to share a group with the array of
images, which may hold none.

By AMD's RDNA Performance Guide, *keep the descriptor set layout small*: a third
set is one more pointer for each draw, far below the 13 DWORDs it warns about,
and it is bound once for each pass.

Derivatives are taken at the start of a shader, before any branch or `discard`.
Inside a branch they are undefined: shadows had wrong pixels on AMD, while the
software GPU of the tests got them right.

Both sides of a surface are lit alike, so a normal on the far side is turned
around. The triangle decides which side the camera sees, by how the position
changes between pixels, and not the normal: triangles along an outline face the
camera while their normals already point a little away from it.

## Transparency

There are opaque materials and masks. Blending needs an order from back to front,
and patches are drawn in the order of their detail. If glass is needed,
*weighted blended transparency* fits best, since it needs no order.

## Tried or rejected

| Idea | Why not |
|---|---|
| A number for the material in every patch, and a table of slots | Setting a material would copy all patches to change one word, and run everything after it again. Names of slots would clash between graphs, and nothing says how it is drawn |
| An interpreter for material nodes in one fixed shader | No compiles, but a branch for each node and pixel |
| Working out materials in a pass after all geometry | It needs 12 to 16 bytes more for each pixel. The fallback if compiles ever take too long |
| Only a fixed shader, with all else baked | Nothing could depend on the world or the instance |
| A separate kind of graph for materials | Types per pixel do it in one graph |
| Choosing between whole materials for each piece | Inputs like Part or Normal do that per pixel, and can blend |
| An atlas, or arrays of images by size | Repeating images bleed at the borders of an atlas. Arrays force images into a few sizes and formats |
| Compiling materials on several threads | Put off. Simple to add when it is needed |
| Turning normals which point away from the camera around | The sun lit the outline of the dark side from behind: a dotted bright line |
| `front_facing` to tell the sides apart | Only what picks its own detail has triangles which go around the way its normal says |
| Our light in the same group as the images | It saved a third bind group, but our light was then another case in every shader, next to that of a host |
| The camera's place in our own arguments of the light | Every host had to fill in and bind a light of ours only for that. Now the light says where the camera is |
| Baking all that can be baked | It was that way first. A colour or a gradient costs less than the three images it was baked into, and they take memory |
| The number of nodes as the cost of a material | It was that way first. Noise of 16 octaves counted as much as an addition |
| Splitting joins by material | Every node after the join ran once for each material |

## Next

- Values per pixel through graphs.
- A value for each instance which a graph works out, like windows which are lit.
  It should be the first use of attributes in general.
- Normal maps, more kinds of noise, and a second, finer texture up close.
