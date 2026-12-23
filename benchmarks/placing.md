# Where nodes run

What picking between the CPU and the GPU costs and gains, before and after a
change. Newest first. `oneiroi-bench` of two commits, starts taking turns:

```bash
cargo run --release -p oneiroi-perf -- build --bin oneiroi-bench <before> <after>
```

## 2026-12-23: the prices of the card on an integrated GPU

The Radeon Graphics in a Ryzen 7 7700 with Vulkan, driver 26.12.1, `25da12e`,
2 starts. How long it takes for the smallest and the largest size, in µs, with
the time in compute passes on the integrated GPU and, from 2026-12-10, on the
RX 7800 XT.

| Case | CPU | Device | Integrated, passes | RX 7800 XT, passes |
|---|---:|---:|---:|---:|
| nurbs 1 × 32 | 14.0 | 117.7 | 30.4 | 71.7 |
| nurbs 4096 × 32 | 48178 | 5784 | 4919 | 344.9 |
| sample 1 × 32 | 9.6 | 87.0 | 6.2 | 10.5 |
| sample 4096 × 32 | 38370 | 1574 | 1413 | 73.1 |
| sweep circle 1 × 32 | 2.6 | 94.4 | 5.0 | 10.2 |
| sweep circle 4096 × 32 | 8404 | 1677 | 1506 | 160.4 |
| translate 1 × 32 | 1.1 | 76.5 | 1.1 | 1.8 |
| translate 4096 × 32 | 365.5 | 687.8 | 590.6 | 72.2 |

- Over the 40 edits of these nodes and sizes, and of sweep square, picking by
  the prices of the card loses 9 µs of 48 ms against always the faster side.
- **fence 10000 × 1** takes 5.0 ms, where the device alone takes 3.6 and one
  thread of the CPU 2.8.

## 2026-12-23: by what the work costs, instead of up to 4096 words on the CPU (#152)

RX 7800 XT with Vulkan, Ryzen 7 7700, builds of `oneiroi-perf`. `5aa2879` (main)
against `4bb7a43`, 4 starts each. Medians of the medians of each start, in µs.
A case counts as changed if all starts of one build are beyond all of the
other, by at least 2% and 0.5 µs. Next to them one start of the new build with
one thread of the CPU, and one with all on the device.

19 of 116 cases got faster, one slower. In the first 16 everything runs on the
CPU now.

| Case | main | #152 | | CPU | Device |
|---|---:|---:|---:|---:|---:|
| polyline 1 × 256 | 228.5 | 14.4 | -94% | 12.7 | 238.1 |
| polyline 1 × 1024 | 427.9 | 45.5 | -89% | 47.9 | 447.1 |
| polyline 1 × 4096 | 1331 | 172.9 | -87% | 190.3 | 1347 |
| polyline as nurbs 1 × 256 | 271.0 | 105.3 | -61% | 102.8 | 278.1 |
| polyline as nurbs 1 × 1024 | 510.6 | 407.9 | -20% | 503.2 | 530.2 |
| sweep circle 1 × 128 | 109.2 | 8.6 | -92% | 8.0 | 117.2 |
| sweep square 1 × 32 | 113.4 | 10.1 | -91% | 6.5 | 153.3 |
| sweep square 1 × 128 | 112.5 | 17.9 | -84% | 14.0 | 150.5 |
| chain 1 × 128 | 184.1 | 69.1 | -63% | 75.2 | 263.3 |
| instances realized 1 × 32 | 146.7 | 43.5 | -70% | 54.9 | 233.9 |
| fence 1000 × 1 | 569.4 | 367.4 | -36% | 390.7 | 875.2 |
| palace 5 × 1 | 387.0 | 128.4 | -67% | 66.7 | 608.2 |
| palace 20 × 1 | 424.8 | 244.7 | -42% | 81.3 | 611.9 |
| palace 80 × 1 | 476.7 | 227.1 | -52% | 238.9 | 702.0 |
| join 1024 × 6 | 129.4 | 18.1 | -86% | 12.3 | 150.2 |
| scene, all move 16 × 4 | 191.0 | 45.8 | -76% | 33.6 | 208.7 |
| sweep circle 16 × 128 | 117.6 | 113.7 | -3% | 292.1 | 129.7 |
| sweep square 16 × 128 | 135.7 | 127.5 | -6% | 712.2 | 185.7 |
| scene, a few move 16 × 4 | 32.9 | 27.9 | -15% | 21.4 | 196.2 |
| translate 16 × 128 | 88.6 | 101.6 | +15% | 5.2 | 95.3 |

- **translate 16 × 128** runs on the device in both builds, with the same
  dispatch. Its starts range from 86 to 93 and from 94 to 134 µs, and what
  differs is the time of the submit. Its curves are only on the device, so
  the CPU can not take it.
- **The last three which got faster** also do the same as before.
- **polyline as nurbs 1 × 4096** moved to the CPU as well and takes as long as
  before (1675 and 1668 µs).
- **The CPU alone is faster than #152 in the palace** as its results do not go
  to the device. At 20 bays the upload takes 79 µs and the wait for it 44.
