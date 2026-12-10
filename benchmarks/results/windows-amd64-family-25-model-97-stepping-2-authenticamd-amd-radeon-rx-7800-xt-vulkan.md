# Benchmarks

windows, AMD64 Family 25 Model 97 Stepping 2, AuthenticAMD with 16 threads, AMD Radeon RX 7800 XT on vulkan, driver AMD proprietary driver 26.11.2 (LLPC). Commit 4f6a173.

The time from an edit until its result is computed, the median of many edits. Below each table, where it goes: setting the new value (which hashes it) and planning are the same for every backend, `flush` is the executor, then waiting for the device. The device column is the time the GPU spends on compute passes, by its timestamps. Ending the frame afterwards frees what is not used anymore, it is not in the total.

## nurbs

NURBS Curve, the control points move.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 1 × 32 | 32 µs | 33 µs | 184 µs | 5.5× slower | 1 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 16 × 32 | 493 µs | 84 µs | 193 µs | 2.3× slower | 1 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 256 × 32 | 7.81 ms | 743 µs | 239 µs | 3.1× faster | 1 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 4096 × 32 | 146.75 ms | 13.95 ms | 907 µs | 15.4× faster | 1 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 1 × 128 | 132 µs | 132 µs | 240 µs | 1.8× slower | 1 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 16 × 128 | 2.52 ms | 335 µs | 271 µs | 1.2× faster | 1 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 256 × 128 | 34.36 ms | 3.39 ms | 501 µs | 6.8× faster | 1 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 1024 × 128 | 141.72 ms | 14.75 ms | 1.02 ms | 14.5× faster | 1 on gpu, 0 on cpu, 2 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 1 × 32 | cpu-1 | 0.2 µs | 0.3 µs | 31 µs | kernels 31 µs, rest 0.3 µs | 0.0 µs | – | 0.1 µs |
| 1 × 32 | cpu | 0.3 µs | 0.4 µs | 33 µs | kernels 32 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 1 × 32 | gpu | 0.6 µs | 0.7 µs | 46 µs | upload 3.7 µs, record 2.9 µs, submit 36 µs, download 0.1 µs, rest 3.5 µs | 136 µs | 72 µs | 0.7 µs |
| 16 × 32 | cpu-1 | 0.5 µs | 0.4 µs | 492 µs | kernels 492 µs, store 0.1 µs, rest 0.3 µs | 0.0 µs | – | 0.1 µs |
| 16 × 32 | cpu | 1.1 µs | 0.6 µs | 82 µs | kernels 82 µs, store 0.1 µs, rest 0.6 µs | 0.0 µs | – | 0.3 µs |
| 16 × 32 | gpu | 0.9 µs | 0.7 µs | 47 µs | upload 3.9 µs, record 2.9 µs, submit 36 µs, download 0.1 µs, rest 4.5 µs | 144 µs | 80 µs | 0.7 µs |
| 256 × 32 | cpu-1 | 6.5 µs | 0.7 µs | 7.80 ms | kernels 7.80 ms, store 0.1 µs, rest 0.6 µs | 0.0 µs | – | 0.2 µs |
| 256 × 32 | cpu | 8.1 µs | 0.8 µs | 733 µs | kernels 732 µs, store 0.1 µs, rest 0.8 µs | 0.0 µs | – | 0.5 µs |
| 256 × 32 | gpu | 6.3 µs | 0.7 µs | 67 µs | upload 17 µs, record 2.9 µs, submit 38 µs, download 0.1 µs, rest 9.4 µs | 164 µs | 91 µs | 0.9 µs |
| 4096 × 32 | cpu-1 | 231 µs | 4.7 µs | 146.52 ms | kernels 146.51 ms, store 1.1 µs, rest 4.2 µs | 0.1 µs | – | 1.8 µs |
| 4096 × 32 | cpu | 154 µs | 2.7 µs | 13.77 ms | kernels 13.77 ms, store 0.5 µs, rest 3.3 µs | 0.0 µs | – | 1.7 µs |
| 4096 × 32 | gpu | 123 µs | 1.0 µs | 255 µs | upload 136 µs, record 3.5 µs, submit 49 µs, download 0.1 µs, rest 67 µs | 513 µs | 345 µs | 0.8 µs |
| 1 × 128 | cpu-1 | 0.3 µs | 0.3 µs | 131 µs | kernels 131 µs, rest 0.3 µs | 0.0 µs | – | 0.1 µs |
| 1 × 128 | cpu | 0.3 µs | 0.3 µs | 131 µs | kernels 131 µs, rest 0.3 µs | 0.0 µs | – | 0.1 µs |
| 1 × 128 | gpu | 0.6 µs | 0.7 µs | 47 µs | upload 3.7 µs, record 2.9 µs, submit 37 µs, download 0.1 µs, rest 3.7 µs | 190 µs | 128 µs | 0.7 µs |
| 16 × 128 | cpu-1 | 1.9 µs | 0.6 µs | 2.51 ms | kernels 2.51 ms, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 16 × 128 | cpu | 2.4 µs | 0.7 µs | 332 µs | kernels 331 µs, store 0.1 µs, rest 0.7 µs | 0.0 µs | – | 0.4 µs |
| 16 × 128 | gpu | 2.4 µs | 0.9 µs | 58 µs | upload 6.9 µs, record 3.4 µs, submit 42 µs, download 0.1 µs, rest 5.9 µs | 209 µs | 132 µs | 0.9 µs |
| 256 × 128 | cpu-1 | 34 µs | 1.9 µs | 34.33 ms | kernels 34.33 ms, store 0.3 µs, rest 1.6 µs | 0.0 µs | – | 0.8 µs |
| 256 × 128 | cpu | 27 µs | 1.3 µs | 3.36 ms | kernels 3.35 ms, store 0.2 µs, rest 1.1 µs | 0.0 µs | – | 0.7 µs |
| 256 × 128 | gpu | 23 µs | 0.9 µs | 95 µs | upload 39 µs, record 3.1 µs, submit 39 µs, download 0.1 µs, rest 14 µs | 380 µs | 185 µs | 0.8 µs |
| 1024 × 128 | cpu-1 | 158 µs | 3.3 µs | 141.56 ms | kernels 141.55 ms, store 1.3 µs, rest 4.9 µs | 0.0 µs | – | 2.6 µs |
| 1024 × 128 | cpu | 154 µs | 2.4 µs | 14.59 ms | kernels 14.58 ms, store 0.9 µs, rest 3.8 µs | 0.0 µs | – | 2.2 µs |
| 1024 × 128 | gpu | 128 µs | 1.1 µs | 236 µs | upload 137 µs, record 3.6 µs, submit 51 µs, download 0.1 µs, rest 43 µs | 634 µs | 464 µs | 0.9 µs |

## translate

