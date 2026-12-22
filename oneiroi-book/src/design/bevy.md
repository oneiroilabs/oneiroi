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
   value of every instance.
4. **Main pass:** the compute work of the stage is recorded, then a render pass
   into Bevy's colour and depth, right **before** the pass of Bevy's meshes.
   What surfaces hide of the skybox is not shaded then, and Bevy's pass resolves
   the samples of both, so MSAA is not resolved twice.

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
   offers one, `host_light`, with plain numbers as arguments.
2. Bevy's `ShaderCache` joins it with everything it imports, for the same shader
   defs Bevy gives its own meshes on that camera. That is about 63 KB of WGSL,
   the same text for every material.
3. The text goes in front of `fn material` in our generated shader, and the
   fragment shader calls `host_light` instead of our own light.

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
not know its number, so Bevy's own are bound as they are, without a copy.

### Images

They stay ours. The generated `fn material` reads images and constants from our
groups, and only what comes out goes into `host_light`. Bevy never knows that
there was an image, so nothing has to become a `StandardMaterial`.

The files are **assets of Bevy**, by the path a texture node names. So they are
found where the other images of a game are, are processed and packed with them,
and show at once when they are saved again. Any format Bevy reads works, also
compressed ones.

Bevy makes no mips for a PNG or a JPEG, and without them an image sparkles from
afar. We copy those once on the GPU with all their mips, and every camera reads
the same copy. An image which has mips already, or is compressed, is read as it
is. That is the better choice for a game, since the original of a copy stays in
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

## Never waiting

Copies need the size of their shape, which only the GPU may know. It is a small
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

- Our surfaces cast no shadows, neither on each other nor on Bevy's meshes.
- Lines are not lit, and not tonemapped without `Hdr`.
- `StandardMaterial` has more than our materials: clearcoat, transmission and
  anisotropy stay at nothing.
- How much Bevy's light costs per pixel against our own is not measured yet.
- Materials are never baked, so one with many layers costs the same from afar.
- A file is read as colours or as numbers. Bevy keeps one image for each path, so
  a file which is used as both is what it was asked for first.
- Not in the depth or motion prepass, so SSAO and TAA don't know of our surfaces.
- What the editor only shows after a conversion, a Rectangle, is not drawn.
- An entity is a view of its own even where many show the same. Drawing those as
  copies of one is the next step.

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
| Prefiltering a black sky for the stages of Bevy | Bevy brings the light, and compiling the shader for the harmonics of the sky froze the start on DX12 for 11 to 14 s (RX 7800 XT). `Environment::dark` binds cleared textures instead |
| Joining Bevy's modules in the frame which needs it | 40 ms is several frames |
| Reading image files with the loader of the editor | It only knows files on disk, so nothing packed into a game, and each camera would hold every image again |
| An asset type of our own for images | No second copy, but only PNG and JPEG, and nothing of what Bevy does for images |
| A `StandardMaterial` for each of our materials | Its values are uniforms and images. Ours are worked out for each pixel by the graph |
