# Bevy

The Bevy plugin runs graphs on the device Bevy draws with, and draws what comes
out in Bevy's main pass, straight from the pages it was computed in. No mesh is
made and nothing goes over the CPU. It uses the same wgpu as Bevy, so the device
is handed over as it is.

A graph saved in the editor is shown with an `OneiroiGraph`, and follows its file
while a game runs: see [Files](./files.md).

## A frame

1. **Main world:** all instances are evaluated together, and the work is
   submitted.
2. **Extract:** the render world gets an `Arc` of what each instance shows, and
   where it is. That `Arc` holds the values in the store, so the render world can
   be a frame behind on a thread of its own.
3. **Prepare:** each camera has a `DrawStage` of its own, with a view for every
   draw group, however many entities have it, see [below](#many-entities).
4. **Main pass:** the compute work of the stage is recorded, then a render pass
   into Bevy's colour and depth, right **before** the pass of Bevy's meshes.
   What surfaces hide of the skybox is not shaded then, and Bevy's pass resolves
   the samples of both, so MSAA is not resolved twice.

With `Oneiroi::frame_budget`, the first and the last encoder of the render graph hold a
timestamp each. So the [budget](./drawing.md#a-budget-for-the-time-of-a-frame) is for all
cameras, shadows and effects of Bevy together, and every camera gets the same strain.
Without one no encoder is made for it.

Both use reversed depth in 32-bit floats, so surfaces and meshes hide each other.

By AMD's RDNA Performance Guide:
- *Minimize the number of command buffer submissions*: drawing adds none, it
  records into Bevy's encoders. Computing adds one per frame.
- *Avoid just in time compilation of PSOs*: every shader is compiled on another
  thread when the first instance is seen.
- *Minimize the number of barriers*: the compute work of all instances shares its
  passes. The second render pass is the price for not touching Bevy's own.

## Where it is

`DrawView::world` puts a value into the world. The transform goes into the
camera for finding the detail and for culling, so both are right for any
transform. A material needs the world itself, since it is lit there: the pixel
shader brings its point and its normal over, in three rows of the arguments and
no storage. Normals take the inverse transpose, so stretched and mirrored
entities are lit right.

## Light

The materials of a graph are lit by **Bevy's own shader**. Bevy's
`StandardMaterial` is lit by one function, `apply_pbr_lighting`. Ours call the
same one, with the colour, roughness and so on their nodes worked out. So our
surfaces have everything its meshes are lit by: any number of suns, point and spot
lights, the shadows Bevy's meshes cast, environment maps, ambient light, fog, and
the tonemapping of a camera without `Hdr`.

### How the shaders come together

Our shaders are generated as WGSL. Bevy's are WESL modules which import each
other, and what they do depends on the camera: MSAA, prepasses, tonemapping and
so on.

1. A small WESL module of ours, `light.wesl`, imports Bevy's functions and
   offers two with plain numbers: `host_eye` and `host_light`, see
   [Materials](./materials.md).
2. Bevy's `ShaderCache` joins it with everything it imports, for the same shader
   defs Bevy gives its own meshes on that camera. That is about 63 KB of WGSL,
   the same text for every material.
3. The text goes in front of `fn material` in our generated shader, and the
   fragment shader calls `host_light`. The editor hands in our own light the
   very same way, so nothing of that is in Bevy.

Joining takes 36 to 45 ms, about ten times that without optimisations. It
happens once for every way a camera is set up, on another thread. Our surfaces
are not drawn until it is done. When a setting of a camera which is part of that
changes while it is seen, they are gone for these few frames.

By AMD's RDNA Performance Guide:
- *Avoid just in time compilation of PSOs*: the shaders with Bevy's light are
  compiled on another thread as well.
- *Minimize the number of pipelines*: a material is one pipeline for each camera
  setup, as in Bevy.

### What is bound

A device may bind only four groups. A draw of ours has two, Bevy's camera has
two (its lights and shadow maps, and its arrays of textures). So they fit
exactly: ours stay 0 and 1, and Bevy's are bound as 2 and 3. A bind group does
not know its number, so Bevy's own are bound as they are, without a reference.

### Images

They stay ours. The generated `fn material` reads images and material values from our
groups, and only what comes out goes into `host_light`. Bevy never knows that
there was an image, so nothing has to become a `StandardMaterial`.

The files are **assets of Bevy**, by the path a texture node names. So they are
found where the other images of a game are, are processed and packed with them,
and show at once when they are saved again. Any format Bevy reads works, also
compressed ones.

Bevy makes no mips for a PNG or a JPEG, and without them an image sparkles from
afar. We copy those once on the GPU with all their mips, and every camera reads
the same copy. An image which has mips already, or is compressed, is read as it
is. That is the better choice for a game, since the original of a reference stays in
memory next to it.

A sphere of ours and one of Bevy's in the same light are 0.1 to 0.2 of 255 apart
on average. The tests compare such pictures for every kind of light, with the
shadow of a Bevy mesh on them.

### Would WESL be better for our own shaders?

Bevy joins its modules with WESL, so ours could be WESL too. It would give us
imports and `@if`. We measured both ways on 99 shaders of surfaces with this
light, on a cloud machine:

| | Median | Longest |
|---|---|---|
| Generate WGSL and validate it | 8.9 ms | 14.6 ms |
| Hand the whole shader to WESL | 92.5 ms | 139.8 ms |

An artist waits for this whenever a link in a material changes. What is
different between our shaders is not which parts are in them but the code itself,
which comes from the graph, and WESL does not help with that. So WESL only joins
Bevy's modules, once, and ours stay generated.

## Shadows

Every light of Bevy which throws shadows of its meshes throws them of ours too,
and `NotShadowCaster` spares an instance. We draw into **Bevy's own shadow maps**,
in a pass after the one of its meshes. So the light finds both in one place, and
nothing changes in how a shadow is read or blurred.

- **One stage for all maps.** Each cascade of a sun, each of the six sides of a
  point light and each spot light sees every instance with a detail of its own.
  The compute work of all of them is recorded once, before the first map.
- **Half as fine.** A surface may be off by one texel of the map. A shadow is
  blurred over a few anyway.
- **What is in front of a sun's map** is not cut off (`DEPTH_CLIP_CONTROL`), or
  the shadows of things behind the camera would be missing. Devices without it
  miss them.
- The depth of everything opaque is one pipeline for each type of surface, with
  no fragment shader. Only a mask reads its material, for its holes.

By AMD's RDNA Performance Guide:
- *Minimize the number of barriers*: the compute work of all maps shares its
  passes, instead of alternating with them.
- *Avoid just in time compilation of PSOs*: cameras and shadow maps share their
  pipelines, so each is compiled once.

**What it costs:** a view in each map for every draw group, as many entities as are
in it. A sun with four cascades makes four of them, a point light six, see
[many entities](#many-entities). With hundreds of materials that is
what gets expensive first. Keeping a map while neither its light nor anything in it
moves, as the editor does, would help those.

## SSAO and TAA

Not built. This is what we found in Bevy's code, and how we would do it.

Both read the **prepass** of a camera: depth and normals for SSAO, depth and
motion for TAA. Our surfaces are in none of them. SSAO then sees what is behind
our surfaces, so we leave it out of their light. TAA takes the motion of what is
behind them, so they smear when something moves, and their edges stay rough.

**The way:** draw our surfaces in the prepass too, after Bevy's meshes.

| Step | What it takes |
|---|---|
| A prepass shader | A third variant of our pixel shaders next to colour and depth. It writes the normal in the world and the motion on screen, in Bevy's formats |
| One detail for both passes | The prepass and the main pass have to draw the same triangles. Our compute work is recorded before the prepass then, and both draw from its buffers. It costs no more than today |
| Equal depth passes | We keep only what is nearer. What the prepass drew has the same depth, so the main pass has to keep that too, and positions have to be `@invariant` |
| The jitter of TAA | Bevy moves the camera by less than a pixel each frame, but only in its own uniform. We have to put the same into our matrix |
| Motion | Where a point was in the last frame: the last transform of the entity and the last matrix of the camera. Bevy has the second in a buffer already |

Once that is there, SSAO is a few lines in `light.wesl`, the same Bevy has for its
meshes. Contact shadows need the same prepass.

**The hard part is motion of what changes its shape.** The last transform is not
enough when a parameter moves. Since we work points out from parameters, the
right way is to work out the same point from the parameters of the last frame.
Those are in the store as long as someone holds them. It needs the same patches
in both frames, so a change in how many there are has to count as no motion. We
would start with transforms only.

**What it costs:** our surfaces are drawn once more, without light. In return the
main pass shades each pixel once, which pays off where Bevy's light is expensive.

## Many entities

A view has buffers, bind groups, compute passes and draws of its own, whatever it
shows. wgpu keeps track of all of them, and that is what an entity costs on the
CPU: of a frame with 500 entities and a sun with shadows, 60 % went into encoding
and submitting that work, 18 % into preparing the views and 1 % into evaluating the
graphs (samples of a release build on Linux, on a device in software). Each entity
was a view for the camera and for each shadow map.

So entities which **look alike** are drawn at once, in a single view for each
camera and shadow map:

- **Who looks alike:** entities which show the same types of values, with materials
  which only differ in values, like a colour, or in the images they read. The shapes may differ as well, and so
  may what they are references to and how many there are, like the leaves of trees. Each
  likeness is found once when an entity changes, so that comparing two of them in a
  frame is comparing pointers. Entities also have to throw shadows alike and be on
  the same layers.
- **A place for each entity:** 14 words, three rows of its transform, how much that
  stretches at most, and which value it shows. Each value has three words, where the
  rows of its references are, how many, and where its groups are. All of it is in one
  buffer which every camera and every shadow map reads, and it is only written again
  if something in it changed. Shapes and rows are read where the graph left them.
- **References to references:** a leaf is where its row puts it on the tree, and then where
  the place puts the tree. Which row and which place that is comes out of its number,
  which is `place * rows + row` with room for as many rows as the largest value has.
  Nothing is added up or searched, and nothing stores where a leaf is. Culling skips
  the numbers without a row.
- **Stretched, sheared and mirrored** entities are among them. The transform of a
  place is applied to points and normals once a shape has worked them out, so a
  sphere stays a sphere to the code which draws one. How finely it is drawn is
  measured in the world, after all of it.
- **Their materials' values** are read where the graph left them, as ever. The table
  of the view has where those of each value start, and each pixel reads the ones of
  the value it is on. That is a shader of its own: where all entities have the same
  values, they are read once for the whole draw.
- **They look the same** as on their own but for single pixels: where two entities
  pass through each other the one drawn first wins a tie of their depths, and they
  are drawn in no fixed order. The outline of a stretched one can be cut otherwise,
  since on its own that is measured before it is stretched. A material reads
  the place of each entity, the rest position on its shape, and as its number the one
  the graph gave a reference, or `0`: a random value never tells entities apart, or one
  would change its look when another like it appears.
- **Which shaders there are:** entities which show references are always drawn this way,
  a single one too, so the shaders of plain references are not compiled in advance. Only
  references on distributed points need them, and get them on another thread once there
  are any. Entities which show such points are still drawn on their own.
- **Room:** a view keeps as much for each entity as its largest value needs. Only
  values with about as many references and patches are together, both up to the next power
  of two, so at most three quarters of it are empty. More than 2^18 patches make
  another view.
- **While the shader for this compiles**, entities which are no references are drawn on
  their own, so none is missing or has another material. References are drawn in a view for
  each value then, as long as they had their material before: another tree does not take
  it from the ones which are there.

### Very many references

From 65,536 references on, a graph which puts references to references keeps
[a block and its places](./drawing.md#places-of-a-block), as in the editor. An entity
which shows such a value is drawn **on its own**, with the same culling and the same
[room for what is seen](./drawing.md#fixed-room-for-what-is-seen).
- **Sharing a view would save next to nothing.** One has room for 2^18 patches, so it had
  at most four entities of that many references before.
- **What the editor draws faster is faster here as well:** clusters of 64 references which are
  left out at once, and flat quads for what is smaller than 12 pixels. Both need a value of
  its own in each view, so entities which are drawn at once have neither.
  On an RX 7800 XT forests take 28 to 55% less time for all of our passes with shadows, and a
  city of 9 million bricks 77% (`benchmarks/references.md`).
- **The quads of a shape are only worked out for places of a block.** That takes the CPU a
  while, and nothing else draws them here. Balls which are all turned the same way are up
  to 15 of 255 off as quads, since the same few of 16 points light all of them. A forest in
  the sun is within 3% of what its shapes give.
- **The entity moves the camera, not the references.** What is seen, how large it is and which
  way a quad faces are found with the camera turned back into the space of the graph. So an
  entity can be turned, stretched and mirrored, and nothing is written when it moves. A
  test compares each with a row for each reference, with shadows, near and far.
- **All it shows is on its own,** also what is few references or none. Entities with a forest
  each are too few to share the trunk of it.
- **Its shaders are compiled when the first one appears,** on another thread, like those of
  references on distributed points.

**What no camera or light sees** is left out before any of its passes: an entity on its
own by its [bounds](./bounds.md), and a draw group if none of its entities are in the picture.
- Each shadow map asks for itself. A sun also sees what is behind it, so what throws a
  shadow into the picture is always there.
- Entities out of the picture among others which are in it stay in their view. The GPU
  leaves them out patch by patch, and the table of places only changes when something
  moves, not with the camera.
- What is left out keeps its numbers of views. If the others moved up, they would set up
  their bind groups again whenever the camera turns.
- An entity has to have had all its shaders in a camera before it is left out there. Else
  it would be seen without its material when the camera turns to it.
- 16 pixels around the picture count as in it: tiny references are drawn larger than
  they are, and lines have a width in pixels.

By AMD's RDNA Performance Guide:
- *Minimize the number of barriers*: a draw group has one set of buffers which its passes
  write and read in turn, instead of one for each entity.
- *Avoid just in time compilation of PSOs*: the shader for this is compiled on another
  thread when a camera appears, and nothing waits for it.

## Baked materials

A material which only depends on where on a surface it is can be
[baked](./materials.md#baking): it is drawn into three images once, and costs three
reads for each pixel after that, however many nodes it has. The baker is the one of
the editor, but what is around it is not the same:

- **Baked once for all cameras.** Every camera and the shadow maps have an array of
  images of their own. Bakes are made outside of them, in the render world, and each
  camera has them among its images.
- **Live first.** A material is drawn live until it is baked and every shader which
  draws it baked is there. So nothing shows a stand-in, and nothing waits. The price
  is that its own shader is compiled as well.
- **Only what rests.** A material is baked once it stayed as it is for 10 frames. One
  which is animated is never baked, or it would be again in every frame.
- **A few in a frame.** At most eight, and no more texels than one of 1024² has, which
  takes 1.3 ms. A level full of them is baked over some frames instead of in a long one.
- **By what it is made of.** Entities with the same material share a bake, whatever
  graph it is from. What nothing shows is kept for 120 frames.
- **What is worth it** is [decided by cost](./materials.md#baking), as in the editor.
  What reads image files is only baked if the graph asks for it with **Bake**: how large
  they are is not known, so a bake might be coarser.
- **Not to share a view.** Cheap materials which are built differently would share one if
  they were baked, but take longer for each pixel. They stay live, with a view each.
- **`Oneiroi::bake_bytes`** says how much they take at most, 256 MB at first. With 0
  only what a graph asks for is baked.

**Each value has images of its own.** Otherwise every colour of a baked pattern would
be a view again. The table of a view has where the images of each value are, behind
where its values are, and each pixel reads out of the array by that. Materials which
were built differently share a view too once they are baked: one shader draws all of
them which have the same settings. The same way, live materials which only read other
images share one.

An image which is not the same for a whole draw costs more: AMD's hardware reads one
image at a time, so the compiler puts a loop around each read, once for each image in a
wave. Where nearly every wave sees one image, that loop costs nothing. What does is
that each pixel waits for where its images and its values are, and then for the
values. So there are three shaders, for materials which are the same for all values,
have other values, or other images as well.

By AMD's RDNA Performance Guide, *avoid just in time compilation of PSOs*: they are
compiled on another thread, and only used once they are there.

## Never waiting

References need the size of their shape, which only the GPU may know. It is a small
readback: asked for, and picked up some frames later. The scene before is drawn
until then. A scene which is waited for is finished before a newer one is begun,
or something which changes every frame would never be seen.

## Meshes

`ShowAsMesh` makes an instance a mesh of Bevy instead, for its materials, its
shadows and everything else only meshes have. An instance with nothing to draw
as it is, and every instance without a device, is a mesh too. This way goes over
the CPU. A program should leave out the outputs of the mesh where it is not
used, since every output is computed.

## Memory for each view

A view keeps room for the pieces its patches are cut into, 40 bytes each. The
editor has a few views and gives each of them room for 65,536. With a view for
each of hundreds of entities that would take gigabytes. In Bevy all views of a
camera **share** that room, down to 2,048 for each. A patch which finds none is
drawn whole, and coarser up close.

## Limits

- References on points throw no shadow. Their generator makes them for one camera, and
  leaves out what is small to it.
- Shadow maps are drawn again in every frame, and cost most of it with hundreds of
  materials, see below.
- Lines are not lit, and not tonemapped without `Hdr`.
- `StandardMaterial` has more than our materials: clearcoat, transmission and
  anisotropy stay at nothing.
- A material which depends on the world, the instance or the view is never baked, so
  one with many layers costs the same from afar.
- Devices without arrays of images and buffers draw each baked material and each other
  image in a view of its own. DX12 is one, since wgpu has no arrays of buffers there.
- A file is read as colours or as numbers. Bevy keeps one image for each path, so
  a file which is used as both is what it was asked for first.
- Not in the prepass, so no SSAO, TAA or contact shadows, see above.
- What the editor only shows after a conversion, a Rectangle, is not drawn.
- An entity whose material is built differently and not baked is a view of its own, for
  each camera and shadow map it is in. So is one which shows references on distributed points,
  or [very many references](#very-many-references).
- Entities which look alike share the room for cut patches, so many of them close to
  the camera may be coarser than its entities on their own.
- On DX12 many views are far slower than on Vulkan, see below. That is left where many
  entities have materials which are built differently.
- On DX12 a first start takes seconds to look right, though nothing waits for it. In
  the example `tube` (RX 7800 XT, FXC) the tubes, their materials and their shadows
  were there after 5 to 6 s, on Vulkan after 1 s. See
  [Work on the GPU](./gpu-work.md#pipelines) for why it was 59 to 145 s before.
  Every shader is compiled anew on each start: wgpu has a cache on disk only for
  Vulkan, and Bevy does not use ours.
- The editor and any other host with a sky of ours still compile that shader, which
  can freeze their start on DX12 without DXC.

## What it costs

RX 7800 XT, Vulkan, 2560×1440, medians in ms of five runs of 500 frames
(2026-12-22). A sphere which fills the picture, main pass on the GPU:

| Lights | Our surface, Bevy's light | Our surface, our light | A mesh of Bevy |
|---|---|---|---|
| A sun | 0.204 | 0.168 | 0.239 |
| A sun with shadows | 0.289 | | 0.371 |
| A sun and 8 lamps | 0.682 | | 0.738 |

Our own light knows neither lamps nor Bevy's shadow maps, so only the first row
compares the two. Bevy's light costs 0.04 ms more there.

Entities which look alike share a view, see [many entities](#many-entities). Before,
each was a view of its own, for the camera and for each shadow map, four for a sun
and six for a lamp (2026-12-23, all passes in `benchmarks/entities.md`):

| Scene | CPU frame, before | CPU frame, now | CPU frame, Bevy | GPU casting shadows, before | now |
|---|---|---|---|---|---|
| 500 entities, a sun with shadows | 11.1 | 1.4 | 1.3 | 2.1 | 0.37 |
| The same, all of different sizes | 11.2 | 1.5 | | 2.1 | 0.38 |
| 500 entities, a sun and a lamp with shadows | 25.0 | 2.8 | | 7.0 | 0.67 |
| 2000 entities, a sun with shadows | 50.1 | 2.6 | 1.6 | 8.7 | 0.53 |
| 500 entities in other colours, a sun with shadows | 12.6 | 1.6 | | 2.1 | 0.37 |
| 2000 entities in other colours, a sun with shadows | 56.1 | 3.9 | | 8.8 | 0.54 |
| 500 stretched entities, a sun with shadows | 12.5 | 1.6 | | 2.2 | 0.38 |
| 500 trees with 64 leaves each, a sun with shadows | 35.6 | 1.7 | | 12.5 | 0.83 |
| 2000 trees with 64 leaves each, a sun with shadows | 180.5 | 3.7 | | 51.2 | 2.2 |

The left numbers are still what entities cost whose materials are all built
differently, unless they are baked.

Baking 500 entities with 8 layers of noise takes the main pass from 2.0 ms to 0.29, and
the CPU frame from 2.5 to 2.3. On DX12 all passes together only go from 2.6 to 2.1 ms,
and the CPU frame rises from 3.0 to 3.8, since each baked material is a view there
(2026-12-23, `benchmarks/baking.md`).

500 entities with one of 16 images each went from 2.2 ms of CPU to 1.6, and from 0.83 ms
of GPU to 0.63, as one view instead of 16. The main pass alone got slower, from 0.267 to
0.302 ms, since each pixel looks up its image and its constants (captures:
`benchmarks/baking.md`).

Few entities in other colours cost a little more on the GPU than on their own: two of
them with one filling the picture take 0.07 ms more, with shadows. About half is the
pixel shader, which waits for where the values of its shape are before it can read
them, and most of the rest is culling the references (captures: `benchmarks/entities.md`).

On DX12 the 500 entities with shadows went from 57 ms of GPU time to 1.0. Half of the
57 came from the checks of indirect draws Bevy leaves on there, which its own draws
need: without them it was 31. The rest was compute work, and why that takes so much
longer than on Vulkan with many views is not known. The main pass still takes twice
as long as on Vulkan, 0.68 ms.

What these numbers can't tell: the clock of the GPU was not fixed, and it ran faster
in some scenes. Bevy's meshes have no level of detail, so scenes with many entities
don't compare the light. The shadow maps of Bevy's sun were not measured.

## Tried or rejected

| Idea | Why not |
|---|---|
| Writing vertices into buffers of Bevy on the GPU | It stores what can be worked out, for one level of detail, and each kind of surface would need a kernel for it |
| Our surfaces as a phase item of Bevy | Each draw needs compute work before the pass, and pipelines and bind groups which Bevy's caches don't know |
| Drawing after Bevy's meshes | The skybox is shaded behind everything, and MSAA is resolved a second time |
| Turning the surfaces themselves with a kernel | It would write everything again whenever an entity moves |
| The light turned into the space of the entity | It breaks when stretched, and materials would see the wrong position |
| Bevy's lights in our own lighting shader | It was that way first, with one sun and a tinted environment. It was 1 to 2 of 255 off, and every light, shadow and fog of Bevy would have to be written and kept up again |
| Our whole shaders as WESL | Ten times slower for each material, see above |
| Our groups behind Bevy's | Every shader of ours would have other numbers in Bevy than elsewhere |
| A stage for each shadow map | Each would record its compute work between the passes, with barriers in between, and hold room of its own for cut patches |
| A shadow map of our own next to Bevy's | Every light would have to read two, and ours only knew one sun |
| Drawing shadows inside Bevy's pass | It is a phase of Bevy, and our surfaces are none for the reasons above |
| Reading Bevy's SSAO without being in the prepass | It is the occlusion of what is behind our surfaces |
| A black sky of ours for the stages of Bevy | Bevy brings the light, and compiling the shader for the harmonics of the sky froze the start on DX12 for 11 to 14 s (RX 7800 XT). Now a stage has no sky at all |
| Joining Bevy's modules in the frame which needs it | 40 ms is several frames |
| Reading image files with the loader of the editor | It only knows files on disk, so nothing packed into a game, and each camera would hold every image again |
| An asset type of our own for images | No second copy, but only PNG and JPEG, and nothing of what Bevy does for images |
| A `StandardMaterial` for each of our materials | Its values are uniforms and images. Ours are worked out for each pixel by the graph |
| Numbering the references to a draw group for materials | Each entity would get a random value of its own, but another one whenever one before it appears or goes, and a single entity has none |
| Stretched entities as rows of references | A row has one scale, and shapes are worked out for that. Now they have a transform of their own, which comes after the one of the row |
| A row for each leaf of each tree | 500 trees with 64 leaves are 32,000 rows of 40 bytes, written again whenever a tree moves. Both transforms are put together where a leaf is drawn instead |
| Adding up how many references come before each entity | No room is empty, but each reference has to search for its entity |
| The transform of the entity in the shader of all references | One shader less, but a meadow would pay for it in every vertex |
| Only entities which show the very same as references | Built first. Every tree with another seed was a view of its own again |
| Buffers which many views share, each bound at its own offset | Fewer buffers for wgpu to keep track of, but as many bind groups, clears and draws. One view for all of them has none of that |
| One shader which always reads values for each shape | Every pixel of all references would pay for it, also in a meadow where all have the same |
| Sharing a view only from a dozen entities on | By our estimate the GPU breaks even there: a view of its own costs it about 5 µs for each entity with shadows, sharing one 70 µs at most. But the CPU gains 20 µs with each entity, and the picture would switch shaders whenever one appears or goes |
| Baking in every camera | Each would bake the same again and hold it, 21 MB for one of 1024² |
| Baking right when a material appears, as the editor does | Something has to stand in until its shader is there. In the editor that is a grey material, in a game it would be seen |
| A fourth shader, for other images with the same material values | It would save up to half of the 0.035 ms which 500 entities with other images cost more in the main pass, for one more shader to compile for each material. Not tried |
| Baking everything which can be | A material of one image file would take three times the memory, and could be coarser |
| One shader which culls references in the editor and entities in Bevy | It took 30 registers instead of 20, and 2.5 µs more in the palace, where nothing has places. They are two now |
| Entities as outer places of [places in places](./drawing.md#places-in-places) | Many equal forests would be one view. But places of a graph have one scale and entities three, each value would need a block of its own in the culling, and there are few entities with that many references |
| Entities as instances of the graph | It would evaluate a graph again for every entity that moves |