Translate Curve of the curves, the offset changes.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 1 × 32 | 0.8 µs | 4.1 µs | 94 µs | 22.9× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 16 × 32 | 1.4 µs | 9.8 µs | 95 µs | 9.7× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 256 × 32 | 13 µs | 18 µs | 96 µs | 5.2× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 4096 × 32 | 382 µs | 132 µs | 177 µs | 1.3× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 1 × 128 | 1.2 µs | 6.3 µs | 91 µs | 14.4× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 16 × 128 | 3.6 µs | 14 µs | 88 µs | 6.3× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 256 × 128 | 51 µs | 31 µs | 120 µs | 3.9× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 1024 × 128 | 424 µs | 182 µs | 183 µs | 1.0× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 1 × 32 | cpu-1 | 0.1 µs | 0.2 µs | 0.4 µs | kernels 0.1 µs, rest 0.2 µs | 0.0 µs | – | 0.1 µs |
| 1 × 32 | cpu | 0.3 µs | 0.5 µs | 3.3 µs | kernels 2.8 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 1 × 32 | gpu | 0.4 µs | 0.6 µs | 36 µs | upload 2.5 µs, record 1.5 µs, submit 30 µs, rest 1.8 µs | 57 µs | 1.8 µs | 0.5 µs |
| 16 × 32 | cpu-1 | 0.1 µs | 0.3 µs | 1.0 µs | kernels 0.7 µs, rest 0.3 µs | 0.0 µs | – | 0.1 µs |
| 16 × 32 | cpu | 0.3 µs | 0.7 µs | 8.7 µs | kernels 8.2 µs, store 0.1 µs, rest 0.5 µs | 0.0 µs | – | 0.2 µs |
| 16 × 32 | gpu | 0.5 µs | 0.6 µs | 37 µs | upload 2.6 µs, record 1.5 µs, submit 31 µs, rest 1.9 µs | 58 µs | 2.3 µs | 0.6 µs |
| 256 × 32 | cpu-1 | 0.2 µs | 0.4 µs | 12 µs | kernels 12 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 256 × 32 | cpu | 0.3 µs | 0.4 µs | 18 µs | kernels 17 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 256 × 32 | gpu | 0.4 µs | 0.6 µs | 35 µs | upload 2.5 µs, record 1.5 µs, submit 29 µs, rest 1.8 µs | 59 µs | 6.4 µs | 0.5 µs |
| 4096 × 32 | cpu-1 | 0.4 µs | 0.7 µs | 380 µs | kernels 379 µs, store 0.2 µs, rest 0.8 µs | 0.0 µs | – | 0.3 µs |
| 4096 × 32 | cpu | 0.6 µs | 0.9 µs | 130 µs | kernels 129 µs, store 0.2 µs, rest 1.0 µs | 0.0 µs | – | 0.4 µs |
| 4096 × 32 | gpu | 0.5 µs | 0.6 µs | 37 µs | upload 2.7 µs, record 1.6 µs, submit 31 µs, rest 1.9 µs | 139 µs | 72 µs | 0.5 µs |
| 1 × 128 | cpu-1 | 0.2 µs | 0.3 µs | 0.7 µs | kernels 0.4 µs, rest 0.3 µs | 0.0 µs | – | 0.1 µs |
| 1 × 128 | cpu | 0.3 µs | 0.5 µs | 5.5 µs | kernels 5.0 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 1 × 128 | gpu | 0.4 µs | 0.6 µs | 35 µs | upload 2.5 µs, record 1.5 µs, submit 29 µs, rest 1.8 µs | 54 µs | 2.0 µs | 0.5 µs |
| 16 × 128 | cpu-1 | 0.1 µs | 0.3 µs | 3.2 µs | kernels 2.9 µs, rest 0.3 µs | 0.0 µs | – | 0.1 µs |
| 16 × 128 | cpu | 0.3 µs | 0.4 µs | 13 µs | kernels 13 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 16 × 128 | gpu | 0.4 µs | 0.6 µs | 35 µs | upload 2.5 µs, record 1.5 µs, submit 29 µs, rest 1.8 µs | 52 µs | 2.7 µs | 0.5 µs |
| 256 × 128 | cpu-1 | 0.2 µs | 0.4 µs | 50 µs | kernels 50 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 256 × 128 | cpu | 0.4 µs | 0.6 µs | 30 µs | kernels 29 µs, store 0.1 µs, rest 0.6 µs | 0.0 µs | – | 0.3 µs |
| 256 × 128 | gpu | 0.5 µs | 0.6 µs | 36 µs | upload 2.6 µs, record 1.6 µs, submit 30 µs, rest 1.9 µs | 83 µs | 22 µs | 0.4 µs |
| 1024 × 128 | cpu-1 | 0.5 µs | 0.7 µs | 423 µs | kernels 421 µs, store 0.2 µs, rest 0.8 µs | 0.0 µs | – | 0.3 µs |
| 1024 × 128 | cpu | 0.6 µs | 1.0 µs | 180 µs | kernels 178 µs, store 0.2 µs, rest 1.2 µs | 0.0 µs | – | 0.5 µs |
| 1024 × 128 | gpu | 0.5 µs | 0.6 µs | 37 µs | upload 2.7 µs, record 1.6 µs, submit 30 µs, rest 1.8 µs | 144 µs | 78 µs | 0.5 µs |

## sweep circle

Sweep of a circle along the curves, the radius changes.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 1 × 32 | 2.5 µs | 2.5 µs | 120 µs | 48.0× slower | 2 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 16 × 32 | 16 µs | 12 µs | 124 µs | 10.5× slower | 2 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 256 × 32 | 380 µs | 297 µs | 138 µs | 2.1× faster | 2 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 4096 × 32 | 12.42 ms | 6.58 ms | 308 µs | 21.4× faster | 2 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 1 × 128 | 6.5 µs | 6.1 µs | 120 µs | 19.6× slower | 2 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 16 × 128 | 63 µs | 67 µs | 124 µs | 1.8× slower | 2 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 256 × 128 | 1.82 ms | 1.26 ms | 164 µs | 7.7× faster | 2 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 1024 × 128 | 12.42 ms | 5.31 ms | 295 µs | 18.0× faster | 2 on gpu, 0 on cpu, 2 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 1 × 32 | cpu-1 | 0.1 µs | 0.4 µs | 1.9 µs | kernels 1.5 µs, store 0.1 µs, rest 0.3 µs | 0.0 µs | – | 0.2 µs |
| 1 × 32 | cpu | 0.2 µs | 0.4 µs | 1.9 µs | kernels 1.4 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 1 × 32 | gpu | 0.5 µs | 0.9 µs | 44 µs | upload 3.6 µs, record 2.7 µs, submit 34 µs, download 0.1 µs, rest 3.2 µs | 75 µs | 10 µs | 0.7 µs |
| 16 × 32 | cpu-1 | 0.2 µs | 0.4 µs | 15 µs | kernels 15 µs, store 0.1 µs, rest 0.3 µs | 0.0 µs | – | 0.2 µs |
| 16 × 32 | cpu | 0.3 µs | 0.6 µs | 11 µs | kernels 10 µs, store 0.1 µs, rest 0.6 µs | 0.0 µs | – | 0.3 µs |
| 16 × 32 | gpu | 0.4 µs | 0.9 µs | 45 µs | upload 3.6 µs, record 2.7 µs, submit 35 µs, download 0.1 µs, rest 3.4 µs | 78 µs | 14 µs | 0.7 µs |
| 256 × 32 | cpu-1 | 0.3 µs | 0.7 µs | 378 µs | kernels 378 µs, store 0.2 µs, rest 0.7 µs | 0.0 µs | – | 0.3 µs |
| 256 × 32 | cpu | 0.4 µs | 1.0 µs | 295 µs | kernels 294 µs, store 0.2 µs, rest 0.9 µs | 0.0 µs | – | 0.5 µs |
| 256 × 32 | gpu | 0.5 µs | 0.9 µs | 47 µs | upload 3.8 µs, record 2.7 µs, submit 36 µs, download 0.1 µs, rest 4.5 µs | 90 µs | 24 µs | 0.7 µs |
| 4096 × 32 | cpu-1 | 1.6 µs | 3.8 µs | 12.41 ms | kernels 12.41 ms, store 0.8 µs, rest 3.1 µs | 0.0 µs | – | 1.4 µs |
| 4096 × 32 | cpu | 2.2 µs | 4.2 µs | 6.57 ms | kernels 6.57 ms, store 0.7 µs, rest 3.6 µs | 0.0 µs | – | 2.0 µs |
| 4096 × 32 | gpu | 0.6 µs | 1.1 µs | 70 µs | upload 5.2 µs, record 3.3 µs, submit 43 µs, download 0.1 µs, rest 17 µs | 235 µs | 160 µs | 0.9 µs |
| 1 × 128 | cpu-1 | 0.2 µs | 0.6 µs | 5.7 µs | kernels 5.1 µs, store 0.1 µs, rest 0.5 µs | 0.0 µs | – | 0.2 µs |
| 1 × 128 | cpu | 0.2 µs | 0.4 µs | 5.5 µs | kernels 5.0 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 1 × 128 | gpu | 0.5 µs | 0.9 µs | 44 µs | upload 3.6 µs, record 2.6 µs, submit 34 µs, download 0.1 µs, rest 3.3 µs | 74 µs | 12 µs | 0.7 µs |
| 16 × 128 | cpu-1 | 0.2 µs | 0.5 µs | 62 µs | kernels 62 µs, store 0.1 µs, rest 0.5 µs | 0.0 µs | – | 0.2 µs |
| 16 × 128 | cpu | 0.4 µs | 0.9 µs | 66 µs | kernels 65 µs, store 0.1 µs, rest 0.8 µs | 0.0 µs | – | 0.4 µs |
| 16 × 128 | gpu | 0.5 µs | 0.8 µs | 44 µs | upload 3.6 µs, record 2.6 µs, submit 34 µs, download 0.1 µs, rest 3.5 µs | 78 µs | 15 µs | 0.7 µs |
| 256 × 128 | cpu-1 | 0.4 µs | 1.1 µs | 1.82 ms | kernels 1.82 ms, store 0.2 µs, rest 0.9 µs | 0.0 µs | – | 0.3 µs |
| 256 × 128 | cpu | 0.7 µs | 1.6 µs | 1.26 ms | kernels 1.25 ms, store 0.3 µs, rest 1.1 µs | 0.0 µs | – | 0.8 µs |
| 256 × 128 | gpu | 0.5 µs | 0.9 µs | 47 µs | upload 3.8 µs, record 2.8 µs, submit 36 µs, download 0.1 µs, rest 4.6 µs | 115 µs | 47 µs | 0.7 µs |
| 1024 × 128 | cpu-1 | 1.2 µs | 3.6 µs | 12.42 ms | kernels 12.41 ms, store 0.6 µs, rest 2.9 µs | 0.0 µs | – | 1.4 µs |
| 1024 × 128 | cpu | 2.6 µs | 5.0 µs | 5.30 ms | kernels 5.29 ms, store 0.7 µs, rest 4.2 µs | 0.0 µs | – | 2.2 µs |
| 1024 × 128 | gpu | 0.6 µs | 1.1 µs | 59 µs | upload 4.7 µs, record 3.3 µs, submit 42 µs, download 0.1 µs, rest 7.9 µs | 231 µs | 157 µs | 0.9 µs |

