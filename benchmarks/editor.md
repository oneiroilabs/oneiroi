# The editor

What the script of the editor (`ONEIROI_PROFILE=script`) measured when a change
could have made its interface slower. Milliseconds, the median over the starts
of both builds, which took turns.

The interval of the frames is held at that of the display, here 165 Hz or
6.06 ms, so it only shows what makes a frame miss it. `view` is the time on the
CPU to build the interface. What iced takes to lay it out and to draw it is only
part of the time on the CPU of a whole start.

## Boxes around values (`35d640b` against `a132cee`, #202)

RX 7800 XT, Vulkan, 2560x1440, clock free, 3 starts of each build taking turns. A drag
of a number in 80 steps: `EDITS=1 frames <graph> across` on the branches
`boxes-bench-main` and `boxes-bench-boxes`. Milliseconds, medians of the median of each start.

| Graph | First picture | Until camera and shadow map fit | Not read back |
| --- | --- | --- | --- |
| fence | 0.99 → 1.01 | 0.99 → 1.01 | 0 MB |
| palace | 1.95 → 1.95 | 1.95 → 1.95 | 0 MB |
| meadow | 2.36 → 2.62 | 2.91 → 2.62 | 0.75 MB |
| forest | 4.39 → 4.72 | 9.11 → 4.73 | 1.45 MB |

- The values of the fence and the palace are made on the CPU, so there was nothing to
  read back.
- The first picture of the others takes longer, in every start. Before, the shadow map
  only fitted once the values had been read. It probably is fitted in that picture now.
- `frames` without edits takes the same time to 0.3%, with the same camera.

## iced's master of December 2026 (5aa2879 against e6ef726)

RX 7800 XT, Vulkan, Windows, 2560x1440. Five starts of each build, three for the
meadow: the PC was in use during its other two, and both builds fell to half the
rate of the display there.

| Graph, phase | Frame p50 | Frame p95 | `view` p50 | `view` p95 |
| --- | --- | --- | --- | --- |
| fence, pan | 6.06 → 6.07 | 6.12 → 6.11 | 0.28 → 0.26 | 0.39 → 0.35 |
| fence, zoom | 6.08 → 6.08 | 6.97 → 6.90 | 0.30 → 0.26 | 0.39 → 0.33 |
| fence, drag a node | 6.07 → 6.07 | 6.12 → 6.16 | 0.30 → 0.25 | 0.42 → 0.35 |
| fence, gizmo | 6.07 → 6.06 | 6.12 → 6.11 | 0.37 → 0.34 | 0.49 → 0.40 |
| fence, orbit | 6.07 → 6.07 | 6.11 → 6.12 | 0.31 → 0.26 | 0.41 → 0.37 |
| meadow, pan | 6.07 → 6.07 | 6.12 → 6.15 | 0.21 → 0.20 | 0.31 → 0.30 |
| meadow, zoom | 6.07 → 6.07 | 12.14 → 12.15 | 0.21 → 0.20 | 0.31 → 0.27 |
| meadow, drag a node | 6.07 → 6.07 | 6.12 → 6.11 | 0.21 → 0.19 | 0.29 → 0.32 |
| meadow, gizmo | 6.07 → 6.07 | 6.10 → 6.11 | 0.30 → 0.28 | 0.39 → 0.36 |
| meadow, orbit | 6.07 → 6.07 | 6.11 → 6.12 | 0.22 → 0.21 | 0.32 → 0.32 |
| palace, pan | 6.07 → 6.07 | 6.11 → 6.12 | 0.25 → 0.23 | 0.42 → 0.40 |
| palace, zoom | 6.07 → 6.07 | 6.46 → 6.11 | 0.26 → 0.22 | 0.38 → 0.30 |
| palace, drag a node | 6.07 → 6.07 | 6.14 → 6.11 | 0.27 → 0.21 | 0.44 → 0.34 |
| palace, gizmo | 6.07 → 6.07 | 6.10 → 6.10 | 0.31 → 0.28 | 0.41 → 0.37 |
| palace, orbit | 6.07 → 6.07 | 6.10 → 6.10 | 0.25 → 0.23 | 0.39 → 0.33 |

Time on the CPU of a whole start, in seconds: fence 6.8 → 6.9, meadow 6.5 → 7.0,
palace 6.9 → 6.9. The passes on the GPU were not timed one by one.
