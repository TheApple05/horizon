# Horizon under extreme TNT load

This is a Windows performance development branch for Minecraft Java Edition 26.4.1. It improves throughput and keeps flight working through long server turns. **A million TNT can finish, but smooth million-TNT flight is still an open problem.** The results below belong to the named revisions. The newest source includes work after the last playable and timed builds.

## What changed

- **Server simulation.** Reuse exact blast bounds, packed occupancy, air checks, collision queries, landing support and ordered TNT impulse calculations. Preserve individual movement, fuse updates and detonation order. Later charges still see earlier explosions in the same turn. Hardware-specific paths have scalar fallbacks.
- **Slowdown and flight.** Let input and travel continue while level prediction waits for server progress. Keep expired client poses available through late confirmation, track individual completions and pace incoming updates. The integrated server and compatible peers can share progress. Keep the normal paths for vanilla peers, recording and mod hooks.
- **Rendering and effects.** Reuse TNT meshes for compatible flashes and swelling, cache confirmed poses and lighting work, batch model submission and avoid constructing smoke before admission. Preserve individual particle offers, model visibility and the active resource pack.
- **Networking and other systems.** Reuse tracked rows and packet storage, accelerate large removals and single-viewer tracking, and reduce duplicate work in movement contacts, block traversal, random ticks, particles and lighting.
- **Measurement.** Added [TNT](../../tools/tnt_load.py) and [other workload](../../tools/load_suite.py) drivers, replay checks, separate client and server measurements, flight timing, saved-state comparisons, two-player controls and regression tests. The last source change adds slow packet-turn observations for instrumented flights only.

## Quiet, matched comparisons

Windows, i9-11900K, 64 GB, RTX 3090, 1920 × 1080 offscreen. One game at a time. Both builds used the same prepared seed, options and inputs in reference, candidate, candidate, reference order. Each entry is the median of two observations per build. Times run from the start of the measured workload, excluding application startup. The last column includes recovery and shutdown. These were sprint tests. They do not establish real-time FPS or a sustained 20 TPS.

| Workload | World simulation, reference → opt15b | Through exit, reference → opt15b | Less time through exit |
| --- | ---: | ---: | ---: |
| 64,000 moving TNT, six ticks | 1,113 → 797 ms | 8.38 → 2.69 s | 67.9% |
| 13,824 moving TNT, six ticks | 419 → 422 ms | 2.58 → 1.87 s | 27.6% |
| 8,000 simultaneous blasts, 40 ticks | 2,975 → 1,298 ms | 4.97 → 2.87 s | 42.3% |
| 1,000 simultaneous blasts, 40 ticks | 694 → 587 ms | 2.55 → 2.26 s | 11.6% |
| 8,000-block chain, 400 ticks | 3,593 → 2,123 ms | 6.55 → 4.54 s | 30.6% |

The [paired records](data/TNT%20timings.json) include binary hashes, peak memory, individual times and repeat variation. All five through-exit differences cleared the comparison rule. The 13,824-charge world time was within noise. Each moving test stops before ignition. No explosion speedup can be inferred from those two rows.

**Regression.** In the 8,000 simultaneous case, the busy window's slowest 1% of frame intervals averaged 9.16 ms on the reference and 21.81 ms on opt15b. The worst individual interval improved from 121–161 ms to 25–26 ms. A shorter simulation also changes how many frames fall in the busy window. The slower tail needs a matched real-time flight check. The 1,000 simultaneous case also had a higher median peak memory reading, with overlapping results.

**Excluded case.** In the 1,000-block chain without a floor, both builds detonated all 1,000 by tick 120, recorded 581 sounds and agreed on the blast-area terrain and loot. Worldwide dropped-item entity counts first diverged on tick 254 and ended at 223 versus 222 on tick 400. This plain run did not retain a save census. The [mismatch](data/chain-1000-mismatch.json) remains unresolved. Recheck both orders with `--reload` and compare the remote stacks against repeat runs on the same executable. A separate [8,000-chain check](data/400%20ticks.json) matched [233 saved stacks](data/233%20stacks.json) over four natural-terrain trials.

## Million-charge diagnostics

Each row describes a separate workload. The camera, build and timing mode matter. These are count and responsiveness checks on one PC, without a matched stock million-charge baseline.

| Case | What happened | Remaining limit |
| --- | --- | --- |
| [Chain](data/Million%20TNT/chain.json), opt7, sprint | One ignition primed a 100 × 100 × 100 cube. 959,367 detonated on the initial visit and 40,633 on six returns to loaded areas. Peak live count was 819,019. | Initial simulation took 643.83 s. The slowest turn took 25.28 s. This was a stationary check. |
| [Staggered](data/Million%20TNT/live.json), opt15b, Spectator | A million distinct live TNT advanced for 80 turns. 787,003 detonated in the first visit and 212,997 on seven returns. None remained on disk. | A 6.30 s frame and 5.50 s control delay occurred. The initial terrain read timed out at the edge. A [frozen revisit](data/Million%20TNT/outer.json) verified the last 158 of 1,521 sections. |
| [Simultaneous](data/Million%20TNT/flight.json), opt15b, Spectator | All 1,000,000 detonated on tick 20 with 944,014,374 contacts. No charges remained. 265,276 in-range sounds and emitters each. The camera moved 23.9 blocks during the blast. | Tick 20 took 174.021 s. Recovery took 266.112 s from ignition. All 133 observed turns during delivery registered within 65 ms, but a separate control check took 944 ms at clearance. |

