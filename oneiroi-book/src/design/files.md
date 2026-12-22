# Files

Saving a graph and running it somewhere else is what the engine is for, so every
host can do it, and all of them do it the same way.

## Where it is

- The graph as it is authored, its file format and the reading and writing of
  files are in `oneiroi-graph`. That crate is **always** part of `oneiroi`, at
  `oneiroi::graph`. It used to be a feature, and the Bevy plugin was built
  without it. It costs two small crates: `oneiroi-graph` and `serde_json`.
- It is not in `oneiroi-core`. The core runs programs and knows nothing of
  graphs, names or files. The kernels and the GPU backend depend on the core and
  not on graphs, so they are not built again when the format changes.

## For hosts

| Call | Does |
|---|---|
| `Library::load(path)`, `Library::save(path)` | A file. An error names it |
| `Library::from_json`, `Library::to_json` | The same for hosts which read files on their own, as Bevy does |
| `Library::program(name, registry, programs)` | The program of one graph, ready to run. Only that graph and what it uses is lowered, so one broken graph does not stop the others |
| `Engine::instantiate_like(program, instance)` | An instance of an edited graph, with the parameters which were set on the old one |

Reading the palace takes 1.2 to 1.8 ms and lowering it 1.1 to 1.9 ms, the meadow
2 ms and 1.5 to 2.5 ms (cloud VM, release).

## Saving never loses a file

- The new file is written next to the old one, put on the disk, and then renamed
  over it. A crash or a full disk leaves the old file as it was. The editor used
  to empty the file first.
- After that the time it was changed is set again. Bevy ignores a file which is
  only renamed into place, unless it was also made within the 300 ms its events
  are collected for. A slow disk takes longer.
- JSON has no infinity and no NaN. They were written as `null`, and a single one
  made the whole file unreadable. They are written as `"inf"`, `"-inf"` and
  `"nan"` now, and an old `null` is read as NaN.
- The id for the next node is checked against the nodes. In a file merged by
  hand it could be taken, and the next node added replaced one.

The version of the format is still 2: files without such numbers are the same as
before.

## In Bevy

An `OneiroiGraph` with a handle of a `GraphLibrary` and the name of a graph shows
it. The file is read and parsed on a thread of Bevy's. Lowering happens once for
each graph in the main world, since programs live there.

When the file changes, its instances become ones of the new graph **in place**:
- What a game set on them stays, and what it did not set follows the new
  defaults.
- What was drawn stays until the new graph can be.
- A graph which is broken now is reported once, and the last good one stays.
- Old programs are dropped once no instance has them. Each instance holds on to
  its own, so also one which is on no entity right now is safe.

## Tried or rejected

| Idea | Why not |
|---|---|
| The code of graphs inside `oneiroi-core` | See above: the core would know of files, and each edit of the format would build kernels and GPU backend again |
| Keeping the feature, on by default | The host which needed it had turned the defaults off. Nobody has asked for an engine without graphs |
| Programs in files instead of graphs, to skip lowering | Lowering takes 1 to 3 ms, once. A second format would have to keep up with every version of every node |
| A binary format | Reading takes 2 ms on another thread. Text can be compared and merged in Git |
| A file ending of our own | The editor saves `graph.json`. Bevy finds the loader by the type which is asked for |
| Overwriting the file in place | Half of a file is left after a crash, and whoever watches it can read half of it |
