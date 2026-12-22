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

## Tried or rejected

| Idea | Why not |
|---|---|
| A file browser of our own | It would lack the drives, favourites and thumbnails of the system |
| A cargo feature to leave out measuring | It splits builds and tests in two, for one branch per level and pass |
| Listening to the mouse all the time, to drag windows | Every move would build the whole interface again. It listens only during a drag |
| More storage buffers in the fork, for materials on copies | The buffers of the shape were not needed in fragment shaders, so it fits the limit |