## sweep square

Sweep of a square curve along the curves, the square changes.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 1 × 32 | 8.8 µs | 11 µs | 164 µs | 15.5× slower | 2 on gpu, 0 on cpu, 3 passes, 0 downloads |
| 16 × 32 | 60 µs | 107 µs | 172 µs | 1.6× slower | 2 on gpu, 0 on cpu, 3 passes, 0 downloads |
| 256 × 32 | 1.92 ms | 1.77 ms | 230 µs | 7.7× faster | 2 on gpu, 0 on cpu, 3 passes, 0 downloads |
| 4096 × 32 | 65.27 ms | 57.97 ms | 953 µs | 60.8× faster | 2 on gpu, 0 on cpu, 3 passes, 0 downloads |
| 1 × 128 | 19 µs | 22 µs | 166 µs | 7.5× slower | 2 on gpu, 0 on cpu, 3 passes, 0 downloads |
| 16 × 128 | 468 µs | 493 µs | 182 µs | 2.7× faster | 2 on gpu, 0 on cpu, 3 passes, 0 downloads |
| 256 × 128 | 9.06 ms | 7.84 ms | 394 µs | 19.9× faster | 2 on gpu, 0 on cpu, 3 passes, 0 downloads |
| 1024 × 128 | 56.28 ms | 40.53 ms | 951 µs | 42.6× faster | 2 on gpu, 0 on cpu, 3 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 1 × 32 | cpu-1 | 0.2 µs | 0.4 µs | 8.2 µs | kernels 7.9 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 1 × 32 | cpu | 0.2 µs | 0.4 µs | 9.9 µs | kernels 9.4 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 1 × 32 | gpu | 0.5 µs | 0.9 µs | 52 µs | upload 4.7 µs, record 3.8 µs, submit 39 µs, download 0.1 µs, rest 4.4 µs | 111 µs | 44 µs | 0.9 µs |
| 16 × 32 | cpu-1 | 0.3 µs | 0.5 µs | 60 µs | kernels 59 µs, store 0.1 µs, rest 0.5 µs | 0.0 µs | – | 0.2 µs |
| 16 × 32 | cpu | 0.5 µs | 1.2 µs | 104 µs | kernels 103 µs, store 0.2 µs, rest 1.1 µs | 0.0 µs | – | 0.6 µs |
| 16 × 32 | gpu | 0.5 µs | 0.9 µs | 53 µs | upload 4.7 µs, record 4.0 µs, submit 40 µs, download 0.1 µs, rest 4.9 µs | 116 µs | 48 µs | 0.9 µs |
| 256 × 32 | cpu-1 | 0.7 µs | 1.6 µs | 1.91 ms | kernels 1.91 ms, store 0.2 µs, rest 1.3 µs | 0.0 µs | – | 0.7 µs |
| 256 × 32 | cpu | 0.8 µs | 1.9 µs | 1.77 ms | kernels 1.76 ms, store 0.3 µs, rest 1.4 µs | 0.0 µs | – | 1.2 µs |
| 256 × 32 | gpu | 0.6 µs | 0.9 µs | 56 µs | upload 5.0 µs, record 4.1 µs, submit 41 µs, download 0.1 µs, rest 6.0 µs | 172 µs | 96 µs | 0.9 µs |
| 4096 × 32 | cpu-1 | 4.4 µs | 7.3 µs | 65.26 ms | kernels 65.25 ms, store 1.8 µs, rest 6.5 µs | 0.1 µs | – | 3.7 µs |
| 4096 × 32 | cpu | 4.7 µs | 8.5 µs | 57.96 ms | kernels 57.96 ms, store 2.1 µs, rest 7.2 µs | 0.1 µs | – | 3.5 µs |
| 4096 × 32 | gpu | 0.8 µs | 1.3 µs | 84 µs | upload 7.2 µs, record 4.9 µs, submit 52 µs, download 0.2 µs, rest 20 µs | 857 µs | 610 µs | 1.2 µs |
| 1 × 128 | cpu-1 | 0.2 µs | 0.4 µs | 18 µs | kernels 18 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 1 × 128 | cpu | 0.2 µs | 0.6 µs | 21 µs | kernels 21 µs, store 0.1 µs, rest 0.5 µs | 0.0 µs | – | 0.3 µs |
| 1 × 128 | gpu | 0.6 µs | 0.9 µs | 53 µs | upload 4.7 µs, record 4.0 µs, submit 40 µs, download 0.1 µs, rest 4.6 µs | 111 µs | 45 µs | 0.9 µs |
| 16 × 128 | cpu-1 | 0.3 µs | 0.6 µs | 468 µs | kernels 466 µs, store 0.2 µs, rest 0.7 µs | 0.0 µs | – | 0.2 µs |
| 16 × 128 | cpu | 0.6 µs | 1.1 µs | 491 µs | kernels 489 µs, store 0.2 µs, rest 1.1 µs | 0.0 µs | – | 0.7 µs |
| 16 × 128 | gpu | 0.5 µs | 0.9 µs | 53 µs | upload 4.7 µs, record 3.9 µs, submit 40 µs, download 0.1 µs, rest 4.7 µs | 127 µs | 57 µs | 0.8 µs |
| 256 × 128 | cpu-1 | 2.7 µs | 5.3 µs | 9.05 ms | kernels 9.05 ms, store 1.0 µs, rest 5.3 µs | 0.0 µs | – | 2.0 µs |
| 256 × 128 | cpu | 2.0 µs | 4.0 µs | 7.83 ms | kernels 7.83 ms, store 0.7 µs, rest 3.9 µs | 0.0 µs | – | 2.4 µs |
| 256 × 128 | gpu | 0.6 µs | 0.9 µs | 56 µs | upload 5.1 µs, record 4.1 µs, submit 41 µs, download 0.2 µs, rest 5.8 µs | 334 µs | 258 µs | 0.9 µs |
| 1024 × 128 | cpu-1 | 4.2 µs | 7.6 µs | 56.26 ms | kernels 56.25 ms, store 2.1 µs, rest 7.6 µs | 0.0 µs | – | 4.2 µs |
| 1024 × 128 | cpu | 2.3 µs | 4.4 µs | 40.52 ms | kernels 40.51 ms, store 1.1 µs, rest 3.9 µs | 0.0 µs | – | 2.4 µs |
| 1024 × 128 | gpu | 0.8 µs | 1.3 µs | 74 µs | upload 6.5 µs, record 4.9 µs, submit 52 µs, download 0.2 µs, rest 10 µs | 863 µs | 603 µs | 1.2 µs |

## sample

