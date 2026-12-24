# The GPU executor

What an edit costs before and after a change of the GPU executor. Newest
first. Both commits built with `cargo build --release -p oneiroi-bench`, as
`oneiroi-perf build` leaves out the optimization over all crates, and run with
`--backends gpu`, starts taking turns.

## 2026-12-23: the search for the row of a copy, written for AMD's Vulkan driver (#174)

RX 7800 XT with Vulkan, driver 32.0.32031.5009. main (`75096d5`) against
`a01866c`, 5 starts each. None of the 116 cases changed in total or on the
device. Three were faster in `end_frame` by up to 1.9 µs, likely chance. The
counters are the same.

| Sums of the medians, ms | main | #174 | |
|---|---:|---:|---:|
| total | 140.4 | 140.3 | -0.0% |
| plan | 18.35 | 18.35 | +0.0% |
| execute | 88.7 | 88.1 | -0.7% |
| device | 8.03 | 8.03 | +0.0% |

The cases which run the search on the device:

| Case, µs | total main | #174 | device main | #174 |
|---|---:|---:|---:|---:|
| instances 16 × 32 | 244.5 | 245.2 | 94.6 | 94.7 |
| instances 256 × 32 | 293.1 | 294.0 | 106.8 | 107.0 |
| instances 1024 × 32 | 504.9 | 497.6 | 160.5 | 160.4 |
| instances realized 16 × 32 | 277.9 | 277.9 | 112.3 | 112.2 |
| instances realized 256 × 32 | 511.7 | 511.3 | 299.2 | 299.5 |
| instances realized 1024 × 32 | 1302.5 | 1307.2 | 910.9 | 910.2 |

## 2026-12-23: the plan of a batch without wgpu, in `oneiroi_core::device` (#156)

RX 7800 XT with Vulkan, driver 32.0.32031.5009. `4bb7a43` (the base, #152)
against `a6f66d8`, 5 starts each. A case counts as changed if all starts of one
build are beyond all of the other, by at least 2% and 1 µs.

None of the 116 cases changed in total, nor in `plan`, `flush`, `rest` or
`device`. The counters are the same in all of them. Of the smaller parts three
met the rule, two of them faster. The slower one is `record` of instances
realized 16 × 32, 7.7 (7.3 to 8.5) to 9.0 (8.6 to 13.0) µs, whose total did not
change. With more than a thousand comparisons this is likely chance.

Sums of the medians of all cases, in ms:

| | #152 | #156 | |
|---|---:|---:|---:|
| total | 162.7 | 165.2 | +1.5% |
| plan | 24.1 | 25.7 | +6.5% |
| flush | 107.9 | 108.5 | +0.6% |
| record | 0.733 | 0.738 | +0.8% |
| rest | 55.5 | 57.2 | +3.0% |
| device | 7.93 | 7.98 | +0.7% |

What is more comes from four cases which vary from start to start: three sizes
of "scene, all move" and "for each, all" 16384 × 8. Without them the total is
63.9 and 62.0 ms. `plan` is what the engine does before the executor, which
the change does not touch.

| Case, µs | total #152 | #156 | flush #152 | #156 | device #152 | #156 |
|---|---:|---:|---:|---:|---:|---:|
| translate 1 × 32 | 3.7 | 3.8 | 1.1 | 1.1 | 0 | 0 |
| nurbs 4096 × 32 | 985 | 972 | 308 | 306 | 327 | 328 |
| scene, all move 16384 × 64 | 58084 | 60187 | 32560 | 32610 | 392 | 392 |
| palace 20 × 1 | 243 | 242 | 157 | 154 | 0 | 0 |
| join 1024 × 2 | 128 | 115 | 60 | 47 | 5.5 | 5.4 |

A browser with a video was open meanwhile. In the largest scene the starts
range over 10%, so a few percent there would not have been noticed.
