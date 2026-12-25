# Very many copies in Bevy

What an entity costs which shows hundreds of thousands of copies or more. Newest first. The
scenes are in the example `copies_bench` on the branches `places-bevy-bench-main` and
`places-bevy-bench`: `forest<n>` has n by n trees, `city<n>` n by n districts of about a
million bricks each, and `inside`, `across` and `overview` say where the camera is.

## 2026-12-25: a block and its places (#226)

RX 7800 XT, Vulkan, 2560×1440, release, the clock held. `b6cc1a0` (main 47d2a4b) against
`00bdd22`, 5 starts each taking turns, medians of the medians of each start in ms, all with the
shadows of a sun. The starts are within 0.1 ms of each other.

| Scene | all of our passes | main pass | shadow maps | triangles, million | memory, MiB |
|---|---|---|---|---|---|
| Forest of 400 trees, across | 7.34 → 5.01 | 3.75 → 2.47 | 2.95 → 2.09 | 10.0 → 5.6 | 2248 → 2361 |
| The same, inside | 23.41 → 15.22 | 8.28 → 5.30 | 13.78 → 9.15 | 17.2 → 8.8 | 2630 → 2751 |
| The same, overview | 5.12 → 3.70 | 2.29 → 1.62 | 2.26 → 1.66 | 6.2 → 3.8 | 2216 → 2288 |
| Forest of 2500 trees, inside | 38.97 → 17.72 | 15.02 → 7.00 | 20.79 → 9.83 | 34.4 → 12.0 | 7480 → 5079 |
| City of 9 million bricks, inside | 72.26 → 16.82 | 24.74 → 5.89 | 38.83 → 10.17 | 39.7 → 6.2 | 2733 → 1800 |
| The same, overview | 13.34 → 2.99 | 9.46 → 2.56 | 0.34 → 0.12 | 15.5 → 3.7 | 1880 → 1004 |
| Meadow, inside | 2.05 → 2.05 | 1.05 → 1.05 | 0.66 → 0.66 | 1.46 → 1.46 | 527 → 527 |
| Forest of 10,000 trees, inside | - → 19.39 | 9.36 | 8.92 | 15.1 | 6788 |
| City of a billion bricks, overview | - → 5.19 | 3.36 | 0.04 | 3.2 | 1862 |

- **The pictures are not the same in the city.** Far bricks are thinned out until they fit into
  the room of the view and are flat quads, as in the editor, so its far walls are rougher
  than those of main. In the forest nothing shows by eye.
- **The CPU frame** is up to 4% longer in the forest, 2.01 → 2.09 ms from inside, and the forest of
  400 trees takes 3 to 5% more memory: room for what is seen, which is the same for any size.
- **Without the quads** (`43561a5` against `da2a40c`) most of the gain was missing: forest inside
  23.44 → 21.25, across 7.35 → 7.28 and city inside 71.93 → 40.67, and the main pass of the
  forest was up to 2.8% slower.
- **The first frames** draw all copies with fixed steps while the shaders compile. In the city
  that took over two seconds, and the driver was reset in some starts of main and in every one
  of the billion bricks from inside. That is a change of its own (#230).
