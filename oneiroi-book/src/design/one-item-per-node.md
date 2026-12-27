# One item per node

A node that makes a shape makes one: one circle, one rectangle, one curve,
one surface. Many shapes come from three places that say so: **Instance on
Points** puts references to one shape onto points, running a graph **for each**
element of a list makes a different shape per element, and [**Join**](./joins.md)
puts shapes together. The batching
the GPU needs stays in the engine: it is no longer something an artist has
to think about.

## Why

Every value is stored as a flat array, so it was easy to write every kernel
over a list. Most shape nodes therefore took lists: Circle made a circle per
radius, Line a line per pair of points, and NURBS a curve per group of control
points. This had two costs:

- **Nobody asked for it.** A graph almost always wants one circle. The batches
  were there for the engine and the benchmarks.
- **A list of shapes was written two ways.** A circle fits in one element, so
  a list of circles was a plain list. A curve is a group of segments, so a list
  of curves was a list of groups. The pins showed `[●]` for one and `{●}`
  for the other, though both meant "some shapes".

## Elements, composite types and items

- An **element** is one entry of the array a value is stored in: a number, a
  vector, a circle, a frame, a segment, a patch.
- Some types are **composite** (`TypeInfo::composite`): an element is only a
  piece of an item. A curve is all of its segments, and a surface all of its
  patches.
- An **item** is what an artist counts:
  - for most types, an element;
  - for a composite type, a whole shape.

A port has a `Cardinality`, which says how its kernel sees the elements:

| `Cardinality`    | The kernel gets |
|-----------|-----------------|
| `One`     | a single element |
| `Many`    | a list of elements |
| `Grouped` | elements, plus the offsets where each group starts |

What that means to whoever links it is `Cardinality::items`:

| `Cardinality`    | Most types            | Composite types      |
|-----------|-----------------------|----------------------|
| `One`     | one item              | one shape            |
| `Many`    | a list                | one shape            |
| `Grouped` | a list of lists       | a list of shapes     |

Links are checked by items:
- One item goes anywhere.
- Only one item goes where one is wanted.
- A list of lists goes into a list as all of its elements.

The editor draws a pin by its items:
- `●` for one;
- `[●]` for a list, of numbers or of shapes alike;
- `{●}` only for a real list of lists.

## The rules

1. **A node that makes a shape makes one.**

   Its inputs that describe the shape take one item: a radius, a width, a
   curve. Inputs that are naturally lists stay lists, like the control
   points of one curve or the knots.

2. **A value node works on lists, and gives one item for one item.**

   - Numbers, Vectors, Math and Combine XYZ take lists and give a list,
     element by element, so a few heights for the rails are typed once.
   - Their outputs *follow* their inputs (`PortDecl::follows`): when every
     input they follow is one item, the output is one item. So Math of two
     single numbers can go into the radius of a Circle.

3. **Modifiers and conversions keep the count.**

   Translate Curve, To Curve and the conversion of points into poses make an
   item per item: one curve in gives one curve out, a list gives a list.

   So do Transform and Realize: a curve which was moved is still one curve, and
   can be swept.

4. **Many shapes are asked for.**

   - Reference on Points puts one shape (or a list of them) onto each point.
     Points are poses, and plain vectors become poses on their own (the new
     conversion **Points to Poses**), so a shape can go onto any vectors.
   - A graph used as a node can run for each element of an input. That makes
     a different shape per element.
   - Join makes one value of shapes from different nodes.

## What a link does on its own

A link says what the artist means, so it converts where there is only one way
to read it:

| Linked | Into | Becomes |
|---|---|---|
| Vectors | points | poses which are not turned |
| Poses | vectors | where the poses are |
| Vectors or poses | control points | control points of weight 1 |
| Circle, rectangle | a curve | its outline |
| References to a shape | a shape | the shapes, each in its place |
| References to a circle | a curve | the curve of each circle, four segments in its place |
| A number | a whole number | the nearest one, never below 0 |
| A whole number | a number | the same |
| A surface | a NURBS surface | see [Surfaces](./surfaces.md) |

- **A conversion is a node like any other**, found through the registry. It
  runs once for all links which need the same one. Those which only links use
  are not in the palette.
- **A node with several inputs of any type** may take each of them and still not
  all together, like Reference on Points with references on the points of a surface.
  Then one of the inputs is converted, the first for which that helps.
