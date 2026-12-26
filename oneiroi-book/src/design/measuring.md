# Measuring and testing

## Measuring

- **Compare in turns:** builds are run alternately, and medians are compared. A
  cloud machine varies by 20 to 40% from run to run.
- **`oneiroi-bench`** measures graphs, `scatter_bench` drawing references, and
  `ONEIROI_PROFILE=script` the editor.
- **`oneiroi-rgp`** reads captures of the Radeon GPU Profiler as text, and
  **`oneiroi-perf`** takes them, lists problems by the time at stake, and compares
  two builds.
  - A pass counts as changed only if every start of one build is slower than all
    of the other, by at least 2% and 0.5 µs. Frames of one start are alike and
    hide how much starts differ.
  - Times come from timestamps. A capture makes the gaps between submits longer:
    893 µs, where it really was 105.
- **Every branch which touches performance is checked** with `oneiroi-perf
  check`, on a real card. It builds the branch and the commit it left main at,
  and times both over ten cases: the meadow, a forest, the palace and a city as the
  editor draws them, a million references from close by and from above, and tubes drawn and
  swept.
  - Main is built again each time, as a new driver or a busy PC would look like
    a slower branch next to old numbers. That costs a second build.
  - That build is in the first checkout, for all worktrees. In each worktree it
    took 2 min, as all dependencies were built again.
  - The benchmarks of each commit of main are kept in a directory of their own,
    so the next check of the same commit builds nothing. The commits are built in
    one place: with the dependencies there, the next one takes seconds.
  - Checks build next to each other, but only one measures at a time, while
    nothing is built.
  - What got slower is timed a second time. With about 40 passes and five
    starts, chance alone could call one slower in up to every seventh check.
  - Only what is slower twice is captured, on both builds, to say what else
    changed. One capture with counters and one with instructions are enough:
    six captures of the same frame had the same events, and their main findings
    were those of any two of them.
  - Starts which vary more than the change are not passed over: such a case is
    said to maybe be slower, to be measured again on an idle PC.
  - The panel counts dispatches and not frames. A capture is taken again with
    more of them until it has every pass the timestamps have.
  - A benchmark says when its shaders are compiled, and is captured again later
    if it was too early. The profiler slows compiling down: twice the time of a
    start was not enough for the meadow, whose two captures then showed
    different frames.
  - The profiler captures at its own clocks, about 1.6 times as fast as the
    held ones. Captures are never compared with timestamps because of that
    either.
  - The times go to `benchmarks/frames` and into git. Small losses, each below
    what a check reports, add up there where they can be seen.
- **The city has every brick,** and each count of it is a parameter: 1024 bricks a wall,
  1024 walls a district, and `districts` by `districts` of those. `frames city inside
  districts=32` draws a billion bricks from between the houses. That view is 40 meters
  from the middle whatever the counts are, so what is close stays the same while the city
  around it grows.
- **Benchmarks are built without fat LTO,** with `oneiroi-perf build`. In the
  profile for releases it took 8 to 12 min of each build of a Bevy example,
  whatever had changed. Both sides of a comparison are built the same way.
- **Whoever measures has the PC alone,** with `oneiroi-perf alone`. Two series
  which only looked for each other's program overlapped, and the times of both
  were lost.
- **A sum of passes is not a frame.** 24 ms of references between the passes stayed
  hidden that way for a while.

## Testing

- **A test is checked by breaking the code.** If it still passes, it says
  nothing.
- **The CPU is the reference:** each kernel is compared with its version on the
  CPU, and the detail a piece gets with the same function on the CPU.
- **Pictures** are compared between ways to draw the same thing, like mesh
  shaders and vertices, or baked and live.
- **Devices are made like the strictest host makes them**
  (`oneiroi_wgpu::instance_flags`), and one test uses the limits of the editor.
  With the defaults of wgpu, tests passed while the editor drew garbage.
- **In CI** they run on two software GPUs: lavapipe for Vulkan, WARP for DX12.
- **Only what a change can break runs.** The book and saved timings start
  nothing. DX12 and Bevy have workflows of their own, which list the crates they
  use: a crate they start to use has to be added there. Everything else always
  runs, so a new crate is tested without being listed.
- **What those can not find** has to be checked on a real card: races between
  passes, mistakes of a driver, derivatives in branches.
- **WARP needs DXC.** With shaders compiled by FXC it crashed on large ones. It
  comes from NuGet, as that version compiles about ten times faster than the one
  in Windows.
- **WARP needs AVX-512.** Without it, compiling the shaders of the tests which
  draw takes an hour or more instead of a minute. GitHub does not let us choose:
  18 of 102 runs got a processor without it, and on a later day 16 of 23 jobs.
  A job which gets one stops after some seconds and leaves the tests to the
  next, up to ten times. If none has it, CI fails and says that nothing was
  tested.

## Tried or rejected

| Idea | Why not |
|---|---|
| A job for Vulkan on Windows | It would run the same software GPU and the same code of wgpu |
| Profiling only with the window of the Radeon profiler | Its numbers could not be compared or searched. That is why `oneiroi-rgp` reads the files |
| Finding small triangles from the counters of a capture | The captures have no counters for geometry |
| Capturing every case of every run | 45 s for each case, for branches which slow nothing down. A capture of main can be taken when one is needed |
| Capturing the edits of `oneiroi-bench` too | 90 cases on the GPU: more than an hour |
| Calling the capture library of the Radeon panel | It comes without a header or documentation. The command line does the same |
| Comparing with saved times only | They also change with the driver and what else the PC does |
| Another version of WARP for processors without AVX-512 | Four versions from NuGet and the one of Windows were all as slow: 2 of 57 tests in 200 s |
| Testing on DX12 without AVX-512 after two tries | It never finished within its 10 min, and failed four times on the first day |
| Building the benchmarks of main in CI, to download them | It saves no more than the shared build of main, and needs a build and a download for each merge. A pull request has to test its own code, so its tests get no faster either. It would be of use to time an old main with the driver of today |
| One target directory for all worktrees | Cargo names the crates of two worktrees the same and only looks at the times of files. It ran the code of one from the other |
| A compiler cache (`sccache`) for new worktrees | Only a third of the crates of a Bevy example were found again: 9:13 min instead of 10:36. The next commit in the same directory took 35 s |
| A target directory for each commit of main | Every merge would build all dependencies again, 2 min, so that two commits can be built at once |
| Choosing in one workflow which jobs run | A push to main cancels the run before it. The next run would skip the jobs its own change does not need, and those of the cancelled one would never finish |
| Marking frames for the profiler | Its command line starts a capture at a frame which is presented, a draw or a dispatch. Benchmarks present nothing |
