# Benchmarks

How long an edit takes until its result is computed, on the CPU with one
thread, on the CPU with every core, and on the GPU.

```bash
cargo run -p oneiroi-bench --release
```

prints a table of every scenario at every size and compares it with the
baseline of the machine it runs on. `--quick` measures fewer sizes, `--only
<scenario>` a single scenario, `--backends cpu,gpu` only some backends.
`WGPU_BACKEND` picks the backend of the GPU, `WGPU_ADAPTER_NAME` the GPU by a
part of its name, `--features dxc` gives DX12
its mesh shaders.

## Where the time goes

Below the table of every scenario, each edit is split up the same way for
every backend:

- `set`: setting the new value, which hashes it,
- `plan`: finding out what has to run,
- `flush`: the executor, and of which
  - on the CPU: `kernels` (the nodes themselves) and `store` (writing what
    they made),
  - on the GPU: `upload`, `record` (writing the calls and encoding the
    passes), `submit`, `download`, and `cpu` for nodes which run on the
    CPU after all,
  - `rest`: what is left, on the GPU finding out sizes, making what the
    CPU makes, and making room in the store,
- `wait`: waiting for the device to finish,
- `device`: how long the GPU spent on compute passes, by its timestamps.

The executors only time parts which do not contain each other, so they
add up to `flush`.

## Where nodes run

By default the GPU executor leaves work to the CPU where the cost model says it
is done sooner. `--all-on-device` sends everything to the device which it can
take, to measure the kernels themselves.

```bash
cargo run --release -p oneiroi-bench --bin costs
```

runs every node on the CPU and compares how long that takes with what the node
says. It marks what is more than four times off.

[placing.md](placing.md) is the history of what the choice costs. [executor.md](executor.md)
is the one of the GPU executor itself.

## Baselines

`results/` holds a baseline per machine, named after its operating system,
CPU, GPU and the backend of the GPU. A run is only compared with the
baseline of its own machine, and a time counts as changed only when it
changed by more than 5% and by more than the runs vary anyway.

```bash
cargo run -p oneiroi-bench --release -- --accept
```

makes the numbers of the run the new baseline and writes a table of it next
to it. Commit both: the diff then shows what got faster or slower.

## Counters

What the GPU executor does for an edit (which nodes run where, how many
passes, submits and downloads) does not depend on how fast a machine is.
It is a snapshot test instead, `oneiroi-bench/tests/counters.rs`, which runs
with the other tests. After an intended change, `cargo insta review`
accepts the new snapshot.

## Whether a branch draws slower

```bash
cargo run --release -p oneiroi-perf -- check --panel <Radeon Developer Tool Suite>
```

builds the branch and the commit it left `origin/main` at, and times both in
turns over a fixed set of cases, two of them the meadow and the palace as the
editor draws them. A pass which is slower in two rounds is captured with the
Radeon GPU Profiler on both builds, and what else changed about it is listed.

The times go to `frames/`, a file per GPU. Commit it with the branch: its
history shows how they changed. `--only <text>` checks only cases with that in
their name, `--base <branch>` compares with another branch. Without `--panel`
(or `ONEIROI_PERF_PANEL`) it only times: the clocks are not held, and nothing
is captured or kept. Nor are times kept while there are changes which are not
committed. It exits with 2 if something got slower.

## Whether a frame budget is held

```bash
RATE=240 cargo run --release -p oneiroi-editor --example frames -- forest across 3840x2160
```

goes around a graph for a minute, in turns without and with a budget of `1 / RATE`, and
prints how many frames took the GPU longer. Leave the clock free: that a budget is not
misled by a low one is part of what it shows. Results are in
[Drawing](../oneiroi-book/src/design/drawing.md#a-budget-for-the-time-of-a-frame).

## Two builds of any other benchmark

```bash
cargo run --release -p oneiroi-perf -- build --example <name> origin/main HEAD
cargo run --release -p oneiroi-perf -- alone -- <command>
```

The first builds an example or a `--bin` as each commit has it, and prints
where the executables are. They are kept for all worktrees in `target/perf` of
the first checkout, so the same commit is only built once. The next commit
takes less than a minute, as the dependencies are there already. `git fetch`
first, and commit what is to be measured.

The second runs a command, or a script with a whole series, once nobody else
builds or measures with `oneiroi-perf`. The others wait until it is done.

These builds go without the optimization over all crates which `--release`
has. Do not compare their times on the CPU with those of a normal release
build.

## Why a frame takes as long as it does

`oneiroi-perf` captures a benchmark with the Radeon GPU Profiler and lists
what slows it down, the most time at stake first. AMD GPUs only.

```bash
cargo build --release -p oneiroi-render --example scatter_bench
cargo run --release -p oneiroi-perf -- run --panel <Radeon Developer Tool Suite> -- target/release/examples/scatter_bench --case 1000 0
```

It measures the case with timestamps in five starts first, as the profiler slows down what
it looks at, then takes five captures with counters and one with
instruction tracing. All of it is kept in `profiles/run`.

`--accept` keeps the run as the baseline of the GPU and the case, in
`benchmarks/profiles`, and later runs are compared with it. `--against
<other build>` compares two builds right away, whose starts take turns.
A pass counts as changed only if every start of one build is slower than
every start of the other. What else changed about it, such as registers,
waves or cache hits, is listed with it.

Any benchmark can be measured which draws one case and heeds two
variables: with `ONEIROI_PERF_TIMES` it writes the `Times` of its passes to
that file and exits, with `ONEIROI_PERF_HOLD` it draws for that many
seconds and exits. `Hold` does the latter, and says when all shaders are
compiled, as a capture before that shows another frame.

## Entities in Bevy

[entities.md](entities.md) is the history of what many entities cost in the Bevy
plugin.

## Baking

[baking.md](baking.md) is what materials cost live and baked, and where the prices
of the cost model come from.

## The editor

[editor.md](editor.md) is the history of what the interface of the editor costs.
