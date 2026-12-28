# Terminology

Each term means one thing, and each thing has one term, in the code, in the book
and in what artists read.

## Rules

- **A new term is approved before it is used,** in code, in the book or in the
  interface.
- **Every proposal has a section *Terminology*.** It defines each term it adds or
  changes in one sentence, and says which existing terms are closest and why
  they do not fit. A proposal without new terms says so.
- **The pull request which brings a term adds it here.** One which drops a term
  takes it out.
- **An existing term is used before a new one is made up.**
- **Terms are general.** They never name the example something was tried with.
- **Words of graphics APIs keep their meaning there:** pass, dispatch,
  workgroup, bind group, pipeline, barrier. Where one of them has a word of
  ours in it, it is always written in full.
- **Node ids and the names of ports in saved graphs stay** when a term changes.
  Labels follow the term.

## What artists see

| Term | Means |
|---|---|
| Graph | Nodes and the links between them, which make values out of parameters |
| Node | Takes inputs and gives outputs, like Circle or Sweep |
| Input, output | What a node takes, and what it gives |
| Pin | An input or an output of a node on the screen |
| Heading | A title over some inputs of a node, which folds them |
| Link | Hands an output to an input |
| Parameter | An input of a whole graph, which can be set from outside |
| Library | All graphs of a file, with the light around them |
| Kind | What people see a type as: Number, Vector, Points, Curve, Surface, Material or Image |
| Pose | A position and the way it is turned |
| Bounds | The box a value is in, which may be larger than the value but never smaller |
| Shape | A curve or a surface |
| Item | What an artist counts: one number, one curve, one surface |
| Join | Several values as one, in their order |
| Reference | A shape put somewhere, which stands for the shape instead of duplicating it |
| Copy | A duplicate with elements of its own, as Realize makes them |
| Realize | Turn references into copies |
| Conversion | A node which a link puts in on its own, where there is only one way to read it |
| Profile | The curve a sweep moves along another one |
| Spine | The curve a sweep follows |
| Gizmo | What is drawn of a selected node in the viewport to change its inputs |
| Handle | What of a gizmo can be dragged |
| Handle shape | How a handle looks: a dot, an arrow, a ring |
| Guide | What of a gizmo is only shown, like a control polygon |

## Graphs and running them

| Term | Means |
|---|---|
| Host | An application which uses Oneiroi: the editor, or a game made with Bevy or Godot |
| Document | The open library and all that can be done to it, without any interface |
| Node info, pin info, curve info | What an editor shows of a node, a pin or a curve |
| Lowering | Turning a graph into a program: types are chosen, conversions put in |
| Program | A lowered graph, ready to run |
| Instance | One use of a program, with parameter values of its own |
| Constants | What of a program depends on no parameter |
| Fold | Work out the constants of a program once, and keep only the results |
| Kernel | The code which does the work of a node, for the CPU or the GPU |
| Stage | A result in between of a kernel, made by a pass of its own |
| Call | One run of a kernel, with its inputs |
| Batch | Calls of one node which run together |
| Level | What can run at the same time, as nothing in it reads the rest |
| Round | Dispatches of a level which may run at the same time |
| Plan | Find which calls are missing, and in which order they run |
| Work list | All that is planned between two joins |
| Store | Where all values are kept, in pages |
| Page | A buffer of 32-bit words which holds many values |
| Location | The page, start and length of a value in the store |
| Key | Says how a value was made. Two values with the same key are the same |
| Eviction | Taking values out of the store which nobody holds |
| Readback | Bringing a value from the GPU to the CPU |
| Chunk | A share of work for a thread |
| Cost model | Says how long work takes, to pick the cheaper of several ways |
| Processor | The CPU or the GPU, as what runs a call |
| Processor choice | Whether a call runs on the cheaper processor or always on the GPU |

## Values and types

| Term | Means |
|---|---|
| Type | How a value is stored. There are many more types than kinds |
| Element | One entry of the array a value is stored in |
| Group | The elements which make up one item, like the segments of one curve |
| Composite type | A type whose elements are not whole items, like the segments of a curve |
| Cardinality | Whether a port takes one element, many, or many groups |
| Port | An input or an output as a node declares it, with a type and a cardinality |
| Trait | Types which can stand in for each other at a port |
| Generic node | A node with a trait at a port |
| Variant | A generic node for certain types |
| Slice | What some inputs of a join have in the joined value |
| Shard | One of several cuts of a value which is too large to bind at once |
| Member | A value of a join or an output which is drawn on its own, as it has another type or is made of references |
| Patch | A region of a surface with its own `u` and `v` from 0 to 1 |
| Segment | A stretch of a curve with its own `u` from 0 to 1 |
| Segment run | 16 segments of a curve in a row, joined into one turn and one length |
| Turn | How far the pose is rotated around the curve on the way along a segment, or along several |
| Surface UV | Where a point is on its patch, from 0 to 1 |
| UV in meters | Where a point is along the surface, in meters |

## References

| Term | Means |
|---|---|
| Prototype | The shape a reference stands for |
| Row | Where one reference goes, and which group of the prototype it shows |
| Block | Rows which are put in several places together |
| Place | Where a block, or a whole value, is put |
| Outer place | A place which other places are in |
| Merge | Store outer places and the places in them as one list |
| Section | Up to 2048 rows of a block which follow each other |
| Unit | A section in one place |
| Cluster | 64 rows or 64 units which follow each other, with a sphere around them |
| Packet | Up to 64 references which one workgroup culls |
| Distribute | Say how points are spread over a shape, without making them |
| Scattered | References on distributed points, made by each view for itself |
| Cell | The area of a shape which holds at most one distributed point |
| Tier | How coarse a cell is |

## Drawing

| Term | Means |
|---|---|
| Frame | One picture, and the time it takes |
| View | One value, or several which are drawn together, as one camera or shadow map sees it: what is visible of it and how fine |
| Draw group | Entities or nodes of a host which are drawn together, in one view for each camera |
| Likeness | What values must have in common to be in one draw group |
| Preview renderer | `oneiroi-render`: our sun, sky, shadow map and tonemapper |
| Detail | How finely something is drawn. The code shortens it to `Lod` |
| Detail level | How often the steps of a grid are doubled along one side: 3 is 8 steps |
| Draw batch | Slices with the same pipeline and images, which take one draw together |
| Step | One division of a patch when it is drawn |
| Piece | What a patch is cut into, to be drawn |
| Bucket | Pieces with the same number of steps |
| Look | The pass which finds how many steps each piece needs |
| Grid | The steps along and across, the same for all patches of a small reference |
| Quad | A flat rectangle which is drawn for a reference of a few pixels |
| Culling | Leaving out what can not be seen |
| Occlusion culling | Leaving out what is hidden behind something else |
| Depth mips | Mips of the depth buffer, in which each texel has the farthest depth of those it stands for |
| Thinning out | Drawing fewer references where they are small, each larger, so that they cover as much |
| Room | Space on the GPU for a fixed number of things |
| Frame budget | The time a host allows for a frame |
| Strain | How much coarser things are drawn to keep to the frame budget |
| Coarseness | How much coarser a host wants everything on its screen |

## Materials

| Term | Means |
|---|---|
| Material | How a surface looks at every pixel |
| Value per pixel | A number or vector which only exists in the shader of a material |
| Material value | A value a material reads, the same for all pixels |
| Own material values | Material values and images which differ within a draw group |
| Rest position | Where a point was on its shape when the material was set |
| Part | Which face or cap of its shape a pixel is on |
| Bake | Draw a material into images once, to read those afterwards |
| Live | Not baked |
| Light | The code which lights a material, ours or that of a host |
