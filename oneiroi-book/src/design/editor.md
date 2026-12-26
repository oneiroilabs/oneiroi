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

The preview renderer is ours, in `oneiroi-render`: a sun, a sky, one shadow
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
- **What the editor has and the plugin does not:** a shadow map
  which is kept, colours by detail and times of passes.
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

- The viewport is on the left with the list of graphs below it, the graph in the
  middle, the inspector on the right. Panes can be moved, and popped out into windows of their own by a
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

## Fields

- **A node says what the numbers of its inputs are:** a length, an angle, a fraction,
  a count, a color. That one word gives the unit, the limits and how fast dragging
  goes, so all radii behave the same. It is part of the descriptions for people, and
  nothing which runs knows of it. A parameter is whatever the input is that it is
  linked to, through any number of graphs.
- **A number is dragged to change it and clicked to type into it.** Shift goes slower,
  control faster. Lengths change by a hundredth of their own size for each pixel, so a
  wall and a screw can both be dragged. A fraction shows where it is by a line.
- **What is typed or dragged stops at the limits, what is linked does not.** Limits
  are only where a number beyond them has no meaning, like a negative radius. A graph
  which calculates its numbers knows what it does.
- **The button to reset an input is only there where something is set,** so a glance
  tells what was changed.
- **A color is picked as a screen shows it and kept as light adds up.** Half the light
  does not look half as bright, so a picker on the numbers of the graph would be
  almost black for half of its height. The text beside it is what image editors use.
- The picker keeps the hue while a color is grey or black, which the graph can not.
  What gives off light has a strength beside its color, so one can change without the
  other.
- The inputs of a node with many of them are under headings which fold. A folded one
  stays folded in every node which has it. The pins keep their order.
- Of a list of more than twelve elements only the rows on the screen are made, like in
  the list of graphs, and it scrolls by itself.

## Undo

A step keeps the graph as it was before the edit, whole, and undo swaps it with
the one of now. A graph is small: the largest one of the meadow has 55 nodes, takes
about 25 µs to copy and 4 µs to compare, and is 12 KB as a file. The last 256 steps
are kept. The steps are in `oneiroi-graph`, without anything of the interface, so
other hosts can have them too.

- **No edit can be forgotten.** The editor starts a step around every message, and
  the document copies the graph at the one place where a graph can be changed.
  An edit which changed nothing is no step, and does not drop what can be made
  again.
- **A drag is one step.** Edits of the same thing, a handle or a component of an
  input, add to the last step and copy nothing, so only the first frame of a drag
  pays for it. Moving a link from one pin to another is one step as well.
- **A step ends where the next press begins,** not where the button is let go,
  because the last change of a drag can arrive after that. The whole window says so
  before what is pressed gets the press.
- **A step opens the graph it was made in,** so what changes can be seen. A step of
  the light, which is the same for all graphs, stays where one is.
- **Fields have their own undo** while they are typed into. Once a field is left, all
  that was typed in it is one step.

Which nodes are selected and where one looks at a graph are not steps. Opening a file
starts with none.

## Graphs

Every graph of the file is in one list, which is always there: a real scene has
dozens, and a menu in the toolbar shows neither how they belong together nor what
nobody uses. The buttons of a graph appear under the cursor, so a row stays one
line.

- **A new name goes everywhere.** A node which is a graph finds it by its name, so
  renaming changes every graph which uses it, in one step to take back. The programs
  do not depend on the name, so nothing runs again.
- **So does another name for a parameter or an output:** the links to it in graphs which use
  this one stay.
- **A graph which is used can not be deleted.** The row says who uses it, and leads
  there. Taking it out would leave broken nodes in graphs nobody looks at.
  Deleting asks nothing, because it can be taken back.
- **A reference is used by nobody.** It is opened, to change it at once. The reference to
  `tree 2` is `tree 3`.
- The document keeps who uses what until an edit changes how nodes are shown, so
  dragging a value does not search through all graphs.
- **Only the rows on the screen are made.** With 530 graphs, making all of them took
  3.4 ms of every frame in a debug build, and 0.2 ms like this.

## Files

- A file holds a whole library: every graph and the light around the scene. The
  light is never part of a graph, so changing it runs no node.
- An image under the folder of the file is stored with a relative path, so that a
  project can be moved. **Save as** in another folder names all images from
  there, in the steps of undo as well. The images themselves are not copied.
- **Unsaved work is marked, and nothing replaces it unasked.** The mark goes away
  when the steps since saving are taken back: every step has a number, and what is
  saved is one of them. Comparing the graphs would find a value typed back to what
  it was as well, but would cost time on every frame.
- The question is in our own window. The dialogs for messages of the system
  need a program on Linux which is often missing.
- **A reference to unsaved work** is written ten seconds after an edit, on another
  thread, into a folder of the user and never next to the file. The editor holds a
  lock beside it while it runs. The next start offers every reference whose lock nobody
  holds, so several editors at once do not take each other for crashed.
- The scripted run which measures the editor asks nothing and leaves nothing
  behind.
- Reading files never holds up the interface. If several are picked in a row,
  the last one wins.
- Files are picked in the dialog of the system.

## The monitor

- It shows what a frame **takes**, not the time since the last one: the editor
  only draws when something happens.
- Measuring is a switch at run time, `Metrics`, and is off while the monitor is
  hidden. Timings of the GPU arrive some frames later and nothing waits for them.
- With a *Frame rate* picked it shows how much coarser than usual the preview draws, see
  [Drawing](./drawing.md#a-budget-for-the-time-of-a-frame).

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
| More storage buffers in the fork, for materials on references | The buffers of the shape were not needed in fragment shaders, so it fits the limit |
| Undo by the reverse of every edit | Every new edit needs its reverse, and a wrong one damages the graph. Whole graphs are small enough |
| Undo inside each method of the document | Each new method could forget it, and one gesture can call several |
| Saving into the file by itself | An artist who only tries something out would lose what was there. The copy is for crashes |
| The number of a process to tell whether its editor still runs | Numbers are given out again, so a reference could stay hidden or be offered while its editor runs |
| Names for people beside a fixed number for each graph | Renaming would touch one graph only, but a file could not be read or merged by hand, and hosts ask for graphs by name |
| Undoing a new name by the reverse one | A broken node which already asked for a graph of that name would be renamed back along with the others |
| A range and a step for each input | Over a hundred inputs, each with numbers someone has to pick, and no two radii alike |
| A picker in a window of its own over the others | It covers the preview, where one looks while picking |
| A slider for numbers without limits | Its ends are a guess, and it is too coarse at one end and too fine at the other |
| A pause in time as the end of a step | A slow drag would be cut in two, and two quick clicks would be one |
