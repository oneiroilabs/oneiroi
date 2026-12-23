# Editor

The editor keeps up with a drag at the rate of the display. Most of the decisions
here follow from that.

## Drags

- **An edit lowers only the open graph.** The others are lowered when they are
  opened or used.
- **What an edit can not change is kept:** the views of nodes and the palette
  stay until a link, a note or a graph changes. In `Document`, edits go through
  `graph_mut`, which forgets them, or through `graph_for_value`, if only a value
  changes.
- **Once per frame:** a drag of a gizmo or a drawn curve is an edit right before
  a frame is drawn, not for every event of the mouse.
- **Tooltips** are made when they are shown, and not for every socket in every
  frame.

An edit in a gizmo drag of the palace went from about 2.8 to 0.3 ms.

## The preview

- It draws the newest scene of which all is known. Until then the scene before
  stays, with its own materials. During a drag one scene at a time is on its
  way, so the preview follows a few frames behind and never stands still.
- The camera belongs to the session and not to the widget. It survives a move
  into another window.

- It is drawn again whenever a shader is compiled, which wakes the editor.
  Before, the first start kept showing surfaces without their material until the
  mouse moved. Drawing on until all are compiled would keep the GPU busy for up
  to minutes on DX12.

### Why it has a renderer of its own

The look of the preview is ours, in `oneiroi-render`: a sun, a sky, one shadow
map and a tonemapper. We tried [Bevy](./bevy.md) in its place, inside a widget of
iced, and it works: on the device of iced, without a copy over the CPU, and with
the handles of our [gizmos](./gizmos.md) on top, since those only need the matrix
of the camera. We keep our own because:

- **It replaces little.** `oneiroi-render` has 2,900 lines. The 14,000 of
  `oneiroi-wgpu`, for detail, culling and materials, draw in Bevy as well.
- **Frame time:** a frame of Bevy with a single sphere takes 1.1 ms of CPU
  (RX 7800 XT, `benchmarks/entities.md`), on top of what iced takes.
- **Start time:** Bevy compiles all of its pipelines again at every start. The
  editor keeps its own on disk where the backend can.
- **What the editor has and the plugin does not:** baked materials, a shadow map
  which is kept, colours by detail, a budget of triangles and times of passes.
- **Dependencies:** 504 crates instead of 313, and a breaking release of Bevy
  every three to five months, which could hold up the editor too.

In return the look of the editor **stops growing**. Lamps, fog, ambient occlusion
and the like only go into the Bevy plugin. To see a graph in that light, run its
example `graph`: it follows the file whenever the editor saves it.

Should Bevy ever go into a widget, this is what it took: `RenderCreation::manual`
with the device of iced, a `ManualTextureView` as the target, no winit plugin and
no pipelined rendering, and `App::update` while the widget prepares. The fork of
iced has to allow a fourth bind group, and more storage textures than by default
for SSAO and generated environment maps.

## Panes, tabs and windows

- The viewport is on the left, the graph in the middle, the inspector on the
  right. Panes can be moved, and popped out into windows of their own by a
  button or by dragging.
- A pane docks **where it was before**, not where it is dropped.
- Each open graph is a tab with its own camera and selection.
- **Keys go to the graph only after a click into it.** The node graph reacts to
  every key press, so Delete in a text field would delete nodes otherwise.
- Wayland does not let a program place its windows. There, only the buttons dock
  a pane.

## How it looks

- **Colours, sizes, spacing and the parts panels are made of** come from `style.rs`
  of the editor. A panel says what something is, like a button which is on, and not
  how it looks. Before, every panel had its own sizes, in six steps for text alone.
- **Dense by default:** three sizes of text and small controls, so that the
  inspector shows many inputs at once.
- **One accent.** Only what is on, picked or open is filled with it, like the detail
  the preview is drawn with. Before, every button had it, and what was on looked
  disabled.
- **Grey around the preview,** so that the interface does not change how its colours
  are seen. The colours of pins say what they carry, and are in `look.rs`.

## Files

- An image under the folder of `graph.json` is stored with a relative path, so
  that a project can be moved.
- The light around the scene is saved in `graph.json`, beside the graphs. It is
  never part of a graph, so changing it runs no node.
- Reading files never holds up the interface. If several are picked in a row,
  the last one wins.
- Files are picked in the dialog of the system.

## The monitor

- It shows what a frame **takes**, not the time since the last one: the editor
  only draws when something happens.
- Measuring is a switch at run time, `Metrics`, and is off while the monitor is
  hidden. Timings of the GPU arrive some frames later and nothing waits for them.

## The fork of iced

It stays as small as possible. What
can be solved in this repository without losing anything is solved here.

It follows the master of iced, as the last release still has an old version of
wgpu. On top there are only changes to the device iced makes: it asks for mesh
shaders, binding arrays, subgroups, timestamps and a cache of pipelines where the
adapter has them, and lets the environment choose (`ICED_WGPU_EXTRAS`,
`WGPU_VALIDATION`). The node graph is a fork as well, so an update of iced needs
one of it. Update both often: after four months of waiting, 466 commits had to be
followed at once, among them a new layout and new types of most widgets.

### Why not icedcn

[icedcn](https://github.com/airstrike/icedcn) has widgets for iced in one
consistent look. We tried its fields in the inspector, and they work. We write a
small module of styles ourselves instead, because:

- **It decides on the fork.** It needs the iced of its author, which is on another
  version of wgpu than Bevy and has other changes to text and gradients. Our
  changes would have to be moved with every update of it.
- **It is made for apps with room.** The inspector shows as many inputs as it
  can, so we would override most of its sizes.
- **What we miss is not in it:** fields of numbers to drag, handles in the
  preview, undo and handling of files.

The nightly toolchain is not a reason: without its default features it builds on
stable. As both use the same types of widgets, it can still be added later.

## Tried or rejected

| Idea | Why not |
|---|---|
| Bevy as the renderer of the preview | It works, but costs more than the little it replaces, see [above](#why-it-has-a-renderer-of-its-own) |
| icedcn for the look of the interface | It needs another fork of iced, and lacks what we need most, see [above](#why-not-icedcn) |
| The transform gizmo of Bevy | It needs a window of Bevy, and moves entities instead of the inputs of a node |
| A file browser of our own | It would lack the drives, favourites and thumbnails of the system |
| A cargo feature to leave out measuring | It splits builds and tests in two, for one branch per level and pass |
| Listening to the mouse all the time, to drag windows | Every move would build the whole interface again. It listens only during a drag |
| More storage buffers in the fork, for materials on copies | The buffers of the shape were not needed in fragment shaders, so it fits the limit |
