# Horizon 1:1+

[Codex work order](CODEX.md) · [Task register](tasks.json) · [Implementation evidence](implementation.md) · [Evidence checks](../../tools/horizon_proof/) · [Planner measurements](plan_results.json)

**Engineering plan · Rust and wgpu · Java Edition 26.3 · Revision 01**

Start with a world map that stays complete when the player moves. Then make every optimization prove it preserved that map, the simulation and the frame the player saw. Keep searching after a target passes. Reaching a target and proving a limit require different evidence.

[Source snapshot](https://github.com/TheApple05/horizon/tree/7535b39bb4c7a82ed45527ef67f60c3ab458b831) · `TheApple05/horizon` · `7535b39bb4c7a82ed45527ef67f60c3ab458b831`

## 01 · The first experiment

**The existing view planner leaves 5.155% of the test world uncovered from each corner.** It selects tiles inside a circle around the player. That is useful for drawing a view. A world index needs to account for the opposite corner even when the player cannot see it.

I ran the pinned Rust planner in isolation. Then I reran it with one experimental change at maximum range. A tile was eligible if it intersected the fixed world square. The same subdivision rules ran in both versions. A separate integer sweep counted gaps and overlaps after clipping the leaf rectangles to the square.

| Camera group | Cases | Current leaves per case | Trial leaves per case | Current area missed | Trial area missed |
|---|---:|---:|---:|---:|---:|
| Center | 1 | 6,928 | 6,820 | 0% | 0% |
| Edge midpoints | 4 | 7,503 | 3,816 | 0% | 0% |
| Corners | 4 | 8,138 | 2,154 | 5.15491094% | 0% |

The trial covered the test square exactly once in all nine positions. At a corner it planned **73.5% fewer leaves** by dropping work outside the square. Leaf counts include whole tiles that cross its boundary. The result measures geometry only. It says nothing yet about generation cost, saved edits, seams, frame rate or whether a world should hide terrain beyond its current border.

**Reproduction.** Run `python3 tools/horizon_proof/plan_probe.py /path/to/pinned/horizon` from the repository root against the pinned checkout. It checks the source digest, compiles the planning definitions from `lod.rs` with the standard Rust hash set in place of the project's hash set and tests half-open bounds [−29,999,984, 29,999,984) on X and Z. Camera coordinates use 0 and ±29,999,980. Near detail is 12, maximum range is 4,194,304 chunks, elevation is zero, history is empty, and zoom is off. This directory includes the raw counts and compiler version in `plan_results.json`.

**First change to pursue.** Keep distance culling for drawing. Give the world index a separate coverage rule, keyed by the actual dimension and declared source extent. Preserve existing saves outside a moving border. Port the counterexample into the crate and extend it to history, zoom, negative coordinates and custom worlds before changing defaults.

## 02 · The targets

All nine targets remain open until the evidence covers their full scope. The definitions below are proposed acceptance rules. A result for a narrower case keeps its exact label. All runtime goals must coexist on the same build and settings. Record whether mapping, rendering, edits and updates were concurrent.

| ID | Target | Required evidence |
|---|---|---|
| Q1 | 1:1 vanilla behavior plus optional enhancements | Identical reference state, events, timing rules, saves and canonical rendering outputs on every applicable case. Track every difference. Extras default off where vanilla appearance or behavior changes. |
| Q2 | Perfect LOD mapping | Zero missing, invented, multiply owned, stale or incorrectly classified cells. Compare authoritative data, reduced cells and visible frames independently. Preserve every source edit at full resolution. |
| Q3 | Full world mapped in **<10 seconds** | Every required dimension and coordinate in a frozen manifest finished in less than 10,000,000,000 ns with durable, queryable data, all required visible replacements ready and no deferred correctness work. Report cold, warm and incremental separately. |
| Q4 | Smallest possible LOD files | Minimize actual lossless bytes at fixed fidelity, access, update cost and recovery. Include indexes, dictionaries and obsolete records. Prove optimality for a specified encoding family or keep the global claim open. |
| Q5 | **20,000+ FPS on all hardware** | At least 20,000 correct, unique native GPU completions in each rolling second under load. Audit presentation and scanout separately. The continuous pacing budget is 50 µs. Report each machine independently. |
| Q6 | Never stutter and no lag under any render load | Zero missed frame, tick and input deadlines, zero lost input, zero avoidable queue delay. Report worst observed input-to-photon and tick-to-view time as well as the excess over the earliest valid response. Keep any unobserved path open. |
| Q7 | **<512 MB under load** | Peak strictly below 512,000,000 bytes. Report host, device and simultaneous deduplicated total. Include integrated server, workers, auxiliary processes, streaming and handoff peaks. Unattributed memory stays in the total. |
| Q8 | Lowest possible CPU and GPU use | Minimize core time, GPU busy time, transferred bytes and energy per unit of correct work and per second at equal output. Document the lower bound, remaining gap and competing designs for each. |
| Q9 | Effortless mod updates | One routine action, zero terminal commands and one-action undo. A failed batch leaves the previous playable instance intact. Preserve pins, trust, disabled states, settings and worlds. Test player and author workflows. |

**Claim discipline.** A single valid miss breaks the affected claim. A missing machine, input, trace or sensor leaves a gap. A fast menu, interpolated frame, partial world, lower effective range or a different preset cannot satisfy a gameplay target. Show every platform, quality mode and workload separately.

## 03 · Order of work

A work item closes when its specified artifact survives review. A product target closes only on the stronger evidence in section 02. A failed baseline is a useful artifact. Keep it in the history. The IDs below refer to the task register at the end.

| Wave | Deliverable | Start when | Exit condition |
|---|---|---|---|
| 0 · Evidence | E01–E06, independent recordings and trusted comparisons | Start now | A repeatable baseline and deliberately bad runs the verifier rejects. |
| 1 · Fidelity | F01–F08, source authority and reference scenes | E01 defines the workload | Reproduce the corner and false-empty cases. A saved bridge, removed block and cave survive every level and reopen. |
| 2 · Mapping | L01–L08, complete map and incremental updates | F01–F04 define ownership | The same world passes the independent coverage, content, restart and time checks. Keep measured shortfalls open. |
| 2 · Storage | S01–S07, durable compact data | Source identities and canonical bytes exist | A reader can reopen after any interrupted write. A comparison lists the cost of every viable codec. |
| 2 · Frames | R01–R09, native rendering, input and simulation | E02–E04 can attribute individual misses | Every gap has an owner, the frame is correct, and no worker can hide a growing queue. |
| 2 · Memory | M01–M06, shared residency and bounded lifetime | E04 captures allocation events | Reconcile every peak and repeat under simultaneous load. Retain the worst sample. |
| 2 · Updates | U01–U07, atomic mod generations | E01 and E05 pin the fixtures | Rehearse clean upgrade, interrupted upgrade, compatibility failure and undo from the launcher. |
| 3 · Integration | X01–X06, independent replay and renewed challenges | The preceding work produces comparable evidence | Recheck all targets together. Block any unsupported claim. Reopen on a counterexample or changed assumption. |

**Critical path.** Freeze the manifest → reproduce a missing square → validate authoritative edits → propagate exact summaries → publish a durable index → replay while rendering → check all targets on the same artifact. Start the frame trace, memory ledger and mod transaction fixtures alongside the coverage work.

**First three changes after the workload is locked.** Land the isolated coverage case and the independent empty-space fixture. Next expose the source revision and each completion stage through the control endpoint, then inject a sampling failure. Compare an opt-in square index with the unmodified view planner. Keep each change independently reversible. Pair every optimization with a switch or a replayable rollback.

## 04 · What counts as an exact world

**Separate three outputs.** The authoritative world preserves source values. A level of detail is a defined reduction of those values. The rendered view has a camera, a time and a set of visible surfaces. A correct reduction can still hide a bridge. A correct screen can still conceal a missing chunk. Test all three.

### Define the domain before starting the clock

| Scope | Frozen denominator | What earns credit |
|---|---|---|
| A · Entire saved world | Every allocated chunk and section in every dimension, including imported terrain, custom heights, unloaded edits and negative coordinates | Decode real records and independently reconcile region allocation, live overrides and tombstones. A corrupt record remains an error. |
| B · Entire coordinate domain | Every in-bounds location at the agreed hierarchy, plus all finer data required by 1:1 reconstruction, for each dimension and generator | Prove coverage and exact answers against a pinned generator plus authoritative overrides. Separately time explicit materialization of all required records. A seed or a callable generator alone earns no completion. |
| C · Rendered view | Every requested visible cell, near seam, zoom level and transition at every recorded time | Compare actual coverage, surface, depth, materials, light and visibility against an independently built view. Track first correct frame and stable final frame. |
| D · Remote world | Server-offered extent, authorized observations, revision and unknown areas, all named separately | Respect server permissions and rate limits. Record how much of the whole remains unavailable. A full authorized subset is still a subset. |

For the full-world verdict require A, B and C across the full local domain together. Apply D on remote runs. Publish **coverage**, **exact queryability**, **materialization** and **visibility** separately. A virtual index may win query latency. Explicit reconstruction remains its own timed obligation. Never silently switch from materialized terrain to virtual coverage or from all dimensions to the Overworld.

### One source of truth per coordinate

1. Snapshot world identity, dimension, vertical bounds, border history, generation settings, ordered registries, mod hooks, packs and an edit watermark. Use stable block identities and properties across updates. A palette index by itself has no cross-version meaning.
2. For local saves, the latest committed or live revision wins. Include deleted blocks, emptied chunks, newly placed structures and edits to neighbors. Overlay saved truth ahead of generated or speculative terrain. Preserve older data until a new generation is durable.
3. For servers, distinguish live packets, explicitly offered samples, prior observations and approximate map data. An old observation has a timestamp and an authority limit. A color-matched external map remains a preview. Do not cross worlds when an address or seed identifier is reused.
4. Give every record a source kind, revision, valid extent, data fingerprint and status. Separate exact solid, exact empty, unknown, failed, stale and preview. Drop late jobs on an epoch mismatch. A failed source cannot erase known terrain or advance completion.
5. Keep derived geometry outside the simulation. Compare tick order, random calls, collisions, light updates, interaction results, protocol events, save and reopen with LOD off and on. Exercise integrated, LAN and dedicated paths.

### Reference fixtures that catch the expensive mistakes

| Fixture | Independent answer | Failure signal |
|---|---|---|
| Negative quadrant and opposite corners | Integer rectangle union and multiplicity per dimension. Recheck each level boundary, including coordinates −17, −16, −1, 0, 15 and 16. | A gap can cancel an equal overlap in a naive area sum. Count both. |
| One-block suspended bridge, hollow tower, cave and arch | Full vertical material runs and air gaps, plus rays from above, below and through the opening | An exterior-only heightmap, filled cave or vanished support. |
| Water over glass, leaves, snowy ridge and emissive tunnel | Independent opaque and translucent layers, biome tint, separate light channels, UVs and depth ordering | Wrong waterline, dark join, leaking light, lost cutout or a single wrong edge pixel. |
| Empty End column and injected generator error | The first has authoritative empty data. The second has a failed revision. | Counting both as successful empty columns. |
| Modified save under a matching seed | Build, remove, relight, unload, move far away, reload and compare the edit log with an independent full rebuild | A generator result overwrites a build or resurrects a deleted block. |
| Portal, server reconnect and pack replacement | New epoch with its own registry and dimension. Replay delayed prior jobs after the switch. | An old mesh, tint, material or remote observation crosses the boundary. |

At the pinned source, `SavedLodSampler::grid` overlays saves only through stride 16 in Full and 4 in Reduced. The far mesh uses heightmaps from level 6. `vanillagen/lod.rs` can return a full array of default columns on a direct sampling error, and `Lod::finish_sample` accepts a correctly sized result. These are specific test locations. A runtime injection must confirm the error path.

**Reduction rule.** Write a small reference implementation that reads full source cells directly. Define half-open Y runs, tie breaks for materials and biomes, fluid occupancy, visibility, exact light and how thin features survive. Retain residual records where a coarse cell cannot represent an opening or edit. Compare every coarse answer with the direct reference. A majority of child winners can differ from the full vote. Store sufficient counts or reread affected leaves. Propagate dirty ancestors and the edge halo for neighboring faces, lighting and tints.

**Visual proof.** Render the same world using full-resolution reference geometry at fixed camera, projection, animation time, packs, weather and sample positions. Compare coverage, IDs and depth before post-processing, then the final image and its frame sequence. Keep raw differences as well as a heat map. Exact comparisons require zero differing samples in the declared representation. A cross-driver tolerance study is a separate diagnostic. One unexplained difference keeps exactness open.

## 05 · The ten-second mapping campaign

Start the monotonic clock at the user's open or map request, before directory discovery, cold cache lookup or generator setup. Freeze the independent manifest at that instant. Let ordinary edits continue in the next epoch. Record the lag between the snapshot and current truth. Continuous changes must neither reset the timer nor allow stale content to count.

| Marker | Event to record | Common early finish to reject |
|---|---|---|
| T0 | Request accepted, input and cache state recorded | Starting when the control socket already answers |
| T1 | Extent, allocated records, overrides and expected reductions enumerated | Treating the current camera tree as the entire world |
| T2 | Reference-valid leaves and required refinements complete | Counting a queued tile, unknown data or a fallback parent |
| T3 | Dirty ancestors and seam dependencies resolved | Declaring success with pending neighbor invalidations |
| T4 | Index and payloads durably published, independently reopenable | Counting a buffered write or a stale index |
| T5 | Required visible uploads complete, final handoff presented with correct revision | Counting a submitted encoder, a hidden hole or an unfinished fade |
| T6 | Independent reader verifies the published manifest and required query set | Rebuilding missing data during validation |

The proposed strict elapsed time is `max(T1…T6) − T0`. Markers may overlap. Log time to preview and playable input separately. A slower independent full audit can invalidate the run after timing. Include all production verification and required reads inside the clock. Track any post-run compute, bytes or I/O to expose deferred work.

### Build a pipeline around exact changes

1. **Enumerate once.** Stream region allocation headers and change journals in spatial order. Join edited chunks to the pinned generator domain. Partition into independent work ranges and put a byte limit on each queue. Keep the source world read-only during indexing.
2. **Read and decode.** Compare bounded positional reads with the current shared region lock. Measure lock wait, useful bytes per read and decompression scratch. Coalesce adjacent requests and share immutable source snapshots between readers.
3. **Build summaries.** Compare direct scalar extraction against palette-specialized scans, run skipping, vectorized masks and shared density lattices. Batch neighboring decoration work with the correct halo. Preserve generation order and random streams. Compare deterministic hashes before timing.
4. **Rebuild sparsely.** Dirty only edited cells and their dependencies. Merge identical subtrees or pages after verifying canonical equality. Persist the minimal required corrections to a base representation. An omitted page needs a checked reconstruction rule and a measured query cost.
5. **Schedule for both deadlines.** Reserve foreground service for input, ticks and the near seam. Give the world queue a minimum progress rate and age old jobs. Adjust sampling versus meshing using measured backlog in time and bytes. Cancel stale jobs before expensive stages, with no lost durable edits.
6. **Publish incrementally.** Stream completed pages into a new generation. Commit an indexed root only after validation and durability barriers. Independently open without cache repair. Keep one last-known-good generation available for rollback.

### Calculate the work before tuning

The center probe produced 6,928 leaves × 256 grid columns = **1,773,568 samples** for that one plan. Ten seconds requires more than 692.8 leaves/s or 177,356.8 samples/s before additional detail, saves, meshing and publication. The square trial had 6,820 leaves at the center. Neither count represents the number of blocks in the world.

For an illustrative region dump with 1,048,576 allocated chunks and 2,048 compulsory input bytes per chunk, the cold read alone needs more than 214,748,364.8 bytes/s for a ten-second result. Measure the actual allocated chunk count, cold bytes, generated samples and dirty ancestors. Repeat the calculation for each input. If a stage consumes the available time, test a representation that removes the compulsory work or a faster implementation and rerun the same corpus.

**Initial scheduling hypothesis.** Reserve 0.35 s for initiation, 6.60 s for overlapping fetch, generation and reduction, 1.10 s for the final write and reopen, 0.90 s for final rendering and handoff and 0.55 s for reconciliation. This totals 9.50 s with 0.50 s left before the strict limit. Measure the actual critical path, charge overlap once and revise these allocations from traces. They are design budgets.

The source comment in `lod.rs` records an older 4,336-tile, distance-256 experiment on 12 threads. Moving from eight sample workers and three mesh workers to nine and two improved sampling from 11.8 to 10.6 s while the whole build worsened from 18.6 to 19.1 s. Optimize the last correct result. The historical run used a different clock and scope.

## 06 · Minimize LOD storage

There are two distinct stores. Local generated detail uses `lod/cache.rs` with append-only HLOD v1 files per 32 × 32 chunk region, a 16-byte header, 12 bytes of framing per record and DEFLATE payloads. Remote observations use `server_terrain.rs` with region files and compressed NBT. Losing the only observed copy of a server build is a different failure from losing regenerable cache data.

### Design the lossless comparison

| Candidate | What to implement | What could disqualify it |
|---|---|---|
| S0 · Control | Existing formats, plus an uncompressed canonical stream used only as the oracle | Treating one stream as if it already represented every authoritative block |
| S1 · Compact columns | Palette state, biome and light tuples. Delta-code heights, encode run lengths and use occupancy masks. Keep escape values for arbitrary heights. | Same-count registry reorder, light loss, overflow, expensive pathological palettes |
| S2 · Independent pages | Compare one chunk, 4 × 4 and 8 × 8 pages with raw, DEFLATE, LZ4 and Zstandard variants. Train dictionaries only on the training set. | One random query inflates eight times the scratch budget, a hidden external dictionary, or slow cold seeks |
| S3 · Shared detail | Reuse identical immutable pages. Store sparse edits over a pinned reproducible base. Compare reconstructed bytes before deduplicating. | Generator drift, a missing base or a tombstone that regenerates removed content |
| S4 · Hierarchy | Price exact parent summaries, residuals and leaf-only reconstruction. Allow mixed codecs by page. | Parent recomputation dominates zoom, or repeated reductions diverge from the direct reference |
| S5 · Compaction | Compare sealed runs with compacted pages and copy-on-write roots. Retire only generations with no readers. | Extra writes, interrupted compaction, stale offsets, or temporary space exceeding the declared maximum |

**Score the whole directory.** Record logical payload, total logical length, physical allocation, index, manifest, dictionary, rollback data, obsolete bytes and peak temporary disk use separately. Count shared dependencies once per tested installation and again as standalone recovery cost. Report bytes per authoritative chunk, per represented column and per changed block. Never divide by imaginary empty chunks. Include p50, p99 and worst read latency, decode time, write amplification, scratch peak, migration time and energy.

**Find a checkable minimum.** For a fixed ordered stream and allowed page lengths, compute the cheapest legal partition. Set `D[0] = 0`. For each end position j, minimize `D[i] + encoded_bytes(i,j,codec) + framing + index + alignment` over valid predecessors and codecs. Enforce query and scratch bounds. Carry alignment, dictionary choice or other shared state in the recurrence when costs interact. Verify the optimum by enumerating all partitions of tiny inputs. Publish the chosen boundary sequence, complete family and residual gap. Byte entropy is a useful diagnostic. It is not a universal per-file lower bound.

**Durability test.** After every append, flush, rename, directory sync and pointer swap, stop a disposable writer. Reopen in a fresh process and require the exact old or new generation. Corrupt a length, truncate a tail, reorder a registry without changing its count and exhaust space. Refuse invalid output, preserve observations and quarantine only the affected derived page. Confirm a full rebuild and an incremental rebuild agree.

## 07 · Native frames, pacing and response

**20,000 FPS gives 50,000 ns per native completion.** Instrument the real window, the render loop, GPU retirement, present calls, compositor acceptance and physical display independently. The verdict for one stage cannot stand in for another. Use a changing camera with identifiable source inputs. Reusing valid geometry is fine. Replaying the same finished buffer, generating intermediate frames or shrinking the framebuffer earns no native credit.

### Follow one frame end to end

| Stage | Measure | First experiment |
|---|---|---|
| Input and simulation | OS event, sampling, intended simulation tick, accepted tick, snapshot publication and camera sample | Test input immediately before and after tick and render boundaries. Compare event order, integrated and remote response. |
| CPU preparation | Wall and thread CPU per span, queue age, allocator activity, locks and work stolen from the foreground | Replace per-frame full scans with dirty sets. Bound completion draining. Replay a burst of simultaneous tiles. |
| Visibility and building | Visible and rejected objects, quads per pass, draw count, transformed vertices and overdraw | Compare the existing CPU path with GPU culling on the same visible set. Verify no incorrectly culled pixel. |
| Upload and submit | Bytes, staging lifetime, encoder finish, submission waits, fence depth and retirement | Compare queued submit on and off by backend. Slice oversized uploads. Avoid synchronous readback and waits on unrelated jobs. |
| GPU execution | Pass timestamps, coverage, bandwidth, occupancy, resolve failures and full-frame completion | Test overdraw, alpha sorting, water, particles and material variants separately. Measure total device busy time as well as pass time. |
| Display | Present ID, compositor, dropped frames, scanout and observed transition | Correlate hardware loopback or filmed input and light output. Record actual refresh, VRR, VSync and frame caps. |

**Initial budget hypothesis.** Pipeline the serial CPU work into 5 µs for input and snapshot, 8 for visibility, 8 for scene preparation, 7 for upload bookkeeping, 12 for encode and submit and 5 for other foreground work. This leaves 5 µs of a 50 µs cadence. In parallel, test a 45 µs GPU service budget with 5 µs of margin. Record the serial critical path and queue delay separately. Overlap can improve throughput while input is still waiting.

At 1920 × 1080 and four output bytes per pixel, 20,000 frames represent **165.888 GB/s of logical color output**. Measure physical traffic after compression and reuse. Establish the compulsory transfers before attributing a limit to bandwidth.

### What to change first

- **LOD bursts.** The call in `game.rs` offers `upload_lods` a 2 ms budget, 40 times one target interval. This is an allowance. Measure actual time. Replace full fade scans with expiry queues, coalesce superseded jobs, cap per-frame bytes and slice huge transfers. Demand a bounded wait for still-needed work and no half-replaced tile.
- **Handoff.** `gfx/lod.rs` retains previous geometry during a 600 ms fade. Track owners by revision and reject gaps, double shading or stale silhouettes frame by frame. Compare matched coverage masks and atomic cutover under zoom, teleport, reload and queue saturation.
- **Cold paths.** Capture shader compilation, asset decode, model baking and first-use allocation. Prebuild only variants justified by traces. Charge their setup, extra memory and startup time to the same run. Key reuse by device, layout, pack and render state.
- **Native path.** Disable frame generation for Q5. Test it separately for artifacts and latency. Compare GPU indirect count, CPU draws and fallback devices. Measure the existing staging belt before replacing it. Test dense block entities, translucent ordering, pack overrides and occlusion on moving views.
- **Foreground isolation.** Preserve the existing integrated server thread. Remove avoidable synchronous calls from the frame path using immutable snapshots. Separate CPU-intensive generation, I/O and GPU submission with byte limits and fair service. Bound queue depth and measure maximum age. Never drop a gameplay update to save a frame.

### Pacing and latency acceptance

Capture every completion from a declared active rendering interval, with boundary frames. Check rolling one-second counts, the largest inter-completion gap, consecutive misses, p50, p95, p99, p99.9, p99.99, maximum and 1% and 0.1% lows. Under the continuous 20k target a 50,001 ns gap fails. At an intentional display cap, check each scheduled presentation deadline separately. Report loading and transitions even if the normal scene benchmark excludes them.

For each input, derive the earliest legal simulation response from the pinned rules and the first eligible render and display opportunities. Record both absolute latency and excess delay at every step. An event that misses the first eligible opportunity fails the response test. Maintain nominal 20 TPS and audit the 50 ms simulation schedule under burst load. Preserve pauses and intentional game-rule delays. Report network delay, server scheduling and display latency explicitly. Never report literal zero latency from a measurement rounded down to zero.

## 08 · Memory and minimum compute

The strict ceiling is **511,999,999 bytes or fewer**. The proposed allocations below are decimal MB, used to locate tradeoffs. They sum to 480 MB and leave just under 32 MB for uncertainty and spikes. The global ceiling holds even when a subsystem borrows spare capacity.

| Owner | Initial MB | First reduction | Verification |
|---|---:|---|---|
| Runtime, libraries, stacks, allocator | 48 | Size worker stacks and retire idle scratch. Track fragmentation and unused committed pages. | Compare platform peak and allocator totals during thread churn. |
| Resources, models, atlas and audio | 68 | Share immutable assets, release decode intermediates and lazily materialize unused variants. | Reload packs and inspect first-use stalls and twin atlases. |
| Simulation, client and integrated worlds | 88 | Share immutable sections, use copy-on-write and compact uniform light and block data. | Check actual sharing on edit, dimension park and reopen. |
| Generation, lighting and mesh workers | 44 | Reserve scratch by bytes before job admission. Limit halo replication and pool size. | Burst across low-core and many-core hosts with maximum edit fan-out. |
| CPU LOD pages, hierarchy and indexes | 32 | Bound open regions and decoded size. Evict by reuse cost and reconstructibility. | Random seeks, rapid turns, zoom and disk contention. |
| GPU terrain, near and far | 104 | Pack exact rectangles, split cold pages and reclaim frees after fences. | Measure fallback vertices, page slack and old plus new geometry. |
| GPU targets, effects and presentation | 64 | Reuse compatible transient targets with non-overlapping lifetimes. | Record driver allocation, resolution, sample count and high-water mark. |
| Transfer, traces, queues and temporary copies | 32 | Pool staging, stream summaries and count every outstanding copy. | Fault injection during resizing, migration and startup. |

**Accounting.** Maintain timestamped allocation and residency records. At each instant sum unique host and device resident bytes, deduplicating physically shared pages on unified systems. Take the maximum of that series. Separately report host peak, device peak, committed and reserved bytes, allocator slack, disk cache, page faults, evictions and swap. Use a conservative upper bound if ownership is uncertain. Do not add nonsimultaneous peaks as if measured simultaneously. If the verified bound crosses the threshold, the verdict stays open or fails on a known excess.

**Why start with geometry.** The pinned graphics guide estimates 5.5 million quads at world distance in Reduced. Four 24-byte vertices per quad would be 528,000,000 bytes *if fully resident and unpacked*. Existing solid packing can use 24 bytes per eligible quad plus fallback records. Even a hypothetical 24 bytes × 5.5 million is 132,000,000 bytes before indexes. Measure actual packing and residency by level. Compare procedural rectangle expansion, exact local coordinates with escapes, shared templates and visibility-driven pages. Keep all map data addressable and charge page faults to motion and input.

**Why measure at the allocator.** The checked-in Windows v0.2.97 report lists 1,172 at distance 8 and 2,045 at distance 32 for mean sampled peak working set. Its label is MB, while `perf_bench.py` divides by 2²⁰ and samples every quarter second. Record raw bytes in new runs and reconcile the unit. `horizon-ctl memory` already categorizes shared sections and GPU resources. A transient second buffer can appear and disappear between polls.

### Find the least CPU and GPU work

Run uncapped throughput and identical output schedules at fixed 60, 120, 240 and target rates where measured. Keep resolution, visibility, edit stream, ticks, latency, driver and world condition equal. Record process-tree CPU core-µs, instructions, cache misses, wakeups, GPU busy µs, bytes moved, power and joules per correct frame, chunk, tick and wall second. Include idle, stationary, movement, new terrain and mixed workloads.

Retain a set of nondominated implementations. A candidate dominates another only if it satisfies every mandatory constraint, improves a measured objective beyond uncertainty and worsens none. If CPU and GPU costs trade places, keep both points, show the trade and try a third design. A utilization percentage alone hides clocks, thread count, sleeping, throttling and migration of work to another process.

## 09 · Mod updates in one action

The launcher already offers **Update all**. In `mods_page.rs`, it processes matching projects one at a time and continues after a failure. The first regression test should install A and B, leave C disabled, then fail B after A has staged. The user must return to a complete playable instance with the original enablement and settings.

| Step | Launcher behavior | Failure test |
|---|---|---|
| Discover | Distinguish current, newer, offline, unsupported and failed lookups. Cache the last valid catalog with its age. | One provider times out. No false “up to date” status. |
| Resolve | Freeze one plan for the entire instance. Include exact versions, source, digest, dependencies, exclusions, game revision, hooks, pack pins, overrides and enabled bits. | Catalog changes mid-update, incompatible cycle or revoked version. Show the dependency chain. |
| Authorize | Preserve origin, native-code trust, user pins and disabled state. Ask separately for a genuinely new trust decision. | Content becomes native, source changes or a package requests new capabilities. Stop before executing it. |
| Stage | Check space, download and verify exact artifacts, resolve native dependencies once and build one compatible set. Keep the active instance untouched. | Partial download, checksum failure, build error, disk full or concurrent launch. |
| Exercise | Start an isolated scratch instance. Load content, verify hook behavior, reopen a disposable world, reload resources and join a compatible local server. | A load-only test passes while an item, hook or saved registry fails. |
| Commit | Flush the staged generation, journal and pointer. Swap atomically under an instance lock. Retain a last-known-good generation. | Kill at every durable boundary. Next launch resolves entirely to old or new. |
| Undo | One visible action restores packages, generated client, lock and compatible configuration. Snapshot before save migration and protect newer player changes. | Undo after a world has evolved. Preserve both versions and explain any incompatible save. |

**Author experience.** Diff the versioned hooks in `native-hooks.json`, check signatures and observable behavior against previous releases and report the exact incompatible dependency. Generate a migration guide and tested patch for safe mechanical changes. Keep the existing semantic-version resolver and version-pinned native rebuild path. Test content-only `.hmod`, native and combined bundles, historical `.hnmod`, locked `.hpack`, GitHub updates and registry updates. Keep Java instance compatibility on its own track.

**Success metrics.** For routine compatible updates require one action from the installed-mods view, zero manual downloads or terminal commands and one-action recovery. Include fresh and cached installs of 1, 10 and 100 packages. Report time to playable at p50, p95 and worst, bytes downloaded, native rebuild count, success count, unintended enablement, lost settings and number of mixed generations. Require zero silent changes, mixed generations or data losses. Test the GUI and CLI against the same plan.

**Cross-check the world.** A mod that alters biome ordering, blocks, world generation, lighting or shaders must invalidate precisely the affected LOD data, even if counts stay constant. A cosmetic menu update should reuse unaffected pages. Reopen a world after an upgrade and an undo and compare derived results to clean rebuilds.

## 10 · Hardware and load matrix

**All hardware stays the parent claim.** Maintain a versioned registry of actual CPU model, architecture, core topology, system RAM, storage, adapter, memory type, OS, backend, driver, display, thermal and power state. Publish the exact tested set, every failure and remaining gaps. A machine with an unavailable backend receives an explicit status. A passing sample establishes only the tested cells.

| Axis | Minimum starting set | Expansion rule |
|---|---|---|
| Hardware | Low-core CPU and non-Apple integrated graphics, handheld APU, older discrete 2 GB GPU, modern AMD, Intel and NVIDIA, Apple unified memory and Intel Mac | Add the weakest known device for every new driver, architecture or distinct failure. Include low RAM and thermal throttling. |
| Backend | Windows Vulkan and DX12, Linux Vulkan and supported GL paths, macOS Metal. Software rendering for diagnosis. | Capture the adapter actually selected, timestamp support, indirect drawing support and fallbacks. |
| Display | 1280 × 720, 1920 × 1080, 2560 × 1440 and 3840 × 2160 at native resolution. Uncapped, capped and VSync regimes. | Check actual framebuffer, focus, refresh, scaling, HDR, multiple windows and resize. |
| Distance | Near 8, 12, 16, 32, 48 and 64. Far off, 64, 128, 256, 1,024 and 4,194,304. Full and Reduced separate. | Store requested and effective distance. Exercise transitions, yaw, zoom and high altitude. |
| Worlds | Seed 1234, a held-out seed set, flat, normal, large imported region saves, custom dimensions, sparse and dense edits, extreme height | Stratify by occupied chunks, changed blocks, entropy, vertical complexity and dimension count. Preserve actual input digests. |
| Conditions | Empty cache, warm cache, stale cache, slow disk, low free space, recording, background build, power saving and thermal soak | Run combined stress, then isolate each driver of a regression. A warm hit never substitutes for a cold result. |
| Play | Single player, LAN, remote, shader and resource packs, content and native mods, fresh and upgraded instances | Add the smallest reproduction of each field failure permanently. Never erase the original trace. |

**Two known traps.** On this snapshot, non-Apple integrated GPUs have a 128-chunk distance cap. The dedicated-server LOD protocol offers up to 1,024 chunks with eight requests in flight and 64 tiles per second. A requested maximum can silently become a much smaller job. Check `lod.distance`, `lod.effective_distance`, the source and the expected manifest. Preserve server authority. Test compressed subtree transfer or authorized index snapshots as negotiated future extensions.

### The scenario ladder

| Run | Reproducible workload | Why it matters |
|---|---|---|
| W01 | Reproduce the four standard flights and the nine-position planner test. Repeat ocean at distance 32. | A historical Windows run recorded 1,189 average FPS, 155 FPS 1% low and 68 FPS 0.1% low over ocean. Re-establish on the candidate. |
| W02 | Fly into new terrain at 16, 33 and 64 blocks/s. Snap-turn 180°, zoom, reverse and cross zero. | Catches stale generations, work wasted behind the camera and seam churn. |
| W03 | Eight long teleports, Nether and End trips, repeated portal traversal and reconnect with a delayed old reply. | Exercises epoch changes, outstanding transfers and memory release. |
| W04 | Run the stock mob, item, frame, chest, sign, banner and particle stress scenes. Add moving lights, transparency and water. | Separates CPU preparation from overdraw and sorting. |
| W05 | Fill and clear regions, run pistons, floods, TNT, fire and redstone. Move the camera during light propagation. | Forces edit, light and mesh invalidation on both sides of a seam. |
| W06 | Join a local dedicated server while bots explore at fixed speed. Inject jitter, loss, reordering, a refused tile and a disconnect. | Test the last authorized revision, input age, tick deadlines and request limits. |
| W07 | First-use weather, effects, menus and models. Reload assets, change packs and resize with active LOD uploads. | Detects synchronous compilation and overlapping generations. |
| W08 | Cold map while moving through dense builds, with particles, fluid edits, shader load, background I/O and sustained input. | Require Q1–Q8 observations together. Archive the first violation and the worst one. |
| W09 | Upgrade, crash at each stage, undo, reopen the edited save and repeat W08. Then run a two-hour mixed soak and 100 world switches. | Catches update damage, invalid reuse, long-term drift, leaked handles and slow backlog growth. |

**Run policy.** Start with a small deterministic failure case on every change. Run rotating pairwise combinations and mandatory compound W08/W09 scenes on each hardware class nightly. Before a scoped claim, expand to every declared combination in its manifest. Pairwise coverage guides discovery. It never certifies the omitted combinations. Track exact completed, failed, skipped and remaining cell IDs.

Alternate baseline and candidate in randomized balanced blocks on the same host. Use at least five paired fresh launches for investigation and initially 20 pairs for contested gains, with a predeclared precision rule for additional runs. Preserve every attempt and any declared exclusion with its reason. Report paired effect sizes and 95% intervals using run-level or block resampling. A confidence interval that spans a meaningful regression triggers more evidence. A single hard-limit violation still fails. Keep withheld worlds and machines separate until confirmation.

## 11 · Codex proof protocol

**Operating rule.** Every optimization ends with an attempt to break it. Every unresolved doubt becomes a named experiment with a reproducer, a measurement and a way to reject the hypothesis. A plateau does not close a ceiling claim.

### The loop for every work item

1. **Bind the claim.** Write its ID, exact workload, expected output, unit, scope, baseline commit, candidate commit, comparison method, confounders and failure condition before tuning. Lock the manifest outside the candidate change.
2. **Prove the test detects failure.** Insert one missing chunk, one stale epoch, a 50,001 ns interval, a one-byte memory violation at the strict boundary, a skipped machine and a partial mod promotion. Fail the matching rule. A verifier that accepts one becomes the next bug.
3. **Find the largest unexplained cost.** Attribute critical-path time, bytes, queue age or energy. Compare profiles with tracing on and off. Quantify the portion no trace explains. Start with correctness and hard-limit violations before polishing throughput.
4. **Challenge the design.** Compare the control with a local improvement and a structurally different approach. Remove each improvement in turn. Combine independent winners and retest interaction effects. Retain negative results so abandoned designs have a reason.
5. **Try to falsify the win.** Replay unseen worlds, cold starts, low-end hardware, reversed A/B order, larger data, malformed cache tails and adjacent settings. A different reviewer or independently implemented oracle checks the same raw evidence.
6. **Reconcile.** Show what improved, what worsened, what shifted to another device or time interval, uncertainty, remaining lower-bound gap and evidence needed next. Never turn a missing counter into zero.
7. **Continue.** Select the strongest remaining alternative. If a specific test needs unavailable hardware or data, mark that cell blocked with the exact dependency and continue another unblocked experiment. Reopen any claim whose inputs, binary, dependencies, device, driver or test oracle changed.

### What a proof of the ceiling requires

| Verdict | Meaning | Permitted next action |
|---|---|---|
| OPEN | No sufficient evidence or a live counterexample | Run the next experiment. Keep the original failing trace. |
| BLOCKED | A specific dependency for this case is missing | Record the needed resource. Continue other cases and test the verifier. |
| FAILED | One reproducible violation of the stated contract | Reduce it to a permanent test, repair it and rerun the affected matrix. |
| MEASURED | A named build passed a named finite set of cases | State that scope and uncertainty. Expand the matrix and search for a counterexample. |
| BEST OBSERVED | Best admissible candidate in a published comparison | Keep the remaining gap visible. Challenge a different representation or schedule. |
| PROVEN WITHIN SCOPE | An independently checked bound is attained or all alternatives in a precisely defined finite domain are exhausted | State the assumptions and scope. Challenge the assumptions next. Keep a broader claim open. |

For overlapping work with compulsory work amounts and independently justified maximum rates, derive a lower bound such as `T ≥ max(C/Rcpu, G/Rgpu, B/Rio, Q/Rmemory, critical_path)`. Add resources that must serialize, avoid double counting and derive separate latency and steady-state bounds. Record the proof that each term is mandatory. A measured microbenchmark peak is a comparison point unless it is justified as a hard capacity bound.

For bytes, enumerate a defined encoding family or prove an injective representation bound over a declared domain. For RAM, derive simultaneous live-state requirements, permissible sharing and what can be reconstructed before its deadline. For compute, bound indispensable outputs or dependencies, then remove any work a new representation makes optional. Report the nonnegative difference from the bound in the same units. If the observed result beats a purported bound, investigate the model or the measurement immediately.

**Worked decision.** Suppose a candidate maps in 8.7 s, averages 24,600 FPS and peaks at 505,000,000 bytes. One 71 µs gap fails continuous pacing. A missing opposite corner fails Q2 and invalidates Q3. A missing low-end device keeps the universal claim open. The next experiments are to recover that corner, replay the exact long frame and test the missing device. The favorable average changes none of those decisions.

### Enforcement in the repository

- Keep a protected workload inventory, reference outputs and verifier revision separate from the candidate. Require an independent review to change them. A performance patch cannot lower the target, trim a scenario or bless its own golden output.
- Store an immutable evidence bundle per run with build hashes, launch commands, config and fixture hashes, environment, requested and effective settings, raw events, trace loss counters, outputs, worst examples and next experiment. Compare digests on ingest. Avoid player data, game assets and credentials.
- Recompute each reported number from raw records in a separate job. Reject missing, duplicated, truncated, reordered or stale results. Measure instrument resolution and clock synchronization uncertainty. If uncertainty overlaps a strict threshold, withhold a pass.
- Require proof checks on the actual candidate and packaged binary. The existing Linux verify path can deliberately run without a GPU. Add real-adapter jobs beside it, keep parity and release checks, then bind evidence to the revision in `green_main_head` and the shipped artifact. Preserve small change reviews and the ability to roll back.
- Let development progress with honest failed baselines. Block a claim of target completion until its entire gate passes. Never let an ordinary code check certify universal performance. The included preflight recomputes native frame counts, rolling minima and worst gaps from a completion trace. It checks summary limits and evidence digests for the other claims. Trusted collectors, independent review and protected CI remain work items.

### What to challenge first

| Open question | Existing evidence | Decisive next test |
|---|---|---|
| Can the index reject out-of-domain tiles without erasing a real build? | The square trial covers the fixed fixture with fewer corner leaves. | F01 and L01. Shrink, move and expand an actual border around a saved build. Query and draw it after reopening. |
| Is blank terrain a legitimate void? | The sampling error path produces default columns. | F03. Make a single grid fail once and recover. Verify the error cannot advance the completion watermark. |
| Can foreground work stay bounded without delaying the map? | Sampling and whole-build times moved in opposite directions in the recorded worker sweep. | L05, R03 and R04. Release all workers at one instant during an ocean flight and compare completion time, deadline misses and queued bytes. |
| Is packing enough to meet the memory limit? | The hypothetical packed geometry alone exceeds the initial terrain allocation. | M03 and M05. Measure resident quads, escape rate, old geometry during fades, visible work and GPU wait across fast travel. |
| Can updating preserve exact terrain? | The launcher updates projects separately. The LOD cache key includes build identity and registry counts. | U04 and U06. Reorder two block identities under unchanged counts, fail a dependency, undo and compare every rebuilt page. |

## 12 · Reproduction and source guide

**Snapshot.** The source used for this plan pins Java Edition 26.3, protocol 777, DataVersion 5023 and Java 25. Recheck these on the branch being changed. The project maintains `roadmap/roadmap.toml` as its source and generates `ROADMAP.md`. Associate this work with `exact-far-terrain`, `smooth-frames`, `port-ledger`, `benchmarks`, `low-end-mode`, `world-entry` and `mods`. Keep the detailed register separate from the public overview.

### Baseline commands for a prepared checkout

Use an isolated disposable checkout with the project's prepared resources from a legally owned copy. Follow the repository's setup and testing instructions. The following commands are a runbook for future engineering. Only the standalone planner experiment and kit checks were run for this roadmap.

```sh
# Use a fresh shell and disposable data for each baseline or candidate.
work="$(mktemp -d)"
export HORIZON_HOME="$work/game" HORIZON_LAUNCHER_HOME="$work/launcher"
export XDG_DATA_HOME="$work/data" XDG_CONFIG_HOME="$work/config"
export HORIZON_LAUNCHER_NO_SELF_UPDATE=1 HORIZON_NO_AUDIO=1
export HORIZON_LAUNCHER_TRASH="$work/trash"
export HORIZON_LAUNCHER_CLIPBOARD="$work/clipboard"
export HORIZON_LAUNCHER_DESKTOP="$work/desktop"
cargo build --release -p horizon-client -p horizon-client-lib --bins
cargo test -p horizon-client-render --lib lod
python3 tools/server_lod_e2e.py --bin-dir target/release
cargo run --release -p horizon-world --example lod_grid_bench -- \
  .local/horizon-client/26.3 --seed 1234 --tiles 64 --levels 0,2,4,6
```

The grid benchmark isolates sampling and includes diagnostic work. The server LOD test exercises an offscreen client, a limited offer and the disabled offer. Use both to find errors. Neither certifies full mapping or real display throughput.

```sh
label="base-$(git rev-parse --short HEAD)"
python3 tools/perf_bench.py --game horizon --label "$label" \
  --distances 8,16,32 --sizes 1280x720,1920x1080 --repeats 5
python3 tools/perf_bench.py --game vanilla --label "vanilla-$label" \
  --distances 8,16,32 --sizes 1280x720,1920x1080 --repeats 5
python3 tools/pacing_bench.py --build target/release --label "$label" \
  --distances 32 --scenarios ocean,fly64,teleport,portal,tnt,fluids,reload
python3 tools/perf_bench.py --game horizon --label "stress-$label" \
  --distances 16,32 --scenes stress --repeats 5
python3 tools/pr_ready.py --base origin/main
python3 tools/parity.py --all --fresh --repeat 3
```

Use a different label per configuration and repeat block. For comparisons interleave the commands through a driver and retain separate stdout, exit status and system traces. The stock flights wait for loaded chunks before timing. Add W08 with a verified enabled LOD configuration and uninterrupted event capture. Keep the repository's audio-disabled measurements explicitly scoped. Full player-experience evidence also needs authorized audio-on measurements. A harness listed for CI remains unexecuted locally. Reconcile the 406 parity script files in the snapshot with expanded shards, host exclusions and actual completed harness IDs.

### Pinned reading list

- [Project workflow](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/AGENTS.md) · [Contribution guide](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/CONTRIBUTING.md) · [Roadmap items](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/roadmap/roadmap.toml) · [Pinned version](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-core/src/version.rs)
- [Graphic settings and approximations](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/docs/graphics.md#distant-terrain) · [Device limits](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/graphics.rs#L536-L551) · [Planner and sample timings](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod.rs#L28-L61) · [View subdivision](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod.rs#L720-L816) · [Progress counters](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod.rs#L1635-L1659) · [Acceptance of sampled data](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod.rs#L2154-L2193) · [Generator error path](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/vanillagen/lod.rs#L562-L579) · [Save overlay](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/save.rs#L4639-L4670) · [Heightmap conversion](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod/mesh.rs#L335-L411)
- [Generated cache](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod/cache.rs) · [Observed server data](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/server_terrain.rs) · [Server protocol](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/lod_net.rs#L40-L64)
- [Upload allowance](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/game.rs#L17336) · [Upload and fade](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/lod.rs#L321-L470) · [Packed quads](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/mesher/packed.rs) · [Timing gaps](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/timing.rs) · [Memory census](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/game/memory.rs) · [RSS samples](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/perf_bench.py#L249-L281) · [Windows historical run](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/benchmarks/perf/windows-9800x3d-5080-2026-10-29.md) · [Benchmark method](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/docs/benchmark.md)
- [Update all loop](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/launcher/src/mods_page.rs#L598-L685) · [Package installation](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/launcher/src/browser/horizon.rs#L641-L761) · [Versioned hooks](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/game/native_hooks.rs#L1160) · [Native rebuilds](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/launcher/src/native_mods.rs) · [GitHub mod updates](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/launcher/src/github_mods.rs)
- [Parity runner](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/parity.py) · [Linux CI](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/.github/workflows/ci.yml#L72-L80) · [Release checks](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/release_train.py)

## 13 · Task register

The register contains 57 work items linked by their prerequisites. Each item names a deliverable and the evidence that would close that work item. All start open. A passing task may establish an honest failure or a better tool while its parent target stays open. Use the companion JSON to assign work and keep the original IDs.

### Evidence

| ID and work item | Requires | Deliverable | Evidence for review |
|---|---|---|---|
| [E01](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/perf_bench.py) · **Lock the workload** · Q1, Q2, Q3, Q4, Q5, Q6, Q7, Q8, Q9 | Start | Version device, world, quality, source, cache, mod and scenario manifests. Pin the reference, observer and builds. | Replay the same input twice. Detect a changed framebuffer, range, world or build before comparing results. |
| [E02](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/timing.rs) · **Trace frame retirement** · Q5, Q6 | E01 | Propagate a frame ID from input and snapshot through encoding, GPU completion, presentation and display. | Join all events, report observer overhead and catch a skipped query, duplicate buffer and 50,001 ns gap. |
| [E03](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/game/control.rs) · **Trace mapping progress** · Q2, Q3, Q6 | E01 | Add epoch, source, error and per-stage counts to control status. Stream a per-job event log. | A sampled tile with an outstanding upload or missing detail never satisfies the full-world clock. |
| [E04](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/game/memory.rs) · **Trace residency and energy** · Q7, Q8 | E01 | Correlate host, process tree, shared pages, GPU buffers, allocations and energy with clock uncertainty. | Catch a 512,000,000-byte transient between polls and a transfer to a helper. Verify one shared page counts once. |
| [E05](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/parity.py) · **Inventory reference runs** · Q1, Q9 | E01 | Record expected parity shards, Java references, mod fixtures and isolated update homes per host. | A skipped or listed-only harness and an unavailable adapter stay visible. No assets enter the evidence bundle. |
| [E06](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/.github/workflows/ci.yml) · **Challenge the verifier** · Q1, Q2, Q3, Q4, Q5, Q6, Q7, Q8, Q9 | E02, E03, E04, E05 | Decode independent raw traces, reconcile all counters and derive thresholds in integer units. | Publish failing mutations for every target and unmodified positive controls. Preserve all failures on rerun. |

### Fidelity

| ID and work item | Requires | Deliverable | Evidence for review |
|---|---|---|---|
| [F01](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod.rs) · **Port the corner test** · Q2, Q3 | E01 | Compare the actual planner and the isolated probe. Sweep every border orientation, zoom, altitude and previous split state. | Reproduce the four corner gaps on the original snapshot and a deliberately equal gap plus overlap on a toy fixture. |
| [F02](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod/mesh.rs) · **Build the content oracle** · Q1, Q2 | E01 | Create independent vertical-run, lighting, fluid, edit and direct-reduction fixtures from exact chunks. | Compare empty End, arches, glass, lights, biomes and thin supports at every hierarchy depth. Publish first differing coordinate. |
| [F03](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/vanillagen/lod.rs) · **Split unknown from empty** · Q2, Q3 | E03, F02 | Inject a generator failure and add typed source outcomes with bounded retry and revision checks. | Only genuine void advances exact coverage. A late retry cannot overwrite newer data or erase an observed edit. |
| [F04](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/save.rs) · **Order edits and sources** · Q1, Q2 | F02, E03 | Resolve live, saved, derived, generated and observed revisions. Include deletions and registry identity. | An edited structure and an emptied chunk remain correct beyond strides 4 and 16, after unload and after reopen. |
| [F05](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod.rs) · **Prove reduction behavior** · Q2 | F02, F04 | Compare direct and recursive summaries. Preserve exact counts or leaf residuals for non-associative merges. | All ties, holes, multi-material votes and light-channel cases agree after random merge orders and partial rebuilds. |
| [F06](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/lod.rs) · **Audit the near-to-far seam** · Q1, Q2, Q6 | F03, F05, E02 | Track per-sample coverage and revision during refinement, replacement, zoom and fading. | No hairline gap, double contribution, ghost support or stale edge over the complete sequence, including transparent layers. |
| [F07](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/server_lod_e2e.py) · **Test remote authority** · Q2, Q3 | F03, F04 | Exercise allowed offers, refusal, revoked access, silent server, stale observations and a reused server identity. | No unauthorized requests or wrong-world cache hits. Missing authority is explicitly counted in world-level results. |
| [F08](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/parity.py) · **Compare play and saves** · Q1, Q2 | F05, F06, F07, E05 | Replay LOD on and off versus pinned Java behavior on integrated, LAN and dedicated paths. | Match ticks, RNG, interactions, collision, chunk data, saves and network events. Keep unexplained visual differences open. |

### Mapping

| ID and work item | Requires | Deliverable | Evidence for review |
|---|---|---|---|
| [L01](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod.rs) · **Separate coverage and visibility** · Q2, Q3 | F01, F04 | Prototype the square index with declared dimension and save extents while keeping the camera culler. | Every active domain has zero holes and multiple owners across the nine positions, held-out borders and shifted extents. |
| [L02](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/save.rs) · **Stream a cold manifest** · Q2, Q3, Q7 | L01, F03 | Build a bounded region and edit enumerator using independent header reconciliation. | Allocated, corrupt, live, absent and deleted records reconcile with a full scan under a byte cap. |
| [L03](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod.rs) · **Propagate exact deltas** · Q2, Q3, Q8 | L02, F05 | Dirty changed leaves, parents, light dependencies and edge halos only. Coalesce repeated changes by epoch. | Random edit sequences match full rebuilds. Publish fan-out, useful work and discarded work per edit. |
| [L04](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-world/examples/lod_grid_bench.rs) · **Compare sampling kernels** · Q2, Q3, Q8 | F03, F05, E04 | Benchmark direct grids, shared lattices, palette scans, scalar and SIMD paths, decoration halos and worker-local scratch. | Exact fixtures agree at each level and dimension. Separate useful stage time from setup, diagnostics and output. |
| [L05](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/streaming.rs) · **Balance worker service** · Q3, Q6, Q7 | L02, L04, E02 | Sweep sampler, mesher and storage concurrency with foreground reservations and aging. | Compare time to the last correct result, latency and peak bytes on 2, 4, 8, 12 and higher thread counts. No starvation. |
| [L06](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/lod_net.rs) · **Measure network mapping** · Q2, Q3, Q6 | F07, L03 | Compare independently compressed authorized pages and incremental server snapshots with the current tile protocol. | At equal server limits, report time, source accuracy, wire bytes and gaps under retries and disconnects. |
| [L07](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/game/control.rs) · **Publish a complete epoch** · Q2, Q3 | L03, L05, S06, F06 | Tie a durable root to source edits, active views, upload fences and final handoff. Reopen with repair disabled. | Reconstruct T0 through T6 and invalidate a deliberately unfinished write, fade or pending edit. |
| [L08](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/pacing_bench.py) · **Run the mapping gate** · Q2, Q3, Q6, Q7 | L06, L07, R04, M04 | Execute cold, warm and changed-world trials under motion across dimensions. Track explicit materialization separately. | Give each workload its actual last completion, critical path, strict ten-second verdict and exact slowest job. |

### Storage

| ID and work item | Requires | Deliverable | Evidence for review |
|---|---|---|---|
| [S01](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod/cache.rs) · **Freeze canonical storage** · Q2, Q4 | F02, F04 | Create versioned canonical bytes and a train, validation and held-out corpus spanning generated and observed data. | Independent decoder agrees for every fixture including arbitrary heights, empty runs, fluids, light and reordered states. |
| [S02](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod/cache.rs) · **Search field layouts** · Q4, Q8 | S01 | Test palette, run, delta, mask and raw encodings with safe escapes. Keep the existing HLOD reference. | Byte-exact round trips. Explain wins and regressions by corpus and count decode work and scratch. |
| [S03](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod/cache.rs) · **Sweep pages and codecs** · Q3, Q4, Q7 | S02, E04 | Compare page sizes and compression choices including the full dictionary and random-access index. | Publish allocated bytes, cold seek tail, peak scratch, decode CPU, temporary space and total mapping time. |
| [S04](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod/cache.rs) · **Bound region handles** · Q3, Q4, Q7 | S01, E04 | Compare shared locking with sharded handles and independent reads. Set limits for descriptors and decoded bytes. | Profile lock wait and queue age. Stress simultaneous open, read and eviction on adjacent and sparse regions. |
| [S05](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/server_terrain.rs) · **Bind derived data to semantics** · Q2, Q4, Q9 | S02, F05 | Fingerprint registry ordering, generator, mod, content and format inputs. Compare shared pages and sparse residuals. | A cosmetic change reuses valid pages. An equal-count palette change invalidates affected pages. Preserve unique observations. |
| [S06](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod/cache.rs) · **Rehearse recovery** · Q2, Q4, Q7 | S03, S04, S05 | Add compacted generation roots, validation and rollback. Interrupt at every durable boundary, including low-space migration. | Every restart gives a complete old or new generation. Report peak disk and RAM during recovery, with zero source loss. |
| [S07](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod/cache.rs) · **Prove the codec comparison** · Q4, Q8 | S06 | Run the bounded partition search with complete costs and verify small streams by exhaustive enumeration. | Publish the optimal partition within the stated family, omitted alternatives, held-out results and next challenge. |

### Rendering

| ID and work item | Requires | Deliverable | Evidence for review |
|---|---|---|---|
| [R01](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/pacing_bench.py) · **Reproduce the worst frames** · Q5, Q6, Q8 | E02 | Run ocean at 32, fixed flights, portals and first-use scenes under native presentation. | Attach joined traces for the slowest and first missed frames. Split GPU work, CPU work and waits. |
| [R02](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/game/integrated.rs) · **Protect input and ticks** · Q1, Q5, Q6 | R01, E05 | Compare immutable foreground snapshots with synchronous queries. Trace user events across simulation boundaries. | Preserve order, response and 20 TPS semantics. Show all missed opportunities and input-to-photon maxima. |
| [R03](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/lod.rs) · **Bound completion bursts** · Q5, Q6, Q7 | R01, E03 | Compare full draining with byte-limited queues, revision coalescing and expiring work lists. | Measure worst drain, queue age and resident bytes during a synchronized completion burst. No progress loss. |
| [R04](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/lod.rs) · **Split uploads safely** · Q2, Q5, Q6 | R03, F06 | Chunk oversized transfers, keep prior geometry to the correct fence and retire old fades via an expiry queue. | Hand off exact coverage under load. Include oversize tasks, previous meshes, queue depth and both time and byte budgets. |
| [R05](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/gpu_culling.rs) · **Compare visibility paths** · Q1, Q5, Q8 | R01, F02 | Run CPU, GPU indirect and conservative fallback paths against a no-cull draw oracle. | Zero wrongly rejected samples in moving, occluded, translucent and custom-pack scenes. Explain draw-call and energy shifts. |
| [R06](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/submit.rs) · **Shorten submit waits** · Q5, Q6, Q8 | R01, E04 | Measure queue depth, encoder finish and the existing submit thread by backend. Compare one and multiple in-flight frames. | Report GPU retirement cadence, presentation delay, blocking spans and power, including the slowest frame. |
| [R07](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/reuse.rs) · **Eliminate cold-path hitches** · Q1, Q5, Q6 | R01, E04 | Trace first-use variants. Compare descriptor reuse and selective advance preparation with lazy builds. | Cold cache and pack reload pass without stale shaders. Account for every byte and millisecond moved to startup. |
| [R08](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/entity_batch.rs) · **Stress dense rendering** · Q1, Q5, Q8 | R05, R06 | Sweep entity batching, persistent transforms, overdraw and translucent ordering using identical world replays. | Correct reference pixels and HUD. Compare useful work and energy per frame in isolated and mixed stress scenes. |
| [R09](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/frame_gen.rs) · **Audit the native frame claim** · Q5, Q6, Q8 | R02, R04, R07, R08, M05 | Join continuous completion, physical presentation and response traces during W01–W09. | Per-cell rolling minima, worst gaps, queue age and lost-frame counters survive independent recomputation. Exclude generated frames. |

### Memory

| ID and work item | Requires | Deliverable | Evidence for review |
|---|---|---|---|
| [M01](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-threads/src/process_memory.rs) · **Reconcile resident peaks** · Q7, Q8 | E04 | Account for every subsystem, GPU allocation, mapping and transient in a synchronized byte ledger. | Reconcile platform and internal totals within measured error. Preserve unknown bytes and publish upper bounds. |
| [M02](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/game/memory.rs) · **Share immutable sections** · Q1, Q7 | M01, F02 | Compare uniform sections, compact lighting, copy-on-write snapshots and parked-level retention. | Source hashes and lifetime tests stay exact during independent edits. Report actual unique bytes before and after. |
| [M03](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/mesher/packed.rs) · **Pack far geometry** · Q2, Q7, Q8 | M01, F05 | Add exact rectangle records with an escape layout. Measure packing rate by level, material and pass. | Each decoded vertex matches the reference. Count actual GPU bytes, shader time and fallback frequency. |
| [M04](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/upload.rs) · **Limit work in flight** · Q3, Q6, Q7 | M01, L05, S04 | Reserve bytes before sampling, building and staging. Release on cancellation, expiry and fence retirement. | A burst, canceled job and slow consumer cannot exceed the reservation or lose visible work. Report peak scratch. |
| [M05](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client-render/src/gfx/arena.rs) · **Reclaim residency** · Q5, Q6, Q7 | M03, M04, R04 | Sweep arena growth, page reuse, fence-safe release, target aliasing and fragmentation under repeated zoom and resize. | Record high-water, live and reserved bytes plus lifetime overlap. No stall or use-after-retirement during churn. |
| [M06](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/crates/horizon-client/src/game/memory.rs) · **Test the simultaneous peak** · Q7, Q8 | M02, M05, S06 | Run cold mapping, stress, reload and rollback. Reconcile device and host memory on discrete and unified hardware. | Record each run's maximum in bytes and compare strictly with 512,000,000. Detect swap, deferred frees and persistent growth. |

### Mod updates

| ID and work item | Requires | Deliverable | Evidence for review |
|---|---|---|---|
| [U01](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/launcher/src/mods_page.rs) · **Break the current batch** · Q9 | E01, E05 | Use two dependent packages and a disabled third. Fail the second install and mutate the catalog. | Record the previous and resulting installed states and the exact failure transition. Add an offline lookup case. |
| [U02](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/launcher/src/native_mods/dependencies.rs) · **Lock the plan** · Q9 | U01 | Resolve all versions and origins once. Include hook requirements, disabled state, trust, pins, dependencies and conflicts. | GUI and CLI produce one deterministic plan. Conflicts identify the exact edge and leave the instance untouched. |
| [U03](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/launcher/src/browser/horizon.rs) · **Stage a whole generation** · Q1, Q9 | U02 | Verify artifacts, preserve user decisions, build a single compatible native set and test it in a scratch home. | A bad digest, origin change, revoked file or build failure leaves no active changes or unapproved execution. |
| [U04](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/launcher/src/mods_page.rs) · **Commit or undo atomically** · Q9 | U03 | Add an instance lock, journal, generation pointer and recoverable previous state across supported filesystems. | Power-loss simulation at every boundary, disk full and concurrent launch produce no mixed generations or data loss. |
| [U05](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/native-hooks.json) · **Test hook compatibility** · Q1, Q9 | U02, E05 | Generate an API diff and exercise previous content, native, combined and pack formats. Supply migration examples. | Author receives a precise diagnosis. Build, actual hook behavior, serialization and server join agree with the declared contract. |
| [U06](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/launcher/src/native_mods.rs) · **Check world continuity** · Q1, Q2, Q9 | U04, U05, S05 | Upgrade a world-affecting mod, a cosmetic mod and an incompatible pack. Undo after a save change. | Compare cache and save against clean generation, keep both save versions and preserve disabled packages and settings. |
| [U07](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/launcher/src/mods_page.rs) · **Measure the whole workflow** · Q9 | U06 | Run 1, 10 and 100 package instances with warm and cold state from launcher and CLI. | Report actions, terminal steps, time to playable, downloads, builds and recovery. Rehearse one-action undo. |

### Integration

| ID and work item | Requires | Deliverable | Evidence for review |
|---|---|---|---|
| [X01](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/perf_bench.py) · **Join all workstreams** · Q1, Q2, Q3, Q4, Q5, Q6, Q7, Q8, Q9 | E06, F08, L08, S07, R09, M06, U07 | Run one packaged candidate on W08 and W09 with immutable settings. Include a previous stable comparator. | Every verdict references the same artifact, quality and input set. Expose all regressions and missing cells. |
| [X02](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/pacing_bench.py) · **Challenge the frontier** · Q3, Q4, Q5, Q6, Q7, Q8 | X01 | For each limiting stage test an alternate representation, schedule and work-elimination approach. Revert each winning component alone. | Show per-cell deltas, uncertainty, interaction effects, cost transfers and every remaining counter-hypothesis. |
| [X03](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/docs/benchmark.md) · **Replay on held-out hardware** · Q1, Q2, Q3, Q4, Q5, Q6, Q7, Q8, Q9 | X01 | Vary adversarial worlds, drivers, backends, thermals, combined loads and input timing with an independent runner. | Publish the exact inventory and gap list. Minimize each counterexample and add it to mandatory coverage. |
| [X04](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/docs/benchmark-report.md) · **Review the bound** · Q3, Q4, Q5, Q6, Q7, Q8 | X02, X03 | Check compulsory work, capacities and search space independently. Look for models that invalidate the proposed lower bound. | Give a scoped certificate or a quantified gap and next experiment. A plateau cannot qualify. |
| [X05](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/tools/release_train.py) · **Enforce the claims** · Q1, Q2, Q3, Q4, Q5, Q6, Q7, Q8, Q9 | X03, X04 | Require protected verifier, real adapter evidence, independent review and packaged-artifact replay for claimed targets. | Try a stale SHA, wrong device, missing trace, bypassed test and relaxed threshold. Every one blocks promotion of the claim. |
| [X06](https://github.com/TheApple05/horizon/blob/7535b39bb4c7a82ed45527ef67f60c3ab458b831/roadmap/roadmap.toml) · **Reopen on change** · Q1, Q2, Q3, Q4, Q5, Q6, Q7, Q8, Q9 | X05 | Link field failures, changed inputs and new architectures to a revisioned challenge register. Rehearse rollback. | A simulated new counterexample withdraws its dependent verdict and starts a fresh linked investigation. Run continuously. |