- **A number measured from a shape is no count.** Whole numbers say how many
  there are of something, which the CPU has to know. A number which comes from
  points or curves may only be known by the GPU, so it is an error at the pin
  instead of a wait. See [Work on the GPU](./gpu-work.md#readbacks).
- **A list still does not go into an input which takes one.** There are many ways
  to read that.

## Inputs without a link

Whether an input is optional follows from its default alone:
- **With a default** it takes that value.
- **`PortDefault::EMPTY`** is optional: the kernel gets no elements, and reads
  that as not given, like the scale of a Sweep.
- **`PortDefault::NONE`** is required, like the spine of a Sweep. Lowering
  reports the pin, and the editor shows its label in red.

A mask of the inputs which are given, for every call, was the alternative. The
length of an input already says the same.

## The nodes

| Node | Inputs | Output |
|---|---|---|
| Circle | `radius`: one | `circle`: one |
| Rectangle | `width`, `height`, `corner_radius`: one each | `rectangle`: one |
| Polyline | `points`: a list; `closed`: one | `curve`: one |
| NURBS Curve | `points`, `knots`: a list each | `segments`: one curve |
| Sample Curve | `segments`: one curve; `count`, `spacing`: one each; `t`: a list | `frames`: a list |
| Sweep | `spine`, `profile`, `scale`: one each; `ends`: one | `surface`: one |
| Translate Curve | `segments`: a curve or a list of them; `offset`: one | as many as came in |
| To Curve | `shape`: a shape or a list | as many curves |
| Points to Frames | `points`: a list | a frame per point |
| Mesh | `surface`: one or a list | one mesh |
| Reference on Points | `points`: a list; `shape`: one or a list | the references |
| Numbers, Vectors, Math, Combine XYZ | lists | a list, one item for one item |

## The batches

The engine still runs one kernel over many shapes where it knows there are many.
Each single node with a GPU kernel has a **batched form**, hidden from the
palette:
- `curve.nurbs.batch`
- `curve.sample.batch`
- `curve.sweep.batch`, a variant for each profile

Both forms share their CPU and GPU kernels:
- **CPU:** an input without offsets reads as a single group of everything.
- **GPU:** the shader generator now writes the group functions
  (`in_x_groups`, `in_x_start`, `in_x_end`, `in_x_group_of`) for every input,
  and an input without offsets is that same single group.
- **Outputs:** an output without offsets ignores `Outputs::set_groups`.

So the single form is the batched one run on one shape, and its results are the
same.

The benchmarks run the batches, since they measure hundreds of curves in one
call. A graph uses the single forms.

## The fence

The fence shows the rules:
- **Rails:** one rail is a polyline as long as the fence, swept once and placed at
  three heights.
- **Posts and caps:** one post and one pointed cap, each placed at both ends.
- **Pickets:** made once and placed along the fence, as before.

Each rail and post is now swept once and only placed, so an edit of the length
runs fewer nodes than before.

## What changed for graphs

- A list linked to an input that takes one item is an error now. Before, such
  an input took the list.
- Saved graphs which typed a list into such an input need one value per node
  instead. To get several shapes, link a list of points into Reference on Points.
- The single nodes counted their version up, so no result of the old ones is
  mistaken for theirs.

## Tried or rejected

| Idea | Why not |
|---|---|
| Rounding numbers to a count on the GPU | The count sets the length of what is made, so every edit would wait for a readback |
| Taking the first of a list where one is wanted | It hides what is wrong, and which one is first is seldom what was meant |
| A Realize node wherever a placed shape is scattered over | Nothing else fits there, so there was nothing to choose |
| Leaving out the segments of placed circles without a radius | How many segments there are must not depend on a value only the GPU may have |

## Next

1. **Batch for-each.** Running a graph for each element still runs it once per
   element. When its body is single nodes which have batched forms, it can be
   lowered to one call of the batches over all elements instead. The each-curve
   benchmark measures this.
2. **Show flattening.** Draw a list of lists going into a list differently on
   the link, and offer an explicit Flatten node.

## Curves drawn at an input

The algorithm: [Monotone curve through points](../algorithms/curves.md#monotone-curve-through-points).

The scale of a sweep is a curve whose `x` is how far along the spine and whose
`y` is how big the profile is there.

**Curve 2D** draws such a curve:
- **Points:** you drag the points in a small editor, click to add one and right
  click to take one out. They are taken from left to right.
- **Interpolation:** how it gets from point to point.
  - `smooth` goes through every point without overshooting between two of
    them (the slopes of Fritsch and Carlson).
  - `linear` goes straight.
  - `nurbs` is pulled by the points as the control points of a NURBS curve.
- **Result:** one NURBS curve like any other, so it fits wherever a curve goes.

A curve can also be drawn **right at an input** which takes one, without a
node in the graph:
- **Graph:** such an input holds an *inline node* (`Input::Inline`), a node
  only it sees, with values for the inputs of that node.
- **Lowering:** the inline node is built like any other node, and its first
  output goes into the input. A curve drawn inline and the same Curve 2D node
  linked give the same result, under the same key.
- **Editor:** the inspector shows the curve editor wherever a curve is drawn,
  and a "draw a curve" button on a free input which takes one.
- **Fence:** the pointed scales of the spears and the caps are drawn this way.