Sample Curve, 64 frames per curve at places which change.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 1 × 32 | 10 µs | 10 µs | 109 µs | 10.4× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 16 × 32 | 158 µs | 40 µs | 108 µs | 2.7× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 256 × 32 | 2.57 ms | 340 µs | 112 µs | 3.0× faster | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 4096 × 32 | 43.79 ms | 7.11 ms | 192 µs | 37.1× faster | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 1 × 128 | 10 µs | 13 µs | 109 µs | 8.5× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 16 × 128 | 160 µs | 42 µs | 108 µs | 2.6× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 256 × 128 | 2.61 ms | 350 µs | 112 µs | 3.1× faster | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 1024 × 128 | 10.95 ms | 1.75 ms | 157 µs | 11.2× faster | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 1 × 32 | cpu-1 | 0.2 µs | 0.3 µs | 10 µs | kernels 9.8 µs, rest 0.3 µs | 0.0 µs | – | 0.1 µs |
| 1 × 32 | cpu | 0.2 µs | 0.3 µs | 10 µs | kernels 9.8 µs, rest 0.3 µs | 0.0 µs | – | 0.1 µs |
| 1 × 32 | gpu | 0.5 µs | 0.7 µs | 38 µs | upload 3.5 µs, record 1.5 µs, submit 30 µs, rest 2.4 µs | 70 µs | 11 µs | 0.6 µs |
| 16 × 32 | cpu-1 | 0.2 µs | 0.3 µs | 157 µs | kernels 157 µs, store 0.1 µs, rest 0.3 µs | 0.0 µs | – | 0.1 µs |
| 16 × 32 | cpu | 0.3 µs | 0.6 µs | 39 µs | kernels 39 µs, store 0.1 µs, rest 0.5 µs | 0.0 µs | – | 0.3 µs |
| 16 × 32 | gpu | 0.5 µs | 0.7 µs | 38 µs | upload 3.7 µs, record 1.6 µs, submit 30 µs, rest 2.5 µs | 68 µs | 10 µs | 0.6 µs |
| 256 × 32 | cpu-1 | 0.3 µs | 0.6 µs | 2.57 ms | kernels 2.57 ms, store 0.1 µs, rest 0.5 µs | 0.0 µs | – | 0.2 µs |
| 256 × 32 | cpu | 0.4 µs | 0.6 µs | 340 µs | kernels 339 µs, store 0.1 µs, rest 0.6 µs | 0.0 µs | – | 0.4 µs |
| 256 × 32 | gpu | 0.5 µs | 0.7 µs | 39 µs | upload 3.5 µs, record 1.5 µs, submit 30 µs, download 0.1 µs, rest 3.5 µs | 72 µs | 12 µs | 0.6 µs |
| 4096 × 32 | cpu-1 | 5.7 µs | 9.5 µs | 43.78 ms | kernels 43.77 ms, store 1.4 µs, rest 7.7 µs | 0.0 µs | – | 3.0 µs |
| 4096 × 32 | cpu | 2.4 µs | 4.5 µs | 7.11 ms | kernels 7.10 ms, store 0.8 µs, rest 4.1 µs | 0.0 µs | – | 2.2 µs |
| 4096 × 32 | gpu | 0.5 µs | 0.7 µs | 52 µs | upload 4.5 µs, record 1.6 µs, submit 32 µs, rest 14 µs | 137 µs | 73 µs | 0.6 µs |
| 1 × 128 | cpu-1 | 0.2 µs | 0.3 µs | 9.9 µs | kernels 9.6 µs, rest 0.2 µs | 0.0 µs | – | 0.1 µs |
| 1 × 128 | cpu | 0.2 µs | 0.4 µs | 12 µs | kernels 12 µs, rest 0.3 µs | 0.0 µs | – | 0.2 µs |
| 1 × 128 | gpu | 0.5 µs | 0.7 µs | 37 µs | upload 3.5 µs, record 1.6 µs, submit 30 µs, rest 2.3 µs | 70 µs | 11 µs | 0.6 µs |
| 16 × 128 | cpu-1 | 0.2 µs | 0.3 µs | 160 µs | kernels 160 µs, store 0.1 µs, rest 0.3 µs | 0.0 µs | – | 0.1 µs |
| 16 × 128 | cpu | 0.3 µs | 0.5 µs | 41 µs | kernels 40 µs, store 0.1 µs, rest 0.5 µs | 0.0 µs | – | 0.3 µs |
| 16 × 128 | gpu | 0.5 µs | 0.7 µs | 38 µs | upload 3.6 µs, record 1.6 µs, submit 30 µs, rest 2.5 µs | 68 µs | 11 µs | 0.6 µs |
| 256 × 128 | cpu-1 | 0.3 µs | 0.6 µs | 2.61 ms | kernels 2.61 ms, store 0.1 µs, rest 0.6 µs | 0.0 µs | – | 0.2 µs |
| 256 × 128 | cpu | 0.4 µs | 0.6 µs | 348 µs | kernels 348 µs, store 0.1 µs, rest 0.6 µs | 0.0 µs | – | 0.3 µs |
| 256 × 128 | gpu | 0.5 µs | 0.7 µs | 39 µs | upload 3.6 µs, record 1.6 µs, submit 31 µs, download 0.1 µs, rest 3.5 µs | 72 µs | 14 µs | 0.6 µs |
| 1024 × 128 | cpu-1 | 0.9 µs | 1.5 µs | 10.95 ms | kernels 10.94 ms, store 0.4 µs, rest 2.2 µs | 0.0 µs | – | 0.6 µs |
| 1024 × 128 | cpu | 0.7 µs | 1.2 µs | 1.75 ms | kernels 1.75 ms, store 0.3 µs, rest 1.2 µs | 0.0 µs | – | 0.5 µs |
| 1024 × 128 | gpu | 0.5 µs | 0.7 µs | 42 µs | upload 3.8 µs, record 1.6 µs, submit 32 µs, download 0.1 µs, rest 5.5 µs | 112 µs | 45 µs | 0.6 µs |

## chain

NURBS, Translate, a Sweep of a circle and Sample Curve, the control points move.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 1 × 32 | 44 µs | 78 µs | 243 µs | 3.1× slower | 4 on gpu, 0 on cpu, 5 passes, 0 downloads |
| 16 × 32 | 670 µs | 124 µs | 255 µs | 2.1× slower | 4 on gpu, 0 on cpu, 5 passes, 0 downloads |
| 256 × 32 | 10.96 ms | 1.46 ms | 314 µs | 4.6× faster | 4 on gpu, 0 on cpu, 5 passes, 0 downloads |
| 4096 × 32 | 180.12 ms | 27.20 ms | 1.29 ms | 21.0× faster | 4 on gpu, 0 on cpu, 5 passes, 0 downloads |
| 1 × 128 | 147 µs | 218 µs | 287 µs | 1.3× slower | 4 on gpu, 0 on cpu, 5 passes, 0 downloads |
| 16 × 128 | 2.33 ms | 383 µs | 315 µs | 1.2× faster | 4 on gpu, 0 on cpu, 5 passes, 0 downloads |
| 256 × 128 | 39.05 ms | 5.67 ms | 585 µs | 9.7× faster | 4 on gpu, 0 on cpu, 5 passes, 0 downloads |
| 1024 × 128 | 157.86 ms | 23.63 ms | 1.34 ms | 17.6× faster | 4 on gpu, 0 on cpu, 5 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 1 × 32 | cpu-1 | 0.2 µs | 0.7 µs | 43 µs | kernels 42 µs, store 0.2 µs, rest 0.6 µs | 0.0 µs | – | 0.3 µs |
| 1 × 32 | cpu | 0.4 µs | 1.2 µs | 77 µs | kernels 76 µs, store 0.2 µs, rest 1.0 µs | 0.0 µs | – | 0.7 µs |
| 1 × 32 | gpu | 0.6 µs | 1.3 µs | 67 µs | upload 5.6 µs, record 6.5 µs, submit 48 µs, download 0.2 µs, rest 7.3 µs | 173 µs | 94 µs | 1.0 µs |
| 16 × 32 | cpu-1 | 0.6 µs | 0.8 µs | 668 µs | kernels 667 µs, store 0.2 µs, rest 0.8 µs | 0.0 µs | – | 0.4 µs |
| 16 × 32 | cpu | 1.1 µs | 1.3 µs | 121 µs | kernels 120 µs, store 0.3 µs, rest 1.2 µs | 0.0 µs | – | 0.7 µs |
| 16 × 32 | gpu | 1.0 µs | 1.3 µs | 70 µs | upload 6.0 µs, record 6.5 µs, submit 48 µs, download 0.2 µs, rest 8.9 µs | 182 µs | 104 µs | 1.0 µs |
| 256 × 32 | cpu-1 | 7.8 µs | 1.5 µs | 10.95 ms | kernels 10.95 ms, store 0.7 µs, rest 1.8 µs | 0.0 µs | – | 0.7 µs |
| 256 × 32 | cpu | 6.9 µs | 2.0 µs | 1.45 ms | kernels 1.44 ms, store 0.6 µs, rest 2.2 µs | 0.0 µs | – | 1.2 µs |
| 256 × 32 | gpu | 6.2 µs | 1.4 µs | 91 µs | upload 17 µs, record 6.2 µs, submit 50 µs, download 0.2 µs, rest 16 µs | 216 µs | 132 µs | 1.6 µs |
| 4096 × 32 | cpu-1 | 162 µs | 6.4 µs | 179.95 ms | kernels 179.93 ms, store 4.3 µs, rest 14 µs | 0.0 µs | – | 4.6 µs |
| 4096 × 32 | cpu | 155 µs | 5.3 µs | 27.04 ms | kernels 27.02 ms, store 3.0 µs, rest 11 µs | 0.0 µs | – | 4.2 µs |
| 4096 × 32 | gpu | 124 µs | 2.0 µs | 315 µs | upload 138 µs, record 7.2 µs, submit 64 µs, download 0.2 µs, rest 105 µs | 838 µs | 652 µs | 1.3 µs |
| 1 × 128 | cpu-1 | 0.3 µs | 0.6 µs | 146 µs | kernels 145 µs, store 0.1 µs, rest 0.7 µs | 0.0 µs | – | 0.3 µs |
| 1 × 128 | cpu | 0.5 µs | 1.1 µs | 217 µs | kernels 215 µs, store 0.3 µs, rest 1.2 µs | 0.0 µs | – | 0.7 µs |
| 1 × 128 | gpu | 0.7 µs | 1.3 µs | 67 µs | upload 5.6 µs, record 6.5 µs, submit 48 µs, download 0.2 µs, rest 7.4 µs | 217 µs | 146 µs | 1.0 µs |
| 16 × 128 | cpu-1 | 1.7 µs | 1.0 µs | 2.32 ms | kernels 2.32 ms, store 0.3 µs, rest 1.0 µs | 0.0 µs | – | 0.4 µs |
| 16 × 128 | cpu | 2.4 µs | 1.4 µs | 379 µs | kernels 377 µs, store 0.4 µs, rest 1.9 µs | 0.0 µs | – | 1.1 µs |
| 16 × 128 | gpu | 2.1 µs | 1.3 µs | 75 µs | upload 8.7 µs, record 6.6 µs, submit 50 µs, download 0.2 µs, rest 9.7 µs | 234 µs | 160 µs | 1.4 µs |
| 256 × 128 | cpu-1 | 42 µs | 4.5 µs | 39.01 ms | kernels 39.00 ms, store 1.3 µs, rest 5.7 µs | 0.0 µs | – | 1.9 µs |
| 256 × 128 | cpu | 40 µs | 3.5 µs | 5.63 ms | kernels 5.63 ms, store 1.2 µs, rest 4.4 µs | 0.0 µs | – | 1.8 µs |
| 256 × 128 | gpu | 26 µs | 1.6 µs | 123 µs | upload 42 µs, record 6.5 µs, submit 53 µs, download 0.2 µs, rest 22 µs | 433 µs | 269 µs | 1.5 µs |
| 1024 × 128 | cpu-1 | 156 µs | 5.6 µs | 157.70 ms | kernels 157.69 ms, store 3.4 µs, rest 9.6 µs | 0.0 µs | – | 2.4 µs |
| 1024 × 128 | cpu | 159 µs | 5.7 µs | 23.42 ms | kernels 23.40 ms, store 2.2 µs, rest 10 µs | 0.0 µs | – | 2.8 µs |
| 1024 × 128 | gpu | 127 µs | 2.0 µs | 272 µs | upload 137 µs, record 7.2 µs, submit 67 µs, download 0.2 µs, rest 60 µs | 920 µs | 738 µs | 1.3 µs |

