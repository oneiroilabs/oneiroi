# Godot

`oneiroi-godot` is being ported to the new engine, for Godot 4.8. So far it runs
nodes on Godot's `RenderingDevice`, draws their surfaces with Godot's light and
shadows, has a node for scenes, and a node editor inside Godot. The plugin for the old engine and Godot 4.4 is in `oneiroi-godot-4.4` until the new one
can do all its editor does.

The crate is outside of the workspace, with a lock file of its own: only it needs
the bindings of Godot, which take long to build.

## Running nodes

`GodotExecutor` implements [`Device`](./gpu-work.md#backends), so what runs where and
together is the same as with wgpu. There is no wgpu in the plugin.

- **One buffer for everything.** A shader of Godot binds single buffers, never an
  array of them. So all pages of the store are one after the other in one buffer,
  the arena. In a call, the page is the word it starts at. The shaders are generated for
  either (`Memory::Pages`, `Memory::Arena`) from the same code.
- **The arena doubles** when a page does not fit, and what is in it is copied on
  the device. Godot counts the bytes of a buffer with 32 bits, so what is beyond 4 GiB
  runs on the CPU. So does a value larger than 128 MiB, which is what every
  device can bind: Godot does not tell what this one can.
- **One compute list for a run.** Levels are only collected while the engine plans.
  At the end their calls are uploaded at once, and all dispatches are recorded
  into one list, with one barrier for each round (RDNA Performance Guide: batch
  barriers). A dispatch finds its calls through a push constant.
- **Kernels compile on another thread.** Godot allows making shaders and pipelines
  from any thread. The CPU runs a node until its kernel is ready.
- **The render thread.** Everything else on the `RenderingDevice` which draws has to be
  called there.

One shader crashed AMD's Vulkan driver (32.0.32031.5009) while it was compiled, on an
RX 7800 XT: `curve.to_curve` of references to circles, in the search for the row an element
belongs to. SPIR-V of another version, without names or with other bounds checks,
crashed as well. The search is written a little differently now and says why. The software
driver compiled both, so new kernels have to run on a real card too.

Left: timestamps, so levels only show their time on the CPU, and bringing values
back without waiting.

## Drawing surfaces

`SurfaceStage` draws what a graph makes. No mesh is stored: as in our own renderer,
compute passes find in each frame which pieces of a surface are seen and how fine each
has to be, and the vertex shader computes every point from the surface. The passes are
the ones of our renderer. What differs is how their result gets to a draw.

- **Godot draws an indirect MultiMesh.** A piece is one instance. All surfaces share one
  mesh with 15 grids of cells, from small to large, and a last compute pass
  (`cs_pieces`) sorts the pieces by the grid they need and writes the 15 draws. A
  vertex only says which cell of the piece it is a corner of.
- **A small reference is one instance** with all of its patches, at
  [one detail](./drawing.md#one-detail-per-reference) which the culling picks. Five draws are
  for those, one for each grid of steps, and `cs_pieces` puts the references behind the pieces:
  the same 32 bytes, with how many patches the reference has instead of which piece it is. How
  many cells each instance has is written into the draw, so one mesh of 4096 cells is
  enough for every shape. Shapes with more than that are looked at patch by patch.
  - The mesh is there nine times, one behind the other, with 1 to 16 cells in a row which
    share corners. A draw starts in the part which fits the longer side of a patch, so a
    blade of 8 steps has 18 corners instead of the 32 of cells on their own. It stays one
    mesh for all shapes, and Godot has no draw more for it.
  - Godot issues every draw of a mesh, also for no instances, and has no count which could
    leave them out as the RDNA Performance Guide advises. An empty one takes 0.4 µs with
    D3D12 and 0.1 with Vulkan on an RX 7800 XT, and many in a row let the GPU run dry: the
    shadows of the palace got slower by them, though they had fewer waves. So there are three
    meshes, without grids, with one and with all five. One is enough for whatever is flat, as
    grids are left out which only references too large on screen to be drawn as a whole would
    need. The 15 draws for pieces are still there for every surface, most of them empty.
  - What casts shadows picks its grid by how far away the camera is, as it does for pieces.
  - Steps can be any number here, not only powers of two: the vertices divide by them, as
    a float, and no patch next to them has other steps to fit. The CPU picks the up to
    five grids (`GridChoice::Spread`) which take the fewest cells for references spread evenly
    over the ground, so far ones, which are the most, count the most.
  - Three grids with powers of two, as our own renderer has them, made 2560×1440 of the
    meadow 52% more triangles than looking at each patch, because a reference which needs 5
    cells got 16. That cost more on the GPU than the compute passes saved while nothing
    moved (`benchmarks/godot.md`). With five grids of any steps it is 21% more, and faster than before also while nothing
    moves. Five grids
    with powers of two are no better than three, and eight of any steps only 3% better than
    five, for three more draws of every surface.
- **Surfaces and pieces are read from images.** A spatial shader can't bind a storage
  buffer. Words are in `rgba16uint` images, two to a texel, since Godot refuses to share
  images of 32 bit integers with its materials. The arena has such an image next to it,
  and only the values which are drawn and changed are copied over, on the device.
- **Material values are uniforms**, so dragging one does not compile anything.
  Shaders are shared by all surfaces of a type whose materials are built the same.
- **Two instances for each surface.** Godot draws an instance with the same vertices in
  the camera and in shadow maps, but what the camera does not see still throws
  shadows. So one is drawn by the camera only, with what it sees, and one only in shadow
  maps, with everything.
- **Shadows are as coarse as what the camera sees that far away.** Godot draws the same
  vertices into every split of the shadow of the sun, so their detail can't come from a
  shadow map. The passes have a second form for it (`prepass_around`, `cull_around`): the
  detail of a piece follows from how far the camera is from it, whichever way it looks,
  and nothing is beside the camera. In the meadow, the shadows take 1.7 ms like that, and
  20.7 ms if everything is as fine as its closest part has to be
  (`benchmarks/godot.md`).
- **References which are [places of a block](./drawing.md#places-of-a-block) stay that.** The
  passes of our renderer find which sections of the block are seen in which place, and which
  references stay of those. Then they differ:
  - A material can't bind one more buffer, and one more branch in `cs_pieces` crashed the
    driver of AMD before. So the view writes a place for each section which is seen into a
    table and an image of its own, laid out as those of
    [values which look alike](#graphs-in-scenes) are. Whatever comes after the
    culling takes them for such places and knows nothing of blocks: no shader of a surface
    has changed, and none is compiled for them.
  - There is only that one way, also for places which are in no other places: those are in a
    single one which changes nothing. The multiplication costs less than a second version of
    five passes would to compile.
  - A node with such a value is drawn on its own, as the places in the table are of its
    references.
  - There is a fixed room for what is seen, however many references there are: 393,216 for the
    camera, 196,608 for the shadows, of 88 bytes each, and 65,536 patches of close
    ones. With half as many for the camera, walls of bricks had holes a few houses away. The
    editor has room for a million, but a MultiMesh keeps 32 bytes for each, seen or not, for
    every material of every node.
  - On an RX 7800 XT forests take 5 to 33% less time and a city from inside a third less. From
    above the city takes 4% longer with Vulkan and 11% with D3D12, as more of its bricks are
    drawn than before and kept [in their wall](./drawing.md#far-references)
    (`benchmarks/godot.md`).
  - Lines have nothing which culls them, so their vertex shader puts both places of a reference
    together.
- **A step for all surfaces.** The passes of all surfaces run side by side in four compute
  lists, and three more for references on points or places of a block, so the barriers do not get
  more with the surfaces (RDNA Performance
  Guide: batch barriers). While neither the camera nor the surface changes, nothing is
  computed at all.
- **The light is the one of Godot's own materials**, which use Burley's diffuse light. A
  shader which does not ask for it gets Lambert's.

The shaders are WGSL, turned to GLSL by naga and then to Godot's language in
`draw/shader.rs`. That language lacks some of GLSL, so the text is changed where it
does: names it has taken are renamed, a shift of a signed by an unsigned number calls a
function, and a `switch` becomes a chain of `if`, as Godot ends a `case` at the first
`return` in it, also in a nested block. What the chain can't say is an error and
not drawn, never drawn wrong.

Limits:

- The smallest references are no [quads](./drawing.md#quads-for-the-smallest-references) here, but
  the coarsest of their grids.
- Lines scattered over a surface are not drawn, which is said as an error.
- One camera. Another viewport shows what the first one sees.
- At most 2^18 pieces of a surface with all its references, if those are no places of a block. A MultiMesh keeps 32 bytes for
  the transform of each, which are never read. In three
  dimensions it would be 48. That is faster for 500 spheres with Vulkan (0.02 ms), whose driver takes more
  registers for two, and slower for the meadow (0.09 ms).
- What is in no [bounds we know](./bounds.md) and only on the device reaches 1000 m to each
  side for Godot, which then does not cull it.
- What is drawn is in memory twice, in the arena and in its image.

## A budget for a frame

The project setting `oneiroi/drawing/frame_budget_ms` is how many milliseconds a frame may take,
16.6 for 60 frames a second and 0, the default, for as many as it needs. While frames
take longer, everything of ours is drawn up to twice as coarse. How it does that and why it is
about the whole frame is in [Drawing](./drawing.md#a-budget-for-the-time-of-a-frame).

- **A game can change it while it runs,** as from a menu: it is read in every frame.
- **The times are Godot's own timestamps,** which its device has read back a few frames later
  anyway. So nothing is read back for it and nothing waits. It goes from the first
  to the last of a frame, with our passes before the viewports, which the time Godot measures
  for a viewport leaves out.
- **Only two viewports have them,** the one with our camera and the window. What is drawn in others in between
  counts as well, what comes after the last does not.
- **While nothing moves our passes don't run,** but every change of the strain makes them run again.
  So their last time stays in the sum, or the detail would go up and down forever.
- **Shadows get coarser too,** unlike in our other hosts: here their detail follows from the camera's.
- **Not in the editor.** It only draws when something changes, and what somebody works on
  there should be as fine as it can.

On an RX 7800 XT the moving meadow takes 5.7 ms. It holds a budget of 4.9 ms with a third fewer
triangles, but not one of 3.4: twice as coarse takes 3.7. At 60 frames a second the card lowers its clock and the
frame takes 8.7 ms, and nothing gets coarser for it.

## Graphs in scenes

A file of our editor whose name ends with `.oni` is a resource of Godot, an
`OneiroiLibrary`. What is in it is the same as in the files every other host reads: Godot
only finds what loads a file by its ending, and `.json` is its own. A node
`OneiroiInstance` shows a graph of a library, or without a name the first which no
other graph uses.

- **Parameters are properties** of the node, `parameters/height`, so the inspector,
  animations, undo and scripts work with them as with everything else. What the node
  editor knows of an input is shown there too: its unit, its limits, its choices, and
  colors as colors. `oneiroi-document` says so, which is what every editor of ours is
  built on.
- **Only what was set is saved** in the scene, so everything else follows the graph when
  its file changes. A parameter which the graph does not have anymore stays in the scene,
  in case it comes back.
- **One runtime for everything shown.** Instances share an engine, a store and
  shaders. All changes until the next frame are run together. That is done before the
  frame and not while Godot draws it, as its editor draws only when something it
  knows of has changed. What the camera sees is found right before Godot draws, at
  `frame_pre_draw`.
- **What looks alike is drawn as one.** Surfaces of all nodes with the same type and
  materials which only differ in values, like a color, are one MultiMesh, whatever their
  shapes are, as entities are in Bevy
  (Design > Bevy > Many entities). A table says where each is and which surface it
  shows, the passes read it as a buffer and the vertex shader as an image. Moving nodes
  only writes the table. A draw group has room for as many pieces as one surface may have, and
  values of very different sizes are not put together, since each place has room for the
  largest.
- **Material values are gathered on the device.** A material of Godot reads no
  buffers, so a compute pass copies the values of each material into an image of the draw group,
  one behind the other: a pixel reads two texels for each, and nothing has to say where they
  are. It runs when a value changes, and nothing goes through the CPU.
- **Images are textures of the project**, by the path a texture node names, relative to
  `res://`. So they are imported, compressed, get mips and are packed into a game like all
  others, and follow when their file changes. Another thread loads them, and until then
  the material reads white. How an image is repeated and filtered, and whether it has colors
  or numbers, is part of the parameter in the shader.
- **Scattered references are made by the view**, as in all hosts
  (`scatter.wgsl`, which wgpu runs as well): the camera and the shadows each find the points
  worth drawing and write a row for every reference, which the next passes read like the rows a
  graph makes. The rows are written into an image too, for the vertex shader. Two more
  lists of passes run before the others, only while something is scattered. Each node is a
  draw of its own, since its points are found for where it is.
- **There is room for as many references as there can be points.** The recipe on the CPU says
  so (`DistributeRecipe::most_points`), up to 2^17 for the camera and 2^16 for the shadows.
  Where more are wanted, the device leaves out points of the finest tiers far away until
  they fit. It takes a few frames to find that, so the passes run for 24 frames after the
  last change, also in the editor, which else would not draw them.
- **Lines are drawn without any pass.** Curves and circles have no detail to choose, so the
  vertex shader (`draw_lines`) finds the element, its reference and its group among the values by
  the number of the instance, and a plain MultiMesh of 64 steps draws them. They are as thick as a pixel,
  take no light and throw no shadow, as in all hosts. Each value is a draw of its own: a
  line is what a graph shows while it is made, not what fills a scene.
- **A node which is alike to no other moves as an instance of Godot**, with the same
  shaders and a table which puts it where it is itself. So Godot knows how it moves, which
  its motion vectors need.
- **A graph which is broken** says so in the tree of the scene, and what was there before
  stays.

Limits:

- In the editor, only the first of its four 3D viewports has the right detail.
- Not with rendering on a separate thread, as everything on the device has to be called
  from the thread which draws. Not with the Compatibility renderer, which has no
  `RenderingDevice`. Both are said once as an error.
- Nodes which are drawn as one have no motion vectors of their own: with TAA or motion
  blur, those which move leave a trail. A shader of Godot can't say where a point was.
- Nodes whose materials read other images are not drawn as one, since Godot has no arrays of
  textures of different sizes.
- Materials are never [baked](./materials.md#baking), each pixel works out all of its material.
- Godot culls what is drawn as one as a whole. The passes cull every node on its own for the
  camera, but in the shadows of the sun each split gets all of them.
- References to which only the device knows how many patches each shape has are not drawn,
  which is said as an error. No node makes them.
- Only numbers, vectors, colors and lists of them can be set for an instance.

## Editing graphs

Picking a library, or a node which shows one, opens it in the dock "Oneiroi". It is below
the scene, so what a graph makes is seen in its place while it is edited. As every dock it
can be moved to the main screen or into a window. Picking a node does not bring the dock
to the front, only a library does.

- **The rules are those of our own editor.** What fits together, what linking to `+` does,
  how a pin is called, its color and what it says of itself are in `oneiroi-document`.
  The plugin only shows a `Document` with the `GraphEdit` of Godot. All pins have the same type
  there, and whether two go together is asked while a wire is pulled.
- **The scene is the preview.** Every edit goes into the library at once, and everything
  which shows it follows in the same frame, with the light it will have.
- **Undo is Godot's own.** An edit of the graph is a step in the history of the library, with
  the text of the file before and after it, about 12 KB for the largest graph of the
  meadow. The history of the `Document` is not used, so there is one order for all steps of the
  editor.
- **Values are in the inspector,** as properties of an object which stands for the node. So
  dragging, undo, reverting to the default and pickers are those of everything else in
  Godot, and units, limits and choices come from the node. The step of a value names the
  property. Taking back one in a graph which is not open opens it, as in our editor.
- **Curves are drawn in the inspector,** where an input takes one: a property which is a list of
  points, with an editor of its own. A drag is one edit a frame and one step to take back.
  Where its points are and what a click does is in `oneiroi-document` (`CurveInfo`), so it is
  the same as in our own editor. Reverting takes the curve away.
- **The inspector never asks the document.** It asks for every property a few times each second,
  also after another graph was opened. When it asked the editor, that opened
  the graph before again.
- **Only what changed is made again:** a node of the interface is kept as long as what it
  says is the same, and so are the wires.
- **Nodes are further apart than the file says,** 1.6 times, as the nodes of Godot are larger
  than those of our own editor, whose places are in the file. The first view shows all nodes,
  or the middle of them where that would be too small to read.
- **One node alone** is shown in the scene with the eye in its title. That is only in the
  editor: it is in no file, no step to take back, and a game never has it. The other
  hosts keep it in the file as `display`, which the plugin leaves as it is. It shows in
  instances of the open graph, not in those of graphs which use it.
- **The right mouse button** on a pin or a title opens a menu: name and description, order,
  making a parameter or an output of a pin. "Graph" above has the same for the whole graph.
- **A name the scene knows is followed.** Instances name their graph and its parameters.
  When either gets another name, those in the open scene get it in the same step, also with
  undo. Scenes which are not open do not: their instances say that the graph is missing, and
  keep the value of a parameter in case it comes back.
- **Copied nodes are text** in the clipboard: a small graph with the parameters it takes. So
  they go to other graphs, files and windows of Godot. A duplicate stays linked to what the
  original is, pasted nodes are only linked to each other.
- **What is seen of a graph from outside** is not worked out again while an edit does not
  change it. In a drag that was the largest part, about 3 ms for a frame, since it needs a
  document of its own.
- **The handles of a node are over the scene,** those of [Gizmos](gizmos.md), while the node is in the
  inspector. What is edited is what the inspector shows: picking a node with handles takes the
  selection of the scene away, so the arrows of Godot which move the instance are not
  among them, and picking the instance brings those back.
  - They are where the instance picked last has the shape, or else the first one which shows the
    graph, also if it is turned or stretched.
  - A parameter this instance sets is dragged in the instance, as a step of the scene.
    Everything else is dragged in the graph.
  - A drag is one step to take back, however long it takes. Escape or the right button takes it
    back while it lasts, without a step.
  - They are painted over all views of the scene, and dragged in any of them.
- **A click on what a graph shows picks its instance,** with shift added to what is picked. As
  with nodes of Godot, it is the group or the root of the scene it belongs to, and nothing if it
  is locked. A mesh of Godot in front of it wins. See [Clicking a surface](#clicking-a-surface).
- **Saving a scene saves the libraries** which were edited, unless undo brought back what is
  in the file.

`godot --editor --path check -- check-editor` does all this in the editor of Godot, also with
the mouse, and says what is wrong.

Not there yet: handles while a graph is open which only others use, as no instance shows
where it is.

| Idea | Why not |
|---|---|
| A step for each value with the whole text | A drag would write the graph twice for each frame, and Godot could not join the frames to one step as it does for a property |
| `emit_changed` of the property for each frame of drawing a curve | Godot only joins what comes within 0.8 seconds to one step: a drag which rests is several, two quick clicks are one |
| The `Curve` of Godot for drawn curves | It keeps tangents for each point and is always read as its own kind of cubic, which our interpolations are not |
| Showing one node through `display` in the file | Every look at a node would be a change to save, and a game would show what somebody looked at last |
| Renaming in all scenes of the project | It would load and write files nobody has open, and undo could not take that back |
| Handles as an `EditorNode3DGizmo` | Only points can be dragged there, no arrows, rings or squares. And they are only there while the instance is picked, which has the arrows of Godot at the same place |
| Dragging what an instance sets in the graph | Nothing would move, as the instance has its own value |
| The dock in the main screen from the start | It hides the scene, and then needs a preview of its own |
| A body or mesh for each instance, so that Godot finds it | It is a second geometry which has to be read back or worked out on the CPU, and be kept up with each edit |
| Types for pins in `GraphEdit` | They are pairs of numbers. Whether a link fits depends on what comes through the node here |

## Clicking a surface

Only the device knows where a surface is: patches with their steps, displaced and scattered.
So the device finds what is under the mouse too. For each draw group, nodes which are drawn as
one, a pass runs over the pieces which are drawn right now, works out their points with the
same functions as the vertex shader, and tests the triangles against the point which was
clicked. What is hit is what is seen: with the same detail, without back faces which are not
drawn, and with the same references.

Nothing else which is drawn is read back, and this needs a reason, as we have
[a rule against that](./gpu-work.md#readbacks):

- It is one word for each place, the depth of the closest hit. Which place it is and
  where that is in the world follow from it on the CPU.
- It happens once for a click in the editor. Without one nothing is dispatched, and games
  don't even compile the passes. The editor does that when a type is first seen, one for
  each frame, also if it draws nothing in it: at the first click it took 100 ms with Vulkan and 180 ms with D3D12, in a debug build
  with the meadow on an RX 7800 XT. A click takes 0.3 to 0.5 ms and its answer comes after 5 to 7 ms.
- Nothing waits for it. Godot copies the words within the frame and hands them over some
  frames later, and the selection changes then.

As the RDNA Performance Guide says, all draw groups are tested side by side with a single barrier
after the counts, and each size of pieces fills its own workgroups, so hardly any threads are empty.

The device hands its answer to an object of Godot. A closure of ours stayed with the device if
nothing was drawn anymore, and was freed when Godot quit, after our library: that crashed.

Two things only a real card showed, not Mesa's software driver:

- Where a patch ends in a point it has triangles whose corners are all the same. With what
  rounding leaves of their area they were hit anywhere on the screen, so an area has to be
  more than that.
- With D3D12 the place of a hit was wrong while it was read behind the corners. Read before
  them it is right. Both numbers it is made of were right each time, so this is most likely the compiler.

Limits:

- Lines are not found.
- Only what the first view of the scene draws is found, since the pieces are those of its camera.
- Dragging a box around instances does not pick them. That needs their bounds, which the device has.
- If a light or a camera of Godot is under the mouse, its icon wins, also if it is behind.

| Idea | Why not |
|---|---|
| The bounds of a node | A click next to a tree or through a fence would pick it |
| Testing patches on the CPU | It has neither the points of scattered references nor the detail which is drawn |
| A second picture with the node of each pixel | Everything is drawn once more for one pixel, and Godot has no pass of ours to draw it in |
| Reading the depth of the picture | It says where, but not which, and is not kept with every renderer |

## The values of a node

The button *Values* opens a table beside the graph: a row for each value of the picked node, with
the group it is in, and a column for each number of it. References have a second table with the shape
which is copied. Without a node it is what the whole graph makes. A graph is seen as the
instance has it which was picked last, like the handles.

The values are on the device, where nobody may [read them back](./gpu-work.md#readbacks). So they are worked
out once more, by the kernels of the CPU, on a thread of their own:

- Nothing waits. During a drag the table is behind for as long as the graph takes on one
  core, and paler until it has caught up. Of several edits only the last one runs.
- What did not change is kept from run to run, so an edit runs what depends on it.
- Without the table there is no thread and nothing is kept.
- Only the rows which are seen are drawn.

This is `Sheet` in `oneiroi-document` and knows nothing of Godot, so our own editor can have it too.

Limits:

- Numbers differ from those of the device in the last digits, see [below](#checking-it).
- The first 65536 rows can be looked at. How many there are is said.
- What a material makes for each pixel is in no table.
- A graph which has started to run is not stopped, also if the next edit is there already.

| Idea | Why not |
|---|---|
| Reading back from the device while the table is open | The proposal had it. It needs a rule broken for each frame of a drag, and memory of the size of the result to copy to |
| The probe which finds where handles are | It leaves out everything which takes long, so most nodes would have no values |
| A `Tree` of Godot, as the old plugin began | An item for each number, of which there are a million soon |
| A dock of its own | Below the scene it would hide the graph whose node is picked |

## Checking it

`oneiroi-godot/check` is a project which runs the examples of every kernel, the
fence, the palace and the meadow on a device of Godot and compares them with the
CPU. The pages of its store are small, so that values are in many of them and the
arena grows. CI runs it with Mesa's software driver.

```bash
cd oneiroi-godot
cargo build --features check
godot --path check --import
godot --path check -s check.gd
godot --path check -s draw.gd   # or some of it: -- "scattered spheres" fence
godot --path check -s instance.gd
godot --path check -s pick.gd
```

`draw.gd` draws a turned sphere with its shadow and compares the picture with the same
sphere as a mesh of Godot. This is how the wrong diffuse light was found. Spheres in several
colors and with an image are compared as well, and have to be drawn as one. Spheres which are
scattered have to be where the CPU finds the points, none may be missing, and
circles have to be on the pixels of lines of Godot. References to references are drawn once as places
of a block and once with a row each: nothing differs in the pictures of near ones and of lines, and
parts of the picture are equally bright where small ones are thinned out. Of a billion in places
of places, those below the camera are the picture of a grid of 4096. It also draws
the fence, the palace and the meadow. CI fails when Godot prints an error, since a shader it can't
compile does not stop it. `instance.gd` saves and loads a library and a scene, sets
parameters and changes the graph under a node. `pick.gd` asks for 576 points of a picture: something
has to be hit exactly where something is drawn, and on spheres it has to be the right one, where
a ray meets it. `shot.gd` saves a picture of a graph from anywhere.

From the same camera, the fence and the palace have the same outlines as in our editor:
of 19000 pixels of the palace, one lies outside. This was compared once by hand, with
`PICTURE` of the `frames` example.

Numbers may be 2e-4 apart, relative to their size. On an RX 7800 XT, `distribute.points`
of a swept surface is 1.5e-4 off with D3D12 and 1.4e-4 with Vulkan. With wgpu on Vulkan it is
the very same number as in Godot, so this is how the card rounds.

The software driver runs one dispatch after the other, so a missing barrier does
not show there. Where barriers go is tested with the plan, in `oneiroi_core::device`.

## Tried or rejected

| Idea | Why not |
|---|---|
| wgpu on the device of Godot | wgpu can't take over a device of DX12, which is the default of new projects on Windows. Judged from its code, not tried |
| wgpu on a device of its own | What is drawn would go through the CPU, or through memory shared between two devices, which Godot has no way for |
| Rewriting `pages[p].words[i]` in the finished text | The prototype did it. It breaks once the generator writes it another way |
| The calls in a uniform set for each dispatch | A binding of Godot is always a whole buffer, without an offset. Each dispatch would need a small buffer and a set of its own |
| A compute list for each level | Each one ends with a barrier over everything Godot tracks, and needs an upload of its calls first |
| A draw for every number of steps, 64 for each side | Every draw of an indirect MultiMesh is a surface of the mesh, which costs Godot time on the CPU also when it is empty. 15 sizes waste few triangles |
| Handing lines over as pieces, like surfaces | Four passes for each view and an image of the pieces, to choose what is always the same 64 steps |
| Always room for 2^17 scattered references | As simple as in our editor, but a surface needs about 200 bytes for each. The five things scattered in the meadow took 285 MB, and there are never more than 3400 flowers in it. With room for the points there can be, all of the meadow takes 222 MB instead of 428 |
| Asking the device how many references it made, to make room for those | Reading back, for what the recipe says beforehand |
| Writing the points of all pieces into a mesh | Fills memory with what the vertex shader computes from a few words |
| Shadows as fine as the closest part of a surface needs | One view without perspective around all of it, which needed no other passes. Fine for a sphere, but the palace had 16 times the triangles in shadow maps it has on screen, and the meadow took 23 ms |
| Shadows as exact as what is seen, half a pixel | It takes 47 % more triangles in the meadow and 0.7 to 0.9 ms (`benchmarks/godot.md`). At a pixel the shadow of a sphere on a flat floor has faint corners (0.44 % of the pixels differ from Godot's sphere, 0.34 % at half a pixel). The fence looks the same, in the palace 0.06 % of the pixels change. `SHADOW_ERROR` in `draw.rs` sets it |
| A table of where the values of each material start | As on wgpu, where a pixel reads them right where the graph left them. In Godot they have to be in an image anyway, and a pixel would read a third texel for each constant |
| Hiding what the camera does not see in the shadow maps too | Shadows of what is behind the camera would vanish |
| Two instances of Godot for each node | 500 spheres took 17 ms, and 1.2 ms as meshes of Godot: 7500 draws, and 5 ms on the CPU |
| The place of a node in the transform of its piece in the MultiMesh | A pass could write them there, but that is 48 bytes for each piece instead of 56 for each node. It would not help motion vectors either: which piece is at which index changes with the camera |
| Reading the place of a piece before its shape | The D3D12 driver of AMD then loads the words of the shape in groups of 5 instead of 8, and Depth and the shadow maps of the meadow take 10 % longer. Read last it is 4 %, which are the instructions for the place |
| A shader without the table for a node which is alone | It would save the meadow these 4 % and 5 % of Detail. But a second node which looks the same would need another shader, compiled while someone places it |
| Saving every parameter, also one which was not set | A default which changes in the graph would never reach a scene. Godot does this for properties it has no default of, so those which are not set are only shown and not saved |
| Room for all references which are kept as places | As others have it. A forest of 20 by 20 trees has 3.2 million references, and room for each takes about 100 bytes, for the camera and again for the shadows |
| Which section a piece is of, and its place found by the vertex shader | It would read three rows for each corner instead of two, from two images, and `cs_pieces` would need a third way to find a row |
| Libraries imported by Godot, like images | An import is a copy in a format of Godot, made for what is slow to read. Reading a graph is not, and the editor has to write the same file |
