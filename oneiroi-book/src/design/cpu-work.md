# Work on the CPU

Kernels run on the CPU for small work, on devices without binding arrays, and in
hosts without a GPU executor.

## Threads

- **Kernels run on the thread which called the engine**, unless the host hands
  over a `TaskPool`. A game engine keeps its cores busy already. Splitting work
  up then competes with it and waits for the slowest part.
- **Work is split by what it costs**, not by how many items it has: a chunk is
  worth at least about 200 µs. Handing work over takes tens of microseconds.
  What an item costs is the same number which
  [picks between the CPU and the GPU](./cost.md).
- **The calling thread takes chunks too.** If the helpers are held up, it does
  all of the work itself.
- Results are the same with any number of threads.

With all 4 cores of a cloud machine kept busy, tessellating 16 tubes took 87 ms
on the global pool of rayon, and takes 14 ms on the calling thread and 17 ms on
a pool of our own. On an idle machine our pool is about 25% slower there,
because it is woken from outside.

## SIMD

- Values are calculated in `Vec3A` and `Vec4`, but stored as `Vec3` and
  `[f32; 4]`.
- Poses along curves turn the normal directly instead of building a quaternion.
  It is only used where two tangents are almost opposite.
- Measuring a segment evaluates eight samples at once, in two registers of
  four, which every supported CPU has.
- The kernels are built with `opt-level = 1` in dev builds. Without inlining,
  the SIMD code is twice as slow as what it replaced.

One thread, 256 curves of 32 points:

| | before | no quaternion | eight at once |
|---|---:|---:|---:|
| NURBS Curve | 8.17 ms | 7.42 ms | 2.49 ms |
| Sample Curve | 2.73 ms | 2.45 ms | 2.23 ms |
| Instances | 11.14 ms | 10.15 ms | 4.95 ms |

Eight at once only pays off where there is a lot to calculate per element.
Moving plain points that way is 3.5 to 4 times slower, because gathering `x`,
`y` and `z` costs more than the maths. Loops over `[f32; 8]` are not turned into
good SIMD code by the compiler either, so `Lanes` holds registers. Steps
which follow from each other are carried in eight runs side by side and put
together at the end.

## Alignment of the store

Values start at any multiple of 4 bytes. Aligning them to 16 bytes, for SIMD and
for the cache lines of the GPU, was built as a prototype and dropped:
- **On the CPU** the same code runs equally fast on aligned and unaligned data.
- **On the GPU** drawing did not change, with 666.9 µs for 4000 tubes either
  way. A sweep got 2.3% faster, a NURBS curve 4% slower.
- **Padding a `Vec3` to 16 bytes** made moving 4 million points 18% slower. There
  memory is the limit, and a quarter of it would be unused.
- **`Vec3A` can not be stored** at all: its fourth float is undefined, and
  parameters are keyed by their bytes.

Mesa's driver on Linux joins far fewer loads without the alignment: 24 for a
curve segment instead of 6. What that costs was not measured. It is a reason to
look again if Linux or the Steam Deck becomes a target.

## Tried or rejected

| Idea | Why not |
|---|---|
| AVX2 chosen at run time, for the eight samples ([#122](https://github.com/oneiroilabs/oneiroi/pull/122)) | Only 4 to 6% faster (NURBS Curve 2.49 to 2.34 ms), for a second kind of lanes with `unsafe` code. Worth another look only with a much larger gain |
| A store aligned to 16 bytes, padded `Vec3` | See above |
| Pinning the work to one core | Running on the calling thread keeps the data in its cache just as well, and leaves scheduling to the host |
| The global pool of rayon | It competes with the host. With all cores busy, and called from a thread outside of it, a fence of 10000 pickets took 37 ms instead of 4 |
| Splitting by the number of items | Rows of references are so cheap that threads made them almost three times slower (77 against 210 µs) |