## instances

A ring of 10 patches put onto 64 frames along every curve by reference, the control points move.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 1 × 32 | 42 µs | 84 µs | 226 µs | 2.7× slower | 3 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 16 × 32 | 668 µs | 172 µs | 238 µs | 1.4× slower | 3 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 256 × 32 | 10.66 ms | 1.41 ms | 289 µs | 4.9× faster | 3 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 1024 × 32 | 43.97 ms | 6.01 ms | 509 µs | 11.8× faster | 3 on gpu, 0 on cpu, 4 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 1 × 32 | cpu-1 | 0.2 µs | 0.6 µs | 41 µs | kernels 41 µs, store 0.1 µs, rest 0.5 µs | 0.0 µs | – | 0.3 µs |
| 1 × 32 | cpu | 0.4 µs | 1.1 µs | 82 µs | kernels 81 µs, store 0.1 µs, rest 0.8 µs | 0.0 µs | – | 0.8 µs |
| 1 × 32 | gpu | 0.6 µs | 1.3 µs | 63 µs | upload 7.3 µs, record 5.1 µs, submit 44 µs, download 0.2 µs, rest 6.6 µs | 161 µs | 83 µs | 1.2 µs |
| 16 × 32 | cpu-1 | 0.6 µs | 0.8 µs | 667 µs | kernels 666 µs, store 0.2 µs, rest 0.6 µs | 0.0 µs | – | 0.4 µs |
| 16 × 32 | cpu | 0.9 µs | 1.1 µs | 169 µs | kernels 168 µs, store 0.2 µs, rest 1.1 µs | 0.0 µs | – | 0.7 µs |
| 16 × 32 | gpu | 0.9 µs | 1.3 µs | 65 µs | upload 7.9 µs, record 5.0 µs, submit 44 µs, download 0.2 µs, rest 8.1 µs | 171 µs | 91 µs | 1.2 µs |
| 256 × 32 | cpu-1 | 7.9 µs | 1.3 µs | 10.66 ms | kernels 10.65 ms, store 0.3 µs, rest 1.0 µs | 0.0 µs | – | 0.7 µs |
| 256 × 32 | cpu | 7.2 µs | 1.9 µs | 1.39 ms | kernels 1.39 ms, store 0.4 µs, rest 1.6 µs | 0.0 µs | – | 1.2 µs |
| 256 × 32 | gpu | 6.1 µs | 1.4 µs | 91 µs | upload 22 µs, record 5.2 µs, submit 46 µs, download 0.2 µs, rest 17 µs | 189 µs | 106 µs | 1.6 µs |
| 1024 × 32 | cpu-1 | 40 µs | 4.4 µs | 43.93 ms | kernels 43.92 ms, store 1.5 µs, rest 6.2 µs | 0.0 µs | – | 4.5 µs |
| 1024 × 32 | cpu | 35 µs | 2.9 µs | 5.98 ms | kernels 5.98 ms, store 1.0 µs, rest 3.2 µs | 0.0 µs | – | 1.6 µs |
| 1024 × 32 | gpu | 24 µs | 1.7 µs | 154 µs | upload 54 µs, record 5.7 µs, submit 51 µs, download 0.2 µs, rest 43 µs | 326 µs | 163 µs | 1.3 µs |

## instances realized

The rings of `instances`, copied to where each one is.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 1 × 32 | 51 µs | 102 µs | 265 µs | 2.6× slower | 4 on gpu, 0 on cpu, 6 passes, 0 downloads |
| 16 × 32 | 792 µs | 286 µs | 280 µs | 1.0× faster | 4 on gpu, 0 on cpu, 6 passes, 0 downloads |
| 256 × 32 | 12.30 ms | 2.75 ms | 506 µs | 5.4× faster | 4 on gpu, 0 on cpu, 6 passes, 0 downloads |
| 1024 × 32 | 52.90 ms | 13.05 ms | 1.28 ms | 10.2× faster | 4 on gpu, 0 on cpu, 6 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 1 × 32 | cpu-1 | 0.2 µs | 0.7 µs | 50 µs | kernels 50 µs, store 0.2 µs, rest 0.6 µs | 0.0 µs | – | 0.4 µs |
| 1 × 32 | cpu | 0.5 µs | 1.3 µs | 100 µs | kernels 98 µs, store 0.3 µs, rest 1.2 µs | 0.0 µs | – | 1.0 µs |
| 1 × 32 | gpu | 0.7 µs | 1.4 µs | 79 µs | upload 7.8 µs, record 7.5 µs, submit 54 µs, download 0.2 µs, rest 8.8 µs | 184 µs | 91 µs | 1.6 µs |
| 16 × 32 | cpu-1 | 0.6 µs | 1.1 µs | 790 µs | kernels 788 µs, store 0.3 µs, rest 1.0 µs | 0.0 µs | – | 0.6 µs |
| 16 × 32 | cpu | 1.3 µs | 1.9 µs | 283 µs | kernels 280 µs, store 0.4 µs, rest 1.9 µs | 0.0 µs | – | 1.4 µs |
| 16 × 32 | gpu | 1.0 µs | 1.4 µs | 79 µs | upload 8.3 µs, record 7.4 µs, submit 53 µs, download 0.2 µs, rest 9.8 µs | 198 µs | 109 µs | 1.5 µs |
| 256 × 32 | cpu-1 | 12 µs | 2.4 µs | 12.28 ms | kernels 12.28 ms, store 0.7 µs, rest 2.1 µs | 0.0 µs | – | 1.7 µs |
| 256 × 32 | cpu | 11 µs | 2.8 µs | 2.73 ms | kernels 2.73 ms, store 0.8 µs, rest 3.0 µs | 0.0 µs | – | 3.5 µs |
| 256 × 32 | gpu | 6.7 µs | 1.6 µs | 113 µs | upload 23 µs, record 8.0 µs, submit 60 µs, download 0.2 µs, rest 22 µs | 383 µs | 294 µs | 2.2 µs |
| 1024 × 32 | cpu-1 | 50 µs | 7.1 µs | 52.84 ms | kernels 52.83 ms, store 3.2 µs, rest 8.9 µs | 0.0 µs | – | 4.5 µs |
| 1024 × 32 | cpu | 58 µs | 8.4 µs | 12.98 ms | kernels 12.97 ms, store 2.8 µs, rest 10 µs | 0.0 µs | – | 6.0 µs |
| 1024 × 32 | gpu | 25 µs | 2.0 µs | 183 µs | upload 57 µs, record 8.6 µs, submit 68 µs, download 0.3 µs, rest 49 µs | 1.07 ms | 905 µs | 2.2 µs |

## for each