In the simultaneous flight, [intervals following the measured busy work](data/Million%20TNT/Flight%20intervals.json) averaged 123.55 rendered FPS. The slowest 1% averaged 29.00 ms, and a clearance frame lasted 953 ms. The whole flight included a 1.19 s startup interval. The average hides these stalls. The local display was 60 Hz. An [earlier sprint trial](data/Million%20TNT/burst.json) used a different executable and inputs.

## What else was checked

These are selected output checks and isolated measurements across development revisions. Whole-game speedups for these workloads were not established.

| Area | Evidence and outstanding checks |
| --- | --- |
| Creative and Spectator | [Stationary Creative](data/Creative%208000%20stationary.json) matched across four 8,000-charge runs. [Moving Spectator](data/8000%20in%20flight.json) reproduced the fixed chain. Moving Creative inputs arrived on different ticks and produced different paths. A synchronized repeat is pending. |
| Mobs and villagers | 104 active creatures matched for 320 steps on the flat fixture, including work and infection. Natural terrain also diverged between unchanged reference runs. Repeat crowd timings. |
| Physics and vehicles | Both scale-eight fixtures finished with 360 sand and eight carts. [Movement contacts](data/Movement%20contacts.json) and [block traversal](data/Block%20traversal.json) were checked separately. Full trajectories and timings need rechecking on the final revision. |
| Items and farms | Eight farms stored 768 wheat. A separate pickup run collected 256 wheat and 384 XP, leaving none. [Random tick replay](data/Farm%20ticks.json) measured the loop only. |
| Redstone and fluids | [Java checks](data/Java%20checks/Flow%20and%20circuits.json) matched 4,116 circuit cases and 591,142 lines over 46,614 flow fixtures. Eight sorters delivered 248 ingots and retained eight. Full-world flow timing is open. |
| Mixed workloads | Two protected sorters delivered 62 and retained two over 320 steps alongside 1,000 blasts in four controlled runs. The regular four-sorter blast diverged at tick 80. Final scale-three evaluation remains open. |
| Graphics, sound and effects | Checked [rocket paths](data/Rocket%20paths.json), [particle selection](data/Particle%20views.json) and [mesh submission](data/TNT%20meshes.json). Range boundaries can differ by a client step. Matched final captures, listening and a continuous 60 Hz recording through recovery remain open. |
| Terrain, lighting and saves | Cold and warm routes matched 377 lighting samples, 961 placed glowstone blocks and one saved armor stand. [Light propagation](data/Terrain%20lighting.json) matched exact bytes. Quiet route times and equivalent visible coverage remain open. |
| Multiplayer | Two LAN clients agreed on fuses for 262,144 moving charges through 18 turns. Two guest replies exceeded 100 ms. Two clients exchanged positions during an 8,000-charge blast with no corrections in two runs. Smaller dedicated, vanilla guest and vanilla server checks ran, as did region split and merge. All three million-charge cases with two clients, extended compatibility and final mod verification remain open. |

## Versions, limits and handoff

- Original source base `5bec7ec909a6b0be970a07f69246025a5d21acda`. Measurement reference `2358fafb139e7f9a5cd46f781d7b38f7bbff75c0` is on `perf/tnt-01a2b87e-reference`.
- Timed candidate opt15b `23a182d530d2d04f392fd2c4ab5a5b0bacb13716`. The separately tested normal Windows build was `e4ffb5a21902a697ba90060fcd76262c2b48e46e`. Its small lever world was tested through play and save. The large packaged lever world was verified unlit.
- Last integrated source before this report `691402cc583a038e472e29df110cc29a70f85c99`. Later work includes collision, random tick, renderer, tracking, SIMD and profiling changes beyond opt15b. The final combined build, complete regression suite, release build and held-out side 13, 15, 17 and mixed scale-three trials were not completed. A Windows test compile hit its own 6,528 MiB allocation limit. Earlier focused checks cannot certify the tip.
- Only the RTX 3090 machine was measured. No Intel HD 620, RTX 3060, high-refresh display or equivalent physical tier results. A maximum sustainable count per tier, reliable smooth flight at one million and exact gameplay parity across all conditions remain unproven.
- [Reproduction instructions](../../tools/tnt_perf/README.md) describe the prepared resources, reference build, isolated worlds and separate audits. The data directory uses `<lab>` for local paths. No game binaries, game assets, private saves or local build caches are included.
- [Five unfinished experiments](../../tools/tnt_perf/experiments/README.md) are separate source patches. They are excluded from the normal build. The next step is to build the integrated revision, then use the client timing probes to separate prediction, packet handling and removal costs before selecting any of those changes.
