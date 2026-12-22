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

- **The sun** is the brightest `DirectionalLight`, in lux, with the exposure of
  the camera.
- **The ambient light** is a white environment which is tinted, so a light which
  changes prefilters nothing again. Bevy has a surface scatter a bit less than
  half of its ambient light, by a formula of its own and not by physics. We do the
  same, or our surfaces would be twice as bright in the shade.

A sphere of ours and one of Bevy's in the same light are within 1 or 2 of 255 on
average. The tests compare such pictures.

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

- **Only cameras with `Hdr`.** Without it Bevy tonemaps in the shaders of its
  meshes, and there is no pass of its own to do it for ours.
- No shadows, neither between our surfaces nor with Bevy's meshes.
- No point or spot lights, and no `EnvironmentMapLight`.
- Images of materials are a checker, and nothing is baked.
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
| `EnvironmentMapLight` from Bevy as our environment | Later: it is prefiltered in another layout |