NURBS and Translate for every curve on its own, the control points of one curve move.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 16 × 8 | 10 µs | 17 µs | 226 µs | 13.0× slower | 2 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 256 × 8 | 45 µs | 47 µs | 265 µs | 5.6× slower | 2 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 4096 × 8 | 670 µs | 665 µs | 976 µs | 1.5× slower | 2 on gpu, 0 on cpu, 5 passes, 0 downloads |
| 16384 × 8 | 3.70 ms | 3.76 ms | 3.66 ms | 1.0× faster | 2 on gpu, 0 on cpu, 9 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 16 × 8 | cpu-1 | 0.3 µs | 0.3 µs | 9.5 µs | kernels 5.9 µs, store 0.1 µs, rest 3.5 µs | 0.0 µs | – | 0.4 µs |
| 16 × 8 | cpu | 0.3 µs | 0.3 µs | 16 µs | kernels 10 µs, store 0.1 µs, rest 3.8 µs | 0.0 µs | – | 0.4 µs |
| 16 × 8 | gpu | 0.7 µs | 0.9 µs | 74 µs | upload 3.7 µs, record 6.6 µs, submit 54 µs, download 0.1 µs, rest 10 µs | 147 µs | 47 µs | 1.3 µs |
| 256 × 8 | cpu-1 | 1.7 µs | 0.4 µs | 42 µs | kernels 6.2 µs, store 0.1 µs, rest 36 µs | 0.0 µs | – | 1.9 µs |
| 256 × 8 | cpu | 1.7 µs | 0.4 µs | 45 µs | kernels 8.9 µs, store 0.1 µs, rest 36 µs | 0.0 µs | – | 1.9 µs |
| 256 × 8 | gpu | 2.2 µs | 0.9 µs | 114 µs | upload 6.5 µs, record 6.8 µs, submit 56 µs, download 0.1 µs, rest 44 µs | 146 µs | 47 µs | 3.3 µs |
| 4096 × 8 | cpu-1 | 24 µs | 0.6 µs | 645 µs | kernels 7.0 µs, store 0.1 µs, rest 638 µs | 0.0 µs | – | 32 µs |
| 4096 × 8 | cpu | 24 µs | 0.6 µs | 641 µs | kernels 10 µs, store 0.1 µs, rest 630 µs | 0.0 µs | – | 32 µs |
| 4096 × 8 | gpu | 33 µs | 1.2 µs | 757 µs | upload 41 µs, record 14 µs, submit 72 µs, download 0.1 µs, rest 631 µs | 184 µs | 54 µs | 40 µs |
| 16384 × 8 | cpu-1 | 167 µs | 1.7 µs | 3.53 ms | kernels 10 µs, store 0.2 µs, rest 3.52 ms | 0.0 µs | – | 291 µs |
| 16384 × 8 | cpu | 162 µs | 1.6 µs | 3.58 ms | kernels 14 µs, store 0.2 µs, rest 3.56 ms | 0.0 µs | – | 300 µs |
| 16384 × 8 | gpu | 154 µs | 1.9 µs | 3.37 ms | upload 123 µs, record 38 µs, submit 164 µs, download 0.2 µs, rest 3.04 ms | 130 µs | 78 µs | 227 µs |

## for each, all

NURBS and Translate for every curve on its own, the offset of all of them changes.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 16 × 8 | 14 µs | 55 µs | 204 µs | 3.7× slower | 16 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 256 × 8 | 136 µs | 567 µs | 257 µs | 2.2× faster | 256 on gpu, 0 on cpu, 2 passes, 0 downloads |
| 4096 × 8 | 2.53 ms | 8.97 ms | 1.89 ms | 4.7× faster | 4096 on gpu, 0 on cpu, 6 passes, 0 downloads |
| 16384 × 8 | 16.29 ms | 43.57 ms | 9.46 ms | 4.6× faster | 16384 on gpu, 0 on cpu, 19 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 16 × 8 | cpu-1 | 0.3 µs | 0.5 µs | 13 µs | kernels 2.3 µs, store 0.6 µs, rest 10 µs | 0.0 µs | – | 1.5 µs |
| 16 × 8 | cpu | 0.5 µs | 0.7 µs | 52 µs | kernels 36 µs, store 1.3 µs, rest 14 µs | 0.0 µs | – | 2.3 µs |
| 16 × 8 | gpu | 0.9 µs | 1.1 µs | 92 µs | upload 7.0 µs, record 5.4 µs, submit 63 µs, download 0.1 µs, rest 16 µs | 108 µs | 2.5 µs | 2.8 µs |
| 256 × 8 | cpu-1 | 0.3 µs | 0.5 µs | 135 µs | kernels 30 µs, store 9.0 µs, rest 93 µs | 0.0 µs | – | 22 µs |
| 256 × 8 | cpu | 0.6 µs | 0.9 µs | 566 µs | kernels 404 µs, store 17 µs, rest 141 µs | 0.0 µs | – | 36 µs |
| 256 × 8 | gpu | 0.6 µs | 0.9 µs | 162 µs | upload 4.2 µs, record 5.2 µs, submit 51 µs, rest 101 µs | 92 µs | 3.5 µs | 34 µs |
| 4096 × 8 | cpu-1 | 0.4 µs | 0.6 µs | 2.53 ms | kernels 748 µs, store 171 µs, rest 1.62 ms | 0.0 µs | – | 637 µs |
| 4096 × 8 | cpu | 1.3 µs | 1.5 µs | 8.96 ms | kernels 6.53 ms, store 294 µs, rest 2.18 ms | 0.0 µs | – | 700 µs |
| 4096 × 8 | gpu | 0.8 µs | 1.1 µs | 1.81 ms | upload 8.1 µs, record 38 µs, submit 107 µs, download 0.1 µs, rest 1.66 ms | 67 µs | 28 µs | 379 µs |
| 16384 × 8 | cpu-1 | 1.9 µs | 2.7 µs | 16.28 ms | kernels 4.47 ms, store 746 µs, rest 11.31 ms | 0.0 µs | – | 4.53 ms |
| 16384 × 8 | cpu | 2.2 µs | 2.9 µs | 43.56 ms | kernels 28.26 ms, store 1.16 ms, rest 12.85 ms | 0.0 µs | – | 3.46 ms |
| 16384 × 8 | gpu | 1.8 µs | 1.9 µs | 9.27 ms | upload 36 µs, record 218 µs, submit 296 µs, download 0.1 µs, rest 8.72 ms | 194 µs | 104 µs | 3.19 ms |

## mesh

Mesh of a swept circle, the tolerance changes.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 1 × 32 | 741 µs | 88 µs | 103 µs | 1.2× slower | 0 on gpu, 1 on cpu, 0 passes, 0 downloads |
| 16 × 32 | 11.55 ms | 1.55 ms | 1.61 ms | 1.0× slower | 0 on gpu, 1 on cpu, 0 passes, 0 downloads |
| 64 × 32 | 46.62 ms | 6.17 ms | 6.70 ms | 1.1× slower | 0 on gpu, 1 on cpu, 0 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 1 × 32 | cpu-1 | 0.2 µs | 0.4 µs | 741 µs | kernels 740 µs, store 0.1 µs, rest 0.3 µs | 0.0 µs | – | 0.2 µs |
| 1 × 32 | cpu | 0.3 µs | 0.6 µs | 87 µs | kernels 86 µs, store 0.1 µs, rest 0.5 µs | 0.0 µs | – | 0.5 µs |
| 1 × 32 | gpu | 0.4 µs | 0.8 µs | 98 µs | cpu 97 µs, rest 1.1 µs | 3.7 µs | 0.0 µs | 0.5 µs |
| 16 × 32 | cpu-1 | 0.3 µs | 0.7 µs | 11.55 ms | kernels 11.55 ms, store 0.2 µs, rest 0.7 µs | 0.0 µs | – | 0.5 µs |
| 16 × 32 | cpu | 0.9 µs | 1.5 µs | 1.55 ms | kernels 1.55 ms, store 0.2 µs, rest 1.4 µs | 0.0 µs | – | 1.1 µs |
| 16 × 32 | gpu | 0.8 µs | 1.5 µs | 1.60 ms | download 0.1 µs, cpu 1.60 ms, rest 1.7 µs | 8.2 µs | 0.0 µs | 1.1 µs |
| 64 × 32 | cpu-1 | 1.2 µs | 2.6 µs | 46.61 ms | kernels 46.61 ms, store 0.7 µs, rest 2.4 µs | 0.0 µs | – | 1.4 µs |
| 64 × 32 | cpu | 1.3 µs | 2.2 µs | 6.17 ms | kernels 6.17 ms, store 0.5 µs, rest 2.1 µs | 0.0 µs | – | 1.6 µs |
| 64 × 32 | gpu | 1.8 µs | 3.0 µs | 6.69 ms | submit 0.1 µs, download 0.1 µs, cpu 6.68 ms, rest 4.2 µs | 15 µs | 0.0 µs | 2.2 µs |

## fence

