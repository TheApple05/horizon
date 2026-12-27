# R08 and M04 · Entity grouping under mixed load

A long sequence of alternating materials forced the renderer to retain a
separate run descriptor for almost every quad. The candidate collects up to
4,096 consecutive runs. If the input continues, a histogram and prefix sums
assign the remaining quads to their material's output range in source order.
The vertex vector still grows with geometry. Independent material buckets
can keep capacity from different frames. Measure the actual capacity across
changes of scene.

## Findings on one Linux x86-64 Cloud host

The comparison used Rust 1.101.0, bytemuck 1.25.2 and Cargo release defaults.
Other builds were active. Keep both orders of each trial and repeat on idle
hardware. Each case warms up four pairs, then records 20, alternating the
first implementation to run. The program compares the complete vertex bytes
and all material counts after every pair. The test covers entity geometry with
improved transparency enabled. It excludes uploads, draw calls, input, frame
presentation and the rest of the game.

| Source | Selection policy | Slower pairs | Specific counterexample |
| --- | --- | ---: | --- |
| [quad-cutoff.csv](quad-cutoff.csv) | Discarded prototype switching at 4,096 quads | 150 / 700 | A last-quad material switch at 4,097 lost 20 of 20. |
| [runs.csv](runs.csv) | Switch after 4,096 runs | 138 / 700 | A single material at 65,536 lost 15 of 20. |
| [pinned.csv](pinned.csv) | Same candidate with CPU affinity set to logical CPU 3 | 155 / 700 | A single material at 32,768 lost 15 of 20. |

The 262,144-quad varied case reduced retained vector capacity from 51,904,512
to 46,227,456 bytes in both runs. The median paired time ratio
(previous / candidate) for 65,536 mixed quads was 1.864 and 2.094.
Single-material results varied between runs. The next test should combine
tiny to large transitions, randomized material runs, shadow draws, additive
geometry and the actual presentation queue on held-out hosts. These are
local microbenchmarks. All product claims stay open.

## Reproduce the candidate

From the repository root with Git history and cached Cargo dependencies,
run the following on a trusted checkout.

```sh
python3 -B roadmap/1to1/experiments/entities/compare.py > pairs.csv
```

The script prints the input hashes on stderr and compiles only the two
production batch modules and their shared vertex type. Compare source hashes
before interpreting a rerun. The CSV records nanoseconds per block of
`repeats` iterations and vector capacity in bytes. A zero in `first` puts
the previous implementation first. For each size and pattern take the
median of `before_ns / after_ns`. Count every `after_ns > before_ns`.
The first prototype is retained as an adverse result. The script measures
the current checkout.

| Input | Identity |
| --- | --- |
| Baseline commit | `4bcd74458f919f4f109dc80bcc19dfe1742d531d` |
| Baseline module | `e43bf3ffd02e30686d6646ab8db97cdc211d37814f57d89564bee0e5c4cfe483` |
| Discarded prototype | `a05ecb69680b141f9a7c7254cb91c5b79ba806ecde87b88db0f7311fa8c9a873` |
| Measured candidate | `df4ffae3fc558a6765c6056e55de3c1701520b716736e2d8f207ef5f96ccfa83` |
| Extracted vertex | `44e96beb3a608e3aa7e992d88e4b51320ece5cea01c0cfd4c5f23ca71bf563b4` |
