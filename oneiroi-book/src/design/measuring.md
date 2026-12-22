# Measuring and testing

## Measuring

- **Compare in turns:** builds are run alternately, and medians are compared. A
  cloud machine varies by 20 to 40% from run to run.
- **`oneiroi-bench`** measures graphs, `scatter_bench` drawing copies, and
  `ONEIROI_PROFILE=script` the editor.
- **`oneiroi-rgp`** reads captures of the Radeon GPU Profiler as text, and
  **`oneiroi-perf`** takes them, lists problems by the time at stake, and compares
  two builds.
  - A pass counts as changed only if every start of one build is slower than all
    of the other, by at least 2% and 0.5 µs. Frames of one start are alike and
    hide how much starts differ.
  - Times come from timestamps. A capture makes the gaps between submits longer:
    893 µs, where it really was 105.
- **A sum of passes is not a frame.** 24 ms of copies between the passes stayed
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
- **On every push** they run on two software GPUs: lavapipe for Vulkan, WARP for
  DX12.
- **What those can not find** has to be checked on a real card: races between
  passes, mistakes of a driver, derivatives in branches.
- **WARP needs DXC.** With shaders compiled by FXC it crashed on large ones. It
  comes from NuGet, as that version compiles about ten times faster than the one
  in Windows.

## Tried or rejected

| Idea | Why not |
|---|---|
| A job for Vulkan on Windows | It would run the same software GPU and the same code of wgpu |
| Profiling only with the window of the Radeon profiler | Its numbers could not be compared or searched. That is why `oneiroi-rgp` reads the files |
| Finding small triangles from the counters of a capture | The captures have no counters for geometry |