The picket fence of the editor, with as many pickets, gets a little longer.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 10 × 1 | 25 µs | 108 µs | 695 µs | 6.5× slower | 18 on gpu, 7 on cpu, 8 passes, 4 downloads |
| 100 × 1 | 46 µs | 249 µs | 688 µs | 2.8× slower | 18 on gpu, 7 on cpu, 8 passes, 4 downloads |
| 1000 × 1 | 279 µs | 732 µs | 938 µs | 1.3× slower | 18 on gpu, 7 on cpu, 8 passes, 4 downloads |
| 10000 × 1 | 2.64 ms | 3.98 ms | 3.88 ms | 1.0× faster | 18 on gpu, 7 on cpu, 8 passes, 4 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 10 × 1 | cpu-1 | 0.2 µs | 3.5 µs | 21 µs | kernels 17 µs, store 0.9 µs, rest 3.2 µs | 0.0 µs | – | 2.4 µs |
| 10 × 1 | cpu | 0.3 µs | 6.4 µs | 100 µs | kernels 94 µs, store 1.2 µs, rest 4.8 µs | 0.0 µs | – | 6.1 µs |
| 10 × 1 | gpu | 0.7 µs | 5.6 µs | 605 µs | upload 21 µs, record 11 µs, submit 122 µs, download 405 µs, cpu 14 µs, rest 22 µs | 85 µs | 18 µs | 5.6 µs |
| 100 × 1 | cpu-1 | 0.2 µs | 3.5 µs | 43 µs | kernels 39 µs, store 0.9 µs, rest 3.1 µs | 0.0 µs | – | 2.3 µs |
| 100 × 1 | cpu | 0.5 µs | 7.3 µs | 240 µs | kernels 233 µs, store 1.2 µs, rest 5.3 µs | 0.0 µs | – | 6.1 µs |
| 100 × 1 | gpu | 0.6 µs | 5.5 µs | 601 µs | upload 18 µs, record 11 µs, submit 116 µs, download 402 µs, cpu 34 µs, rest 21 µs | 79 µs | 18 µs | 4.8 µs |
| 1000 × 1 | cpu-1 | 0.2 µs | 3.9 µs | 275 µs | kernels 271 µs, store 1.0 µs, rest 3.2 µs | 0.0 µs | – | 2.6 µs |
| 1000 × 1 | cpu | 0.6 µs | 6.4 µs | 725 µs | kernels 719 µs, store 1.2 µs, rest 4.9 µs | 0.0 µs | – | 6.6 µs |
| 1000 × 1 | gpu | 0.7 µs | 5.6 µs | 840 µs | upload 31 µs, record 12 µs, submit 122 µs, download 403 µs, cpu 246 µs, rest 23 µs | 90 µs | 18 µs | 5.5 µs |
| 10000 × 1 | cpu-1 | 0.3 µs | 4.5 µs | 2.63 ms | kernels 2.63 ms, store 1.3 µs, rest 4.2 µs | 0.0 µs | – | 3.4 µs |
| 10000 × 1 | cpu | 0.7 µs | 8.0 µs | 3.97 ms | kernels 3.97 ms, store 1.6 µs, rest 6.6 µs | 0.0 µs | – | 7.7 µs |
| 10000 × 1 | gpu | 0.9 µs | 7.3 µs | 3.67 ms | upload 118 µs, record 14 µs, submit 156 µs, download 430 µs, cpu 2.90 ms, rest 45 µs | 202 µs | 23 µs | 7.5 µs |

## mostly constant

As many curves of constant points, each moved by a constant and an output of its own, and one curve moved by the only parameter, which changes.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 16 × 8 | 0.7 µs | 2.3 µs | 94 µs | 40.7× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 256 × 8 | 0.9 µs | 2.5 µs | 95 µs | 38.0× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 4096 × 8 | 1.1 µs | 6.3 µs | 96 µs | 15.2× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |
| 16384 × 8 | 1.5 µs | 6.4 µs | 97 µs | 15.1× slower | 1 on gpu, 0 on cpu, 1 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 16 × 8 | cpu-1 | 0.1 µs | 0.2 µs | 0.3 µs | kernels 0.1 µs, rest 0.2 µs | 0.0 µs | – | 0.1 µs |
| 16 × 8 | cpu | 0.2 µs | 0.4 µs | 1.6 µs | kernels 1.2 µs, store 0.1 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 16 × 8 | gpu | 0.4 µs | 0.6 µs | 36 µs | upload 2.5 µs, record 1.6 µs, submit 30 µs, rest 2.1 µs | 57 µs | 1.5 µs | 0.4 µs |
| 256 × 8 | cpu-1 | 0.2 µs | 0.2 µs | 0.4 µs | kernels 0.2 µs, rest 0.2 µs | 0.0 µs | – | 0.2 µs |
| 256 × 8 | cpu | 0.4 µs | 0.4 µs | 1.8 µs | kernels 1.4 µs, rest 0.4 µs | 0.0 µs | – | 0.3 µs |
| 256 × 8 | gpu | 0.5 µs | 0.6 µs | 36 µs | upload 2.6 µs, record 1.6 µs, submit 30 µs, rest 2.0 µs | 58 µs | 1.6 µs | 0.5 µs |
| 4096 × 8 | cpu-1 | 0.2 µs | 0.3 µs | 0.5 µs | kernels 0.2 µs, rest 0.4 µs | 0.0 µs | – | 0.2 µs |
| 4096 × 8 | cpu | 0.5 µs | 0.5 µs | 5.1 µs | kernels 4.5 µs, store 0.1 µs, rest 0.6 µs | 0.0 µs | – | 0.3 µs |
| 4096 × 8 | gpu | 0.5 µs | 0.7 µs | 37 µs | upload 2.6 µs, record 1.6 µs, submit 31 µs, rest 2.3 µs | 57 µs | 1.6 µs | 0.7 µs |
| 16384 × 8 | cpu-1 | 0.2 µs | 0.3 µs | 0.9 µs | kernels 0.2 µs, rest 0.7 µs | 0.0 µs | – | 0.2 µs |
| 16384 × 8 | cpu | 0.4 µs | 0.5 µs | 5.5 µs | kernels 4.6 µs, store 0.1 µs, rest 0.9 µs | 0.0 µs | – | 0.4 µs |
| 16384 × 8 | gpu | 0.5 µs | 0.8 µs | 39 µs | upload 2.7 µs, record 1.6 µs, submit 32 µs, rest 2.7 µs | 57 µs | 1.8 µs | 0.5 µs |

## scene, a few move

Instances of different graphs, all evaluated together, of which 4 move with every edit. A size is the instances × the graphs. Every graph makes a curve out of the points of its instance and moves it, then sweeps, samples or moves it again in its own way.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 16 × 4 | 31 µs | 81 µs | 200 µs | 2.5× slower | 12 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 256 × 16 | 34 µs | 86 µs | 208 µs | 2.4× slower | 12 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 4096 × 16 | 55 µs | 105 µs | 235 µs | 2.2× slower | 12 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 4096 × 64 | 57 µs | 106 µs | 239 µs | 2.3× slower | 12 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 16384 × 64 | 114 µs | 167 µs | 307 µs | 1.8× slower | 12 on gpu, 0 on cpu, 4 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 16 × 4 | cpu-1 | 0.7 µs | 2.0 µs | 28 µs | kernels 26 µs, store 0.4 µs, rest 1.7 µs | 0.0 µs | – | 2.2 µs |
| 16 × 4 | cpu | 0.9 µs | 3.1 µs | 76 µs | kernels 72 µs, store 0.6 µs, rest 2.4 µs | 0.0 µs | – | 3.0 µs |
| 16 × 4 | gpu | 1.2 µs | 3.2 µs | 67 µs | upload 7.4 µs, record 4.9 µs, submit 44 µs, download 0.1 µs, rest 10 µs | 126 µs | 46 µs | 4.2 µs |
| 256 × 16 | cpu-1 | 0.8 µs | 3.4 µs | 30 µs | kernels 28 µs, store 0.4 µs, rest 1.7 µs | 0.0 µs | – | 3.8 µs |
| 256 × 16 | cpu | 1.2 µs | 5.2 µs | 79 µs | kernels 76 µs, store 0.6 µs, rest 2.5 µs | 0.0 µs | – | 5.6 µs |
| 256 × 16 | gpu | 1.8 µs | 5.1 µs | 72 µs | upload 9.5 µs, record 5.1 µs, submit 46 µs, download 0.2 µs, rest 12 µs | 128 µs | 46 µs | 6.5 µs |
| 4096 × 16 | cpu-1 | 1.5 µs | 22 µs | 32 µs | kernels 29 µs, store 0.4 µs, rest 2.1 µs | 0.0 µs | – | 16 µs |
| 4096 × 16 | cpu | 1.7 µs | 24 µs | 79 µs | kernels 76 µs, store 0.6 µs, rest 2.9 µs | 0.0 µs | – | 23 µs |
| 4096 × 16 | gpu | 2.7 µs | 23 µs | 78 µs | upload 10 µs, record 5.1 µs, submit 49 µs, download 0.2 µs, rest 13 µs | 131 µs | 46 µs | 19 µs |
| 4096 × 64 | cpu-1 | 1.8 µs | 22 µs | 32 µs | kernels 29 µs, store 0.4 µs, rest 2.1 µs | 0.0 µs | – | 16 µs |
| 4096 × 64 | cpu | 2.1 µs | 24 µs | 80 µs | kernels 76 µs, store 0.6 µs, rest 2.9 µs | 0.0 µs | – | 24 µs |
| 4096 × 64 | gpu | 2.7 µs | 23 µs | 81 µs | upload 12 µs, record 5.1 µs, submit 50 µs, download 0.2 µs, rest 13 µs | 131 µs | 47 µs | 19 µs |
| 16384 × 64 | cpu-1 | 2.2 µs | 76 µs | 34 µs | kernels 31 µs, store 0.4 µs, rest 2.9 µs | 0.0 µs | – | 53 µs |
| 16384 × 64 | cpu | 2.3 µs | 78 µs | 83 µs | kernels 78 µs, store 0.7 µs, rest 3.7 µs | 0.0 µs | – | 64 µs |
| 16384 × 64 | gpu | 3.0 µs | 76 µs | 95 µs | upload 12 µs, record 5.3 µs, submit 63 µs, download 0.2 µs, rest 15 µs | 130 µs | 47 µs | 55 µs |

