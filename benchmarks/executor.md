# The GPU executor

What an edit costs before and after a change of the GPU executor. Newest
first. Both commits built with `cargo build --release -p oneiroi-bench`, as
`oneiroi-perf build` leaves out the optimization over all crates, and run with
`--backends gpu`, starts taking turns.

## 2026-12-24: boxes around values (#202)

RX 7800 XT with Vulkan. `a132cee` (main) against `35d640b`, 3 starts each, clock free. What
finding the box of every value costs, in ms, medians of the medians of each start.

| Case | Executor | flush before | #202 | total before | #202 |
|---|---|---:|---:|---:|---:|
| town 64 × 4 | CPU | 6.07 | 6.67 | 7.63 | 8.28 |
| | GPU | 6.35 | 6.05 | 8.30 | 7.87 |
| town 256 × 4 | CPU | 47.08 | 48.93 | 56.00 | 57.53 |
| | GPU | 44.98 | 45.41 | 55.11 | 55.12 |

That is about 2.5 µs for each graph which ran, and 8% of the smaller town on the CPU, where the
starts do not overlap. With the GPU, as in the editor and in Bevy, it is within how much the starts vary.

## 2026-12-24: joins share dispatches, and one wait for what the CPU reads (#189)

RX 7800 XT with Vulkan, driver 26.12.1. `6d653f6` (main with the scenario
`town`) against `5356aaa`, built with `oneiroi-perf build`, 5 starts each and 3
with everything on the device. Medians of the medians of each start, in µs.

| Case | total before | #189 | device before | #189 | dispatches |
|---|---:|---:|---:|---:|---:|
| town 4 × 4 | 675 | 650 | 0 | 0 | 0 |
| town 16 × 4 | 7379 | 2518 | 31 | 32 | 9 |
| town 64 × 4 | 31574 | 7858 | 1170 | 111 | 731 to 28 |
| town 256 × 4 | 158086 | 55568 | 4510 | 243 | 2859 to 46 |
| fence 10 × 1, all on the device | 585 | 424 | 34 | 29 | 14 to 11 |
| fence 1000 × 1, all on the device | 867 | 691 | 34 | 29 | 14 to 11 |
| palace 5 × 1, all on the device | 623 | 593 | 71 | 61 | 27 to 21 |
| palace 80 × 1, all on the device | 684 | 657 | 71 | 61 | 27 to 21 |

Most of what the town gains is waiting: `download` of town 64 × 4 went from
22110 to 594.

In the 109 cases of the other scenarios (without fence and palace) the counters are the same. None
got slower: five of at most 32 µs got 3 to 7% faster in total as all starts of
one build are beyond all of the other, and no device time changed. The sums of their medians, in ms:

| | before | #189 |
|---|---:|---:|
| total | 144.78 | 144.65 |
| plan | 19.57 | 19.51 |
| flush | 92.51 | 92.52 |
| device | 8.27 | 8.26 |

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
