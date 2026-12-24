# Gizmos

A gizmo is what the editor draws of a selected node in the viewport, to drag
instead of typing numbers:
- the control points of a NURBS curve, joined as its control polygon;
- the points of a polyline;
- the radius of a circle;
- the corner of a rectangle;
- the offset of Translate Curve;
- where Transform puts a shape: moved, turned and scaled;
- the ends of an arc, and of a line of points;
- the corner of a grid of points, which spaces them;
- typed-in vectors.

A drag changes the node's inputs, the same way typing into the inspector does,
and the preview follows.

## Where it lives

Only an editor needs gizmos, so none of them is in `oneiroi-core`. The engine
and every host which only runs graphs, like Godot, Bevy or C++, compile
nothing of them.

| Crate | What it has |
|---|---|
| `oneiroi-meta` | The plain data of a gizmo, `meta::gizmo`: `Handle`, `Guide`, `Constraint`, `Shape`, `Move`, `Edit`, `GizmoInputs`, and `GizmoMeta`, which is two function pointers per node. It depends on nothing, like the rest of meta. |
| `oneiroi-nodes`, feature `meta` | The `Handled` trait over `DataType`, and the gizmo of each node, registered into the `MetaRegistry` next to its documentation. |
| `oneiroi-editor` | A canvas over the preview which draws gizmos with the preview's camera and turns drags into inputs. |

The functions work on the words of values, so meta needs no engine types.
Behind them, each node uses typed values: it reads its inputs as `Vec3`,
`ControlPoint` and so on, and writes them back as words.

## Declaring a gizmo

A value somewhere in space is `Handled`: it has a position, and a drag moves it
and keeps everything else:
- `Vec3` is the point it is.
- A `ControlPoint` moves its position and keeps its weight.
- A `Vec2` stays in the plane of `x` and `y`.

A node's gizmo is a `GizmoMeta`:
- **`show`** turns the inputs into handles and guides.
  - **Handles** are what can be dragged: each stands for an element of an
    input, and has a constraint.
  - **Guides** are drawn but not dragged, like a control polygon or the circle
    of a radius.
- **`drag`** turns "this handle, dragged to this point" into edits of the
  inputs.

Most gizmos are the points of one input, which `points::<T: Handled>` and
`moved::<T>` cover. The rest are a few lines each.

Constraints:
- **`Free`** moves in the plane through the handle that faces the camera. With
  Shift held, it moves along the world axis it is dragged along most.
- **`Axis(direction)`** moves along that line, like the radius of a circle
  along `x`.
- **`Plane(normal)`** moves in that plane, like the corner of a rectangle or a
  point of a Curve 2D.
- **`Turn`** goes around a line and sets an angle in degrees, like the end of an
  arc.
- **`Grow`** multiplies a number by how far it is pulled away, like the scale of
  Transform.

A handle which turns or grows is not dragged to a point but to a number, and says
itself which number of its input that is. So `drag` of a node is only about
points, and whole turns are not lost: an arc can end at 460°.

## Moving, turning and scaling

Transform shows all of it at once, as large on the screen however far away it is:

| Handle | Dragged |
|---|---|
| Dot in the middle | moves freely |
| Three arrows | move along an axis |
| Three squares | move in the plane of two axes |
| Three rings | turn |
| Circle around all of them | scales |

- **A ring turns one angle.** The rotation is three angles, applied one after the
  other, so each ring is around the axis its angle is around by then. A drag
  changes a single number of the input, which can be typed in or linked again, and
  can go past 360°.
  - The price is what comes with three angles: with `y` at 90°, the rings of `x`
    and `z` are the same.
- **A ring seen from its side** can not be followed around its middle, so the drag
  counts along the screen there.
- **What is not there to grab:** an arrow which points at the viewer and a square
  seen from its side are left out, and only the half of a ring in front is drawn.
- **The colors** are red, green and blue for `x`, `y` and `z`. While one handle is
  dragged, the others are out of the way.

## What helps to hit a number

- **The value is at the cursor**, over a handle and while it is dragged: the name of
  the input, its numbers and their unit.
- **Control snaps**: angles to 15°, scale to 0.1, and places to a round step (1, 2
  or 5 times a power of ten) which is at least 12 pixels wide, so zooming in snaps
  finer. It is the value which is round, not the distance dragged.
- **Without control**, a drag leaves out digits nobody can see: places are rounded to
  the power of ten below a tenth of a pixel, angles to 0.1°.
- **Escape or the right button** takes a drag back while it lasts.

| Tried or considered | Why not |
|---|---|
| Rings around the axes of the world, turned back into three angles | One drag changes all three numbers, and they jump from 180° to -180° |
| A step to snap to in the settings | One size does not fit a screw and a house, the zoom already says how fine the work is |
| Modes to move, turn or scale, switched by a key | Nothing says they are there; all of it fits around one point |
| Redrawing the overlay whenever the mouse moves | The whole window is drawn again for it. Now only over a handle |

## In the editor

- **What a gizmo sees:** the document gives it only the inputs of the selected
  node that are typed in or at their default. A linked input depends on
  another node, so the gizmo leaves it out.
- **A drag:**
  - The edits become values of the inputs through the same setters as the
    inspector.
  - Dragging a handle to where it already is changes nothing.
- **The overlay:**
  - It is an iced canvas stacked on the preview. The preview hands it the
    camera it drew with, through the session.
  - It projects handles and guides on the CPU, and casts a ray from the camera
    through the cursor to find where a dragged handle goes.
  - It takes only the left button on a handle, and the right one or Escape while
    dragging, so orbiting and zooming still go to the preview.
  - Handles are drawn on top of everything, which is what editing wants.

## Limits, and what is next

- **Space:** handles are drawn in the node's own space. Where its result is put
  elsewhere, as in the pickets of the fence, they are drawn where they would
  be before that.
  - **Next:** follow the transforms of instances from the selected node to what
    is shown.
- **Linked inputs** are not shown.
  - **Next:**
    - show what they evaluate to, read-only;
    - drag the value node they come from;
    - draw outputs too, like the frames of Sample Curve as small axes.