## scene, all move

The instances of `scene, a few move`, all of which move with every edit.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 16 × 4 | 28 µs | 117 µs | 224 µs | 1.9× slower | 36 on gpu, 0 on cpu, 6 passes, 0 downloads |
| 256 × 16 | 574 µs | 2.30 ms | 860 µs | 2.7× faster | 576 on gpu, 0 on cpu, 6 passes, 0 downloads |
| 4096 × 16 | 13.00 ms | 50.69 ms | 4.62 ms | 11.0× faster | 9216 on gpu, 0 on cpu, 9 passes, 0 downloads |
| 4096 × 64 | 17.30 ms | 70.10 ms | 4.68 ms | 15.0× faster | 9216 on gpu, 0 on cpu, 9 passes, 0 downloads |
| 16384 × 64 | 80.16 ms | 304.29 ms | 32.04 ms | 9.5× faster | 36864 on gpu, 0 on cpu, 33 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 16 × 4 | cpu-1 | 2.2 µs | 5.2 µs | 21 µs | kernels 16 µs, store 1.2 µs, rest 4.4 µs | 0.0 µs | – | 2.9 µs |
| 16 × 4 | cpu | 3.8 µs | 8.3 µs | 104 µs | kernels 95 µs, store 1.9 µs, rest 7.4 µs | 0.0 µs | – | 5.7 µs |
| 16 × 4 | gpu | 3.5 µs | 6.3 µs | 85 µs | upload 14 µs, record 7.7 µs, submit 52 µs, download 0.2 µs, rest 13 µs | 127 µs | 33 µs | 4.6 µs |
| 256 × 16 | cpu-1 | 44 µs | 80 µs | 447 µs | kernels 351 µs, store 27 µs, rest 71 µs | 0.0 µs | – | 117 µs |
| 256 × 16 | cpu | 50 µs | 91 µs | 2.15 ms | kernels 1.99 ms, store 41 µs, rest 128 µs | 0.0 µs | – | 132 µs |
| 256 × 16 | gpu | 39 µs | 81 µs | 341 µs | upload 188 µs, record 10 µs, submit 56 µs, download 0.6 µs, rest 88 µs | 399 µs | 33 µs | 99 µs |
| 4096 × 16 | cpu-1 | 1.27 ms | 2.12 ms | 9.72 ms | kernels 7.65 ms, store 449 µs, rest 1.64 ms | 0.0 µs | – | 2.99 ms |
| 4096 × 16 | cpu | 1.52 ms | 2.66 ms | 46.48 ms | kernels 42.48 ms, store 783 µs, rest 3.08 ms | 0.0 µs | – | 3.79 ms |
| 4096 × 16 | gpu | 944 µs | 1.49 ms | 1.99 ms | upload 76 µs, record 123 µs, submit 110 µs, download 6.6 µs, rest 1.70 ms | 212 µs | 92 µs | 1.58 ms |
| 4096 × 64 | cpu-1 | 1.31 ms | 2.14 ms | 13.90 ms | kernels 11.75 ms, store 449 µs, rest 1.74 ms | 0.0 µs | – | 2.62 ms |
| 4096 × 64 | cpu | 1.57 ms | 2.62 ms | 66.02 ms | kernels 61.95 ms, store 737 µs, rest 3.08 ms | 0.0 µs | – | 3.61 ms |
| 4096 × 64 | gpu | 989 µs | 1.49 ms | 1.98 ms | upload 93 µs, record 117 µs, submit 108 µs, download 6.7 µs, rest 1.69 ms | 239 µs | 99 µs | 1.54 ms |
| 16384 × 64 | cpu-1 | 6.42 ms | 11.50 ms | 62.31 ms | kernels 49.28 ms, store 1.79 ms, rest 11.25 ms | 0.0 µs | – | 15.30 ms |
| 16384 × 64 | cpu | 7.16 ms | 12.09 ms | 285.04 ms | kernels 267.27 ms, store 3.17 ms, rest 15.19 ms | 0.1 µs | – | 15.25 ms |
| 16384 × 64 | gpu | 6.11 ms | 11.49 ms | 14.72 ms | upload 1.07 ms, record 374 µs, submit 792 µs, download 26 µs, rest 12.48 ms | 27 µs | 392 µs | 11.54 ms |

## scene, linked

Rails of the curves of `scene, a few move`, each followed by a tube along it, of which 4 rails move with every edit. A size is the rails × the graphs of tubes.

| size | cpu, 1 thread | cpu | gpu | gpu against cpu | gpu work |
|---|---:|---:|---:|---:|---|
| 16 × 4 | 31 µs | 75 µs | 201 µs | 2.7× slower | 12 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 256 × 16 | 36 µs | 79 µs | 216 µs | 2.7× slower | 12 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 4096 × 16 | 106 µs | 161 µs | 285 µs | 1.8× slower | 12 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 4096 × 64 | 103 µs | 172 µs | 294 µs | 1.7× slower | 12 on gpu, 0 on cpu, 4 passes, 0 downloads |
| 16384 × 64 | 749 µs | 426 µs | 915 µs | 2.1× slower | 12 on gpu, 0 on cpu, 4 passes, 0 downloads |

| size | backend | set | plan | flush | of which | wait | device | end frame |
|---|---|---:|---:|---:|---|---:|---:|---:|
| 16 × 4 | cpu-1 | 0.7 µs | 3.5 µs | 27 µs | kernels 25 µs, store 0.4 µs, rest 1.6 µs | 0.0 µs | – | 2.2 µs |
| 16 × 4 | cpu | 1.0 µs | 5.5 µs | 68 µs | kernels 65 µs, store 0.6 µs, rest 2.5 µs | 0.0 µs | – | 3.2 µs |
| 16 × 4 | gpu | 1.3 µs | 5.2 µs | 69 µs | upload 8.4 µs, record 5.4 µs, submit 45 µs, download 0.1 µs, rest 10 µs | 122 µs | 44 µs | 4.5 µs |
| 256 × 16 | cpu-1 | 0.8 µs | 7.7 µs | 28 µs | kernels 26 µs, store 0.4 µs, rest 1.7 µs | 0.0 µs | – | 4.1 µs |
| 256 × 16 | cpu | 1.1 µs | 9.3 µs | 68 µs | kernels 65 µs, store 0.5 µs, rest 2.2 µs | 0.0 µs | – | 5.9 µs |
| 256 × 16 | gpu | 1.8 µs | 12 µs | 74 µs | upload 9.8 µs, record 5.3 µs, submit 47 µs, download 0.2 µs, rest 12 µs | 124 µs | 44 µs | 7.7 µs |
| 4096 × 16 | cpu-1 | 1.9 µs | 74 µs | 30 µs | kernels 28 µs, store 0.4 µs, rest 2.4 µs | 0.0 µs | – | 30 µs |
| 4096 × 16 | cpu | 2.0 µs | 76 µs | 81 µs | kernels 77 µs, store 0.6 µs, rest 3.2 µs | 0.0 µs | – | 39 µs |
| 4096 × 16 | gpu | 2.7 µs | 79 µs | 78 µs | upload 8.1 µs, record 5.7 µs, submit 51 µs, download 0.2 µs, rest 13 µs | 123 µs | 45 µs | 34 µs |
| 4096 × 64 | cpu-1 | 1.6 µs | 71 µs | 30 µs | kernels 28 µs, store 0.4 µs, rest 2.3 µs | 0.0 µs | – | 31 µs |
| 4096 × 64 | cpu | 2.3 µs | 79 µs | 85 µs | kernels 81 µs, store 0.7 µs, rest 3.5 µs | 0.0 µs | – | 40 µs |
| 4096 × 64 | gpu | 2.9 µs | 80 µs | 83 µs | upload 10 µs, record 5.8 µs, submit 53 µs, download 0.2 µs, rest 14 µs | 125 µs | 45 µs | 35 µs |
| 16384 × 64 | cpu-1 | 3.7 µs | 697 µs | 44 µs | kernels 36 µs, store 0.7 µs, rest 6.9 µs | 0.0 µs | – | 299 µs |
| 16384 × 64 | cpu | 3.1 µs | 328 µs | 95 µs | kernels 89 µs, store 0.8 µs, rest 4.9 µs | 0.0 µs | – | 146 µs |
| 16384 × 64 | gpu | 4.3 µs | 563 µs | 143 µs | upload 16 µs, record 7.5 µs, submit 90 µs, download 0.3 µs, rest 23 µs | 215 µs | 45 µs | 224 µs |
