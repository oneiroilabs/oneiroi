# Running graphs

How the engine finds what has to run, where it runs and what it keeps. The reasons are in
[Scenes](../design/scenes.md), [Work on the GPU](../design/gpu-work.md) and [Choosing the
cheaper way](../design/cost.md).

## Keys of results

Tells whether two values are the same before either is made.

1. **A leaf**, like a parameter or a constant, has the hash of its type and its words as
   key.
2. **A result** has the hash of the node, its version, which output it is, and the keys of
   all inputs in their order.
3. Two values with the same key are taken for the same one, in any graph, instance or frame.
   The result is looked up in the store by its key.

So a change goes from a leaf to everything behind it, and to nothing else. Where a graph
gets back to what it was, the old results are found again, as long as they were not evicted.

**Cost:** a hash of a few keys for each output. It does not depend on how large values are,
but for leaves.

**It can be wrong** where two different things have the same key. With 128 bits there would
have to be about 2^64 values before that gets likely.

**Source:** R. C. Merkle, [*A Digital Signature Based on a Conventional Encryption
Function*](https://doi.org/10.1007/3-540-48184-2_32), CRYPTO 1987, for a hash over hashes.
A. Mokhov, N. Mitchell and S. Peyton Jones, [*Build Systems à la
Carte*](https://www.microsoft.com/en-us/research/publication/build-systems-la-carte), ICFP
2018, for the same in build systems, where it is called a deep constructive trace. The hash
is [XXH3](https://github.com/Cyan4973/xxHash) with 128 bits. It is fast and not safe against
somebody who looks for two inputs with the same hash.

**What it can't do:** a node which gives the same result for another input still has another
key, so all behind it runs. To stop there, the result would have to be hashed, and what is
on the GPU can't be without a [readback](../design/gpu-work.md#readbacks).

**Code:** `oneiroi-core/src/key.rs`, `engine/keys.rs`.

## Planning from the outputs

Finds what has to run for some outputs to be there, in an order which works.

1. Start with an output. If its key is in the store or planned already, it is done.
2. Otherwise do the same for each input of the node which makes it, and then add that node
   to the list.
3. Go on with the next output.

Every node is in the list after what it reads.

**Cost:** grows with what is missing, not with the graph. An instance whose outputs are all
there is not even looked at until one of its parameters changes.

**Source:** a depth-first search which leaves out what is known. In the words of [Mokhov et
al.](https://www.microsoft.com/en-us/research/publication/build-systems-la-carte) it is a
suspending scheduler.

**Ours differs:** nothing runs while it searches. It gives a list, as what runs is batched
[afterwards](#levels-and-batches).

**Code:** `oneiroi-core/src/engine/planner.rs` (`ensure`), `engine/plan.rs`.

## Levels and batches

Turns a list of calls into as few dispatches as possible.

1. A call which reads nothing of the list has level 0. Every other one has the highest level
   of what it reads, and one more.
2. Calls of the same node in the same level are a batch. The words of all of them are in one
   table, and all are one dispatch for each pass of the kernel.
3. Levels run one after the other. Within a level the dispatches of one round may run at the
   same time.
4. **Joins** are between two such lists. A list has everything which waits for as many joins
   one after the other, so there are as many lists as the longest chain of joins, however
   many there are side by side.

**Cost:** one pass over the calls and their inputs. The dispatches grow with kinds of nodes
× levels, not with graphs or instances.

**Source:** M. Looks, M. Herreshoff, D. Hutchins and P. Norvig, [*Deep Learning with Dynamic
Computation Graphs*](https://arxiv.org/abs/1702.02181), 2017, which batches by depth in the
same way. G. Neubig, Y. Goldberg and C. Dyer, [*On-the-fly Operation Batching in Dynamic
Computation Graphs*](https://arxiv.org/abs/1705.07860), 2017, compares it with batching by
what is ready.

**Ours differs:** calls in a batch need not have the same size, see [below](#uneven-calls).
Batching by what is ready can find larger batches where graphs differ. We tried [two ways of
waiting](../design/gpu-work.md#tried-or-rejected) for that, without a gain worth it so far.

**Code:** `oneiroi-core/src/device.rs`, `device/batch.rs`, `engine/plan.rs`
(`run_around_joins`).

## Uneven calls

**Ours.** Splits a batch into dispatches where some of its calls are far larger than others.
A dispatch gives every call as many workgroups as its largest one needs, so small ones start
many with nothing to do.

- **In:** the workgroups `w` of each call. How many empty workgroups take as long as one
  more dispatch, `d`, about 16000.

1. If all empty workgroups together are at most `d`, make one dispatch.
2. Otherwise sort the calls, largest first. Go through them, with `f` the first of the
   dispatch so far.
3. Start a new dispatch at call `i` if `w_i ≤ w_f / 2` and `(w_f - w_i) × (calls left) > d`.

**Cost:** a sort, only where step 1 says no.

It takes the first good place and not the best ones. The best cuts could be found by dynamic
programming, as for [grids](./detail.md#grids-for-whole-references), which we have not
tried.

**Closest published work:** we know of none for dispatches. It is the problem of cutting a
sorted list into groups which are padded to their largest member.

**Code:** `oneiroi-core/src/device/batch.rs` (`split`).

## Room in the store

Finds room for a value in the pages.

1. All free ranges are in an ordered set by length, then page, then place. Take the first
   which is long enough: the smallest which fits.
2. What is left of it goes back into the set.
3. If none fits, make a new page, 1 MiB or as large as the value.
4. A range which gets free is merged with the free ones right before and after it, which a
   map by place finds.

**Cost:** the logarithm of the number of free ranges.

**Source:** best fit with coalescing, as in P. R. Wilson, M. S. Johnstone, M. Neely and D.
Boles, [*Dynamic Storage Allocation: A Survey and Critical
Review*](https://doi.org/10.1007/3-540-60368-9_19), 1995.

**Ours differs:** a page longer than 128 MiB, which no device has to bind as a whole, is
left to values which are as long. The search goes past it for shorter ones.

**Code:** `oneiroi-core/src/store/pages.rs` (`alloc`, `free`).

## Eviction

Takes out of the store what was not used for longest, once it is over its budget.

1. Every use of a value puts its key at the end of a queue, with the number of the frame.
   Old entries of it stay where they are.
2. To make room, take entries from the front. Leave out one whose value was used again
   since, and one which somebody holds. A held value is out of the line until it is let go.
3. Stop once there is enough room, or at the first entry of this frame.
4. Once the queue is more than twice as long as there are values, remove all old entries.

**Cost:** constant for each use, spread over many. No list has to be changed in the middle.

**Source:** least recently used, as in D. D. Sleator and R. E. Tarjan, [*Amortized
efficiency of list update and paging
rules*](https://cacm.acm.org/research/amortized-efficiency-of-list-update-and-paging-rules/),
Communications of the ACM 28(2), 1985.

**Ours differs:** it counts in frames and not in single uses. It does not weigh how large a
value is or how long it takes to make again.

**Code:** `oneiroi-core/src/store/eviction.rs`.

## CPU or GPU

**Ours.** Picks where a batch runs by comparing two sums, without measuring anything while
it runs.

- **CPU:** the work its node says it has, plus a price for each call, plus one for each word
  of the results, which has to be uploaded.
- **GPU:** a submit unless there is one anyway, plus a price for each call, plus one for
  each dispatch and its barrier, plus one for each word read and written, plus one for each
  step which has to wait for the one before.

The smaller one wins. If the CPU does not have all inputs, it is the GPU.

**Cost:** a few additions for each batch.

**Closest published work:** C.-K. Luk, S. Hong and H. Kim, [*Qilin: Exploiting Parallelism
on Heterogeneous Multiprocessors with Adaptive
Mapping*](https://doi.org/10.1145/1669112.1669121), MICRO 2009. It fits a line to measured
times for each program, and splits the work between both. Ours has the same prices for all
nodes, so a new node only names how heavy its elements are, and a batch is never split.

**Code:** `oneiroi-core/src/cost.rs` (`Prices::processor`). How good it is stands in
[Choosing the cheaper way](../design/cost.md#how-good-it-is).

## Which bakes get memory

Picks which materials are baked into images, where not all of them fit into the memory for
that.

1. For each find how much time it saves, and how many bytes its images take.
2. Go through them from the most time saved for each byte to the least. Take each which
   still fits.
3. One the graph asks for is always baked, and does not count.

**Cost:** a sort in every frame, of the materials which are worth it.

**Source:** the knapsack problem. G. B. Dantzig, [*Discrete-Variable Extremum
Problems*](https://econpapers.repec.org/RePEc:inm:oropre:v:5:y:1957:i:2:p:266-288),
Operations Research 5(2), 1957: this order is the best one where things can be cut.

**It is not always the best choice,** as images can't be cut. It is close to it where each
takes a small part of the memory. Where two are worth the same, their keys decide, so it
does not change from frame to frame.

**Code:** `oneiroi-wgpu/src/bake.rs` (`admit`).

## Bounds before a node runs

Finds a box which a value is in, without making the value.

1. A node can have a rule: from the boxes of its inputs, and the numbers the CPU has, to the
   box of its output.
2. Boxes may be larger than what is in them, never smaller. Where a rule can't promise that
   there is no box, and none for what depends on it.
3. Several values as one have the box around all of theirs.

**Rules** use what holds for all points at once: a curve with positive weights is inside of
its control points, and a sweep is not further from its spine than its profile reaches.

**Cost:** about 150 ns for each node, on the CPU.

**Source:** interval arithmetic, which works out from ranges of inputs a range that holds
every result. In graphics: T. Duff, [*Interval Arithmetic and Recursive Subdivision for
Implicit Functions and Constructive Solid
Geometry*](https://history.siggraph.org/?p=120527), SIGGRAPH 1992.

**Ours differs:** the rules are for whole nodes and not for each operation, so boxes grow
less from one to the next.

**Code:** `NodeDef::bounds`, `oneiroi-core/src/engine/bounds.rs`. More is in [Bounds of
values](../design/bounds.md).
