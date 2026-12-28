# Implementation and remaining proof

The task register distinguishes work in progress from completed measurements.
An active task has an implementation or a reproducible test in this checkout.
All nine product targets remain open. These are the first experiments against
the baseline at `7535b39bb4c7a82ed45527ef67f60c3ab458b831`.

## Evidence

| Tasks | What can be checked now | Next counterexample |
| --- | --- | --- |
| E01 | [Freeze the workload](workload.md) and compare repeated runs. Synthetic replays catch a one-frame range change. | Validate observer provenance and actual cold state on the target machine. |
| E02, E03 | [Renderer coverage](../../docs/renderer-coverage.md) counts missing and invalid timestamps. [LOD diagnostics](../../docs/lod-index.md) distinguish plan, sample and handoff work. | Join native frames to input, display and actual fences. Zero pending CPU jobs alone is insufficient. |
| E04, M01, M06 | [Process peaks](../../docs/benchmark-report.md) and [backing lifetimes](residency.md) catch transient residency, including a one-nanosecond synthetic 512,000,000-byte violation. An ordered checkpoint comparison also catches a later 90 MB rise below the initial 400 MB. | Compare a physical trace with platform and allocator totals on both unified and discrete devices. Energy remains unmeasured. |
| E05 | [Inventory reference runs](../../tools/parity_inventory.py) across trusted prepared hosts. A successful exit with a skipped harness leaves a gap. | Run every expected shard against locally prepared 26.3 references. |
| E06, X05 | [Required proof checks](CODEX.md#the-required-verify-check) reject changed plans, reuse of a digest across different artifact roles and replayed native timelines. A repeated digest in the same role needs a separate provenance check. | Independently audit collector provenance, evidence roles and all raw-to-summary reductions. |

## Terrain and rendering

| Tasks | Reproduction and result | Next counterexample |
| --- | --- | --- |
| F01, L01, M01 | [Ordered addresses](../../docs/lod-index.md#preserve-the-order-of-clipped-addresses) use eight bytes per leaf slot and keep negative coordinates in their original order. The [diagnostic](../../crates/horizon-client/src/game/control.rs) emits rows and computes their area together. A standalone scan took longer with compressed addresses. | Compare complete command latency, including JSON, on physical machines. Preserve independent area and overlap checks for every dimension and exercise frequently changing views. |
| F01, L01 | [Index tests](../../crates/horizon-client-render/src/lod/index.rs) independently sweep nine positions and shifted bounds. A camera-only plan leaves corner gaps. The spatial index covers the tested positions once. | Validate source content per dimension. The index alone performs no sampling. |
| F06, L03 | [Revisited terrain](../../crates/horizon-client-render/src/lod.rs) preserves the visible override before replacing or evicting a summary. [Handoff tests](../../crates/horizon-client-render/src/lod/handoff_tests.rs) cover deletion back to seed values, an outdated mesh from a prior view and aiming across a coarse mixed cell. | Check actual pixels after upload, external saves, telemetry and frame time during repeated eviction. |
| F03, F07 | [Sampler failure](../../crates/horizon-client/src/vanillagen/lod.rs) and [network refusal](../../crates/horizon-client/src/lod_net.rs) distinguish a failed or short grid from a valid empty one. | Inject delayed replies across disconnects and dimension changes with an authoritative server. |
| L02, L03, M01 | [Region occupancy](../../crates/horizon-world/src/region.rs) uses the first 4,096 header bytes for LOD presence and delays the writable sector bitmap until mutation. [File tests](../../crates/horizon-world/tests/world_io.rs) compare 1,024 slots at nine lengths and verify the surviving payloads after a clear and a write. | Compare high sector positions and malformed headers independently. Measure first-mutation latency, memory and file waits on physical devices. |
| F04, L02, L03, M01 | [Saved region regressions](../../crates/horizon-client/src/save/lod_tests.rs) force delayed writes after a new build and a deletion, then reopen the Anvil region outside the LOD cache. Both had stale data. The [header cache](../../crates/horizon-client/src/save.rs) kept 8,193 region keys during a sparse walk. A limit of 1,024 individual files caused repeated opens on the 2,048-region replay. The new limit is 2,048 groups of 4 × 4 per dimension, with a bitmap only for existing files. | Replay concurrent writers and filesystem failures. Capture frame delays during header reads. |
| L03, M01, R03 | Run `cargo test --locked -p horizon-client-lib --lib revisit_spaced_region_headers -- --nocapture` for [four laps](../../crates/horizon-client/src/save/lod_tests.rs) with every eighth region present. A separate file replay with extracted production code measured 2,048 probes and 249,872 retained allocation bytes at stride four, down from 659,472 bytes with the unbounded map. | With 4,096 regions at stride four and every 32nd file present, the separate Linux replay took 16,344 probes versus 4,096 for the unbounded map. Test compressed misses and overlapping read workers. Check reopens, lock time and peak memory together. |
| F02, F04, F05 | [Save regressions](../../crates/horizon-client/src/save/lod_tests.rs) use the actual writer. A cached miss concealed a build, a fresh sampler returned old decoded data and queued detail missed a pending write. An uneven 16–15 material vote tests direct reduction. | Test external writers, registry changes, full lighting, arbitrary reductions and already-submitted GPU data. |
| F02, F04, L03, M01 | [Worker and queued detail tests](../../crates/horizon-client/src/save/lod_tests.rs) preserve the original header and decode deadlines across samplers. With a second save handle the old worker still showed heights 42 and 69 at 31 seconds. A new reader and the revised worker saw 76 and 93. A 4,096-operation collision replay checks exact eviction order. Replay wall-clock expiry separately with `cargo test --locked -p horizon-client-lib --lib persistent_worker_converges -- --ignored --nocapture`. | Cache expiry applies at the next sample. Check already uploaded meshes and new observations during a moving view. Replay writes during decode and simultaneous replacements. |
| M01, L03 | [Worker lookup](../../crates/horizon-client/src/save.rs) limits recency tracking to 128 entries. In 12 paired Linux debug runs of 120,000 calls each, the first indexed candidate took 86% less time on an empty 128-chunk loop. A stride of 256 then exposed a long chain. A revised hash still lost all 12 pairs on alternating colliding keys. The final lookup checks full keys and searches sorted slot numbers on a hint miss. For this pattern with a shared clock the median dropped to 14.12 ns from the original deque’s 22.17 ns in an isolated optimized replay. After churn, full metadata grew by 256 bytes per worker. | Recheck positive and negative hits under release optimization. Measure hostile coordinate collisions and shared allocation lifetimes with many workers. |
| F02, F03, F04, L02 | [Retained-header regression](../../crates/horizon-client/src/save/lod_tests.rs) warmed only membership, then removed or truncated either the region or its external payload. A persistent worker kept reporting generated terrain after restoration in all four cases while a fresh worker recovered. Failed reads now expire immediately. The next sample saw the restored height through 32 repeats. | Measure repeated retries on a permanently unreadable file. Distinguish failed terrain from a generated preview in the displayed result and check the handoff on a live server. |
| F04, L02, L03, L05 | [Region and decode races](../../crates/horizon-client/src/save/lod_tests.rs) blocked an unrelated read and a write for five seconds, cached a recoverable error as missing terrain and started eight replacements at expiry. Region I/O now runs outside the lock. At both deadlines eight late readers shared one fresh result in 50 repeats. In 12 paired warm-filesystem trials, eight readers opening disjoint dense regions finished their first pass 76.6% sooner by median against 5542e65. | With eight readers sharing delayed files, first-pass time rose 2.5% and process CPU rose 33.4%. Retest on native slow storage with concurrent saves, failed inputs and more than 64 active keys. |
| F04, L03, L05, M02 | [Saved terrain](../../crates/horizon-client/src/save.rs) shares a cold decode for the same chunk and save revision. It tracks up to 64 active requests per save and skips empty headers. [Regression tests](../../crates/horizon-client/src/save/lod_tests.rs) found duplicate results with eight readers and an expired result when joining a slow read. They cover both deadlines, later edits, failed inputs and full tables. | Compare CPU time, allocation peaks and worst waits at one and many readers. Repeat with slow external writes, incompatible palettes and independent GPU handoff checks. |
| L02 | [Saved-record audit](../../docs/lod-audit.md) checks structural inventory in a closed world. | Compare live revisions with a separate content decoder. Generated regions cannot substitute for the save. |
| E01, L02, L07, L08 | [Registered coverage](mapping.md#bind-a-registered-run-to-its-source-world) checks the exact workload, bounds, signed source runs, per-run digests and producer paths through reopen. [Replay tests](../../tests/test_horizon_captures.py) reject the same workload label attached to another request. | Independently compare the frozen manifest with every source dimension and saved edit. Check the content oracle and real T0–T6 traces. |
| L07, L08 | [Mapping clock](mapping.md) reconstructs the last required result and rejects unfinished work, branches missing from durable reopen and a ten-second boundary. [Regression tests](../../tests/test_horizon_mapping.py) include a visible reduction omitted from the saved map. | Capture live T0–T6, validate the oracle and reopen with repair disabled. |
| R03 | [Queue tests](../../crates/horizon-client-render/src/gfx/lod.rs) coalesce repeated remove-and-replace operations for the same tile. | Stress simultaneous distinct keys, slow fences and worst-case upload bytes. |

## Storage and updates

| Tasks | Reproduction and result | Next counterexample |
| --- | --- | --- |
| F02, S04, S06 | [Failed write tests](../../crates/horizon-world/tests/world_io.rs) show a read-only region replacing an external body on disk and a rejected clear hiding a chunk in memory. Check the mode first, reserve a unique sibling and write the new stub before replacing the body. A forced failed stub write left the previous bytes intact. Three failed renames and a retry kept the expected sector order. | Interrupt after replacing an existing external body and before publishing its header. Test unequal compression methods, partial headers, cleanup and durability across host restarts. |
| F02, L02, S04 | [Region writer tests](../../crates/horizon-world/tests/world_io.rs) reproduce a surviving chunk overwritten after another location released a shared sector. Clearing or rewriting a location now preserves every intersection with remaining owners. An independent first-fit model matched 3,218 file snapshots including 630 controls without overlap. | A flagged region scans up to 1,024 locations per free. Measure damaged worlds with repeated writes. The small clean layout took 5.1% longer overall in a separate 16-pair replay. Exercise interruptions during replacement of external files. |
| S01, S03, S07 | [HLP2 experiment](../../docs/lod-audit.md) charges metadata, reopens canonical bytes and verifies a finite partition search. A header bit flip escaped payload-only checks. The revised decoder rejects it. | Test real regions larger than the single-page cap. Include random read cost and corruption recovery. HLP2 remains an offline experiment. |
| S02, S07 | [HLC1 minimum-size verifier](../../tools/lod_column_proof.py) checks all edges and independently reopens the attaining layout. The [HLX1 experiment](../../docs/lod-audit.md#challenge-the-codec-family-with-a-surface-predictor) undercuts the five-codec bound on the same inputs by extending the codec menu. | Broaden the input family, test different codecs and include seek time, update costs and physical allocation. |
| S04 | [Region cache](../../crates/horizon-client-render/src/lod/cache.rs) keeps at most 64 locked regions. A genuine miss previously hid a file published by a second sampler. The next read now retries absent, stale and busy files. [Missing paths](../../docs/lod-audit.md#reading-after-another-sampler-writes) cost a metadata lookup and leave open regions in place. | Profile repeated misses and lock waits on remote and local filesystems. Test competing writers in a full shard and per-worker memory across many caches. |
| S02, S04, M01 | [Region index and writer](../../docs/lod-audit.md#index-memory-and-writer-limits) reject unrepresentable columns before publication. The [index tests](../../crates/horizon-client-render/src/lod/cache/entries.rs) check every local slot against global-coordinate lookups across promotion and repeated repairs. | Test sparse lookup cost, peaks across worker caches, allocator overhead, damaged inputs and end-to-end mapping on held-out worlds. The smaller index changes no on-disk bytes. |
| U01, U02, U03, U04, U07 | [Browser update tests](../../launcher/src/browser/installed/tests.rs) and [move rollback](../../launcher/src/browser/installed/transaction.rs) check version, state, ownership and partial failure. Batches of 1, 10 and 100 generated local packages preserved active bytes after a corrupt last download. | Exercise native rebuilds, real world continuity and the complete workflow through a playable frame. |

## Run the first checks

Use disposable homes as specified in [AGENTS.md](../../AGENTS.md). The fixture
tests do not require a player's assets. Record ignored or resource-dependent
cases separately.

```sh
python3 -B -m tools.horizon_proof.registry
python3 -B -m unittest discover -s tests -v
cargo test --locked -p horizon-client-render --lib lod
cargo test --locked -p horizon-client-render --lib gfx::timing::
cargo test --locked -p horizon-client-lib --lib save::lod_tests
cargo test --locked --manifest-path launcher/Cargo.toml --lib browser::installed
```

Retain the exact failing input and the build identity for every retry.
The later experiments below extend the same dependency graph.

## Further implementations and challenges

These updates extend the initial tests. Active means there is now a concrete
path to exercise. Fixtures, models and software-adapter checks leave the
end-to-end acceptance tests outstanding.

### Terrain and storage

| Tasks | Change and evidence | Remaining check |
| --- | --- | --- |
| F05 | [Direct versus recursive](../../crates/horizon-client-render/src/lod/reduction_tests.rs) compares 12 revisions of 85 cells per revision with randomized child order and exact counts. Spans below −64 exposed an Overworld assumption. The sweep now begins at the first actual boundary. | Exercise complete modded dimension saves, fluids and edits alongside light propagation. |
| F06, L03 | [Rapid refinement](../../crates/horizon-client-render/src/lod/handoff_tests.rs) holds previously drawn parents through sampling and meshing, including near cutouts. Coarse planned tiles also wait for observations. Three tests reproduced early release. | Sweep real camera reversals, coalesced edits, missing source data and GPU upload delays. Compare rendered depth and ownership in each affected pixel. |
| F06, L03, R05 | [Retirement tests](../../crates/horizon-client-render/src/lod/handoff_tests.rs) hold the near mesh through queued, coalesced and running observations. An old mesh accepted before a newer edit could release a cutout in the same update. [Visibility](../../crates/horizon-client-render/src/gfx/lod.rs) now follows the drawn peak until its shorter replacement takes over. | Replay unload, reentry and a moving camera together. Check every pixel and fence while a replacement waits behind other uploads. Measure the extra bounds and outstanding job records. |
| F06, L03 | [Handoff and refresh](../../crates/horizon-client-render/src/lod/handoff_tests.rs) cover an observation arriving before a coarse tile, a retiring near mesh awaiting a new ancestor and a switch from reduced to full detail. | Compare moving-camera pixels, GPU fences, changed light halos and edit amplification during a cold build. |
| F08 | [Replay audit](../../tools/lod_replay_audit.py) compares three routes with vanilla and LOD off and on. Generated save and frame mutations check that a shared client error still differs from the pinned reference. | Record all nine actual synchronized runs with prepared references. |
| L04 | [Release density experiment](experiments/density/README.md) checks column and shared lattices. [Grid benchmark](../../crates/horizon-world/examples/lod_grid_bench.rs) splits kernel, diagnostic and dump time. | Run the resource-backed cases for each dimension on an idle machine. |
| L05 | [Worker sweep](../../tools/horizon_proof/worker_sweep.py) replays arrivals, byte reservations, starvation protection and sampler, mesher and storage caps for 2, 4, 8, 12 and 16 workers including one reserved foreground slot. | Calibrate stage times against actual contention. A model cannot substitute for thread traces. |
| F04, L06 | [Server far chunks](../../crates/horizon-client/src/lan/far.rs) drop a cached miss on an edit, forgetting a level or opening a replacement world under the same level name. Tests check nearby misses, other levels and delayed reads. | Exercise disk-backed updates and guest movement across dimensions with live encoding and transport delays. |
| L06 | [Transport regressions](../../crates/horizon-client/src/lod_net/client/transport_tests.rs) cover reordered replies, timeouts, cancellation and unsupported grids. The stalled sender previously emitted expired requests. Two-tile in-process fixtures exchanged 22 request and 8,738 response bytes for 512 columns. | Repeat through real sockets with server limits, packet loss, jitter and disconnects. |
| S02 | [Whole-column pages](../../docs/lod-audit.md#splitting-a-chunk-into-column-pages) test per-page byte planes, signed height gaps, palettes, both light bytes and raw fallback. | Evaluate alternative split boundaries and latency on held-out regions. |
| S05, S06 | [HLOD cache](../../crates/horizon-client-render/src/lod/cache.rs) compares ordered registry and generation inputs. The [v2 cache](../../docs/lod-audit.md) checks the chunk address and payload and locks each open region. Tests inject torn tails, altered addresses and competing independent indexes. | Validate power loss, lock behavior across platforms, changing mod inputs, and the cost of a cold rebuild. |

### Frame pacing and memory

| Tasks | Change and evidence | Remaining check |
| --- | --- | --- |
| R01, R09, E06 | [Delayed samples](../../tests/test_horizon_frames.py) keep 20,000 native completions and every scanout on time while a 55 ms tick first appears at 100 ms. The checker previously accepted that delay and stale guards. | Measure real camera age and display opportunities under sustained pressure with an independent hardware clock. |
| R01, R09 | [Ordered marker](../../tools/horizon_proof/frames.py) checks measured photon order even when worst latency stays unchanged. [Regression tests](../../tests/test_horizon_frames.py) reject one-nanosecond reversals within a scan and across scans while preserving ties. | Validate marker timing and uncertainty at a fixed position on a physical display. Compare different scanlines separately. |
| R01, R09 | [Joined traces](frames.md) pair GPU retirement with input, ticks and display. Two synthetic 50,001 ns gaps fail even with 20,000 frames in the measured second. | Capture continuous native windows during all W01–W09 scenarios. |
| R02, M02 | [Ordered snapshots](../../crates/horizon-client-render/tests/chunk_snapshots.rs) compare synchronous values and retained copies through block, light and biome changes. A repeated write to a shared dense section now retains 12,352 backing bytes where the eager detach used 24,704 in the fixture. | Compare contention, actual physical pages, tick deadlines and parked worlds. |
| R04, M04 | [Staging](../../crates/horizon-client-render/src/gfx/upload.rs) splits oversized buffer writes inside one encoder. A growing 64-frame test previously requested 262,144 bytes in one staging slice. Each slice fits 65,536 bytes now, with byte-checked readback on software Vulkan. | Measure total bytes in flight, extra commands, scratch, texture uploads and fence latency on physical devices. |
| R05, R06, R07, R08, M05 | [Renderer audit](../../docs/renderer-coverage.md) measures time inside the submit receive call, indirect calls, retained pipeline objects, entity scratch and arena space. Software Vulkan exercised the GPU culler, queue ordering, arena reuse and repeated uploads. | Replay native backends and compare no-cull pixels, pack rebuilds, lock waits, cold compile time, queue depth, energy and presentation. |
| R08, M04 | [Entity batch comparison](experiments/entities/README.md) keeps all timing pairs. At 262,144 varied quads the candidate saved 5,677,056 bytes of scratch. It was slower in 293 of 1,400 pairs. | Recheck single-material inputs and measure full-frame latency under mixed load. |
| M01, M05 | [LOD handoff probe](residency.md#check-retained-meshes-during-a-handoff) checks both generations during a fade, supersession, release and 64 rejected uploads against arena occupancy. A missing bound previously lost the allocation. | Exercise delayed GPU submission, device loss, overlapping uploads and many concurrent replacements while sampling physical residency. |
| M03 | [Rectangle packing](../../crates/horizon-client-render/src/mesher/packed/rectangle_tests.rs) uses eight formerly unused bits to encode both extents in a 24-byte record. The production WGSL function reconstructs 24,576 vertices in a 6,144-rectangle software Vulkan fixture. A nonrectangular quad keeps its original vertices. | Measure real-world packing rates and additional shader cost across materials, packs, levels and passes. |

### Updates and review

| Tasks | Change and evidence | Remaining check |
| --- | --- | --- |
| U03, U07 | [Local registry tests](../../launcher/src/browser/horizon/tests.rs) replay an escaped directory name. Previously the launcher looked for literal URL escapes. Decode local paths once, preserve plus signs and require the remote index to refuse file URLs. The ten-package [CLI batch](../../tools/mod_batch_smoke.py) now uses Unicode, spaces and a literal percent escape. | Replay normalization differences across filesystems and update a local pack with disabled dependencies. Recheck rejection of tampered files and remote file references. |
| U04, U07 | [Recovery tests](../../launcher/src/browser/installed/transaction/tests.rs) interrupt publication and rollback. The [CLI smoke test](../../tools/mod_batch_smoke.py) exercises batches of 1, 10 and 100 generated packages. | Check OS-specific locks and storage barriers, power loss and game launch. |
| U03, U04, U06, U07 | [Opt-in backup and offline restore](../../launcher/src/browser/installed/transaction/undo.rs) and [launcher controls](../../launcher/src/mods_page.rs) retain one eligible batch. Crash tests interrupt rotation and explicit undo. The [CLI](../../tools/mod_batch_smoke.py) challenges edits, pins, revoked and missing releases, disabled state, save sentinels and repeated undo. | Repeat on target filesystems and signed registries. Compare actual saves and LOD caches through a real world launch. Verify executable mod compatibility separately. |
| S04, U04 | [Data migration](../../launcher/src/data_location/tests.rs) and [region ownership](../../crates/horizon-client-render/src/lod/cache.rs) retry with duplicate Unix descriptors still open. Both originally remained locked after the owner dropped its handle. The new guards release the OS lock explicitly. | Exercise inherited handles on other platforms and interruptions during relocation on separate filesystems. |
| U03, U06, U07 | [Pack updates](../../launcher/src/browser/installed/updates.rs) preserve the selection ID for referenced packs and retained ZIPs. The [CLI test](../../tools/mod_batch_smoke.py) installs three releases with different filenames, rejects a missing historical name and restores a selected pack offline. | Test selection changes from a running game, interrupted updates on more filesystems and a pack whose compatibility changes between releases. |
| U06, U07 | [CLI smoke](../../tools/mod_batch_smoke.py) now compares a [generated save](../../tools/mod_save_probe.py) after each mod operation. The old marker check missed an external chunk overwritten after failed update, retry, undo or repeated undo. Check two launcher backups, edited palettes with unchanged region timestamps, metadata, a deletion marker and an HLOD page across each 1, 10 and 100 package batch. | Compare regenerated terrain and cache keys in the game with the changed biome definition active. The fixed cache key here only tests preservation. Verify real signed and native updates through a playable frame. |
| U05, U06 | [Hook audit](../../tools/mod_compat_audit.py) checks API changes. [Launcher fixtures](../../launcher/src/browser/installed/tests.rs) check generated compressed saves, settings and package continuity. | Exercise real native builds, world regeneration and server joins across versions. |
| X01, X02, X03, X04, X06 | [Cross-device comparison](frontier.md) checks pinned digests and exact cell identities, flags missing observations in declared cells and exposes cost transfers and contradictions to proposed bounds. The read-only withdrawal command lists affected tasks. | Independently inventory every device and held-out cell, record failures and withdraw affected packets. Challenge every bound and ablation. All nine targets are open. |

### Run a worker model

The worker sweep accepts one JSON object with `budget_bytes`, `age_ns` and
`jobs`. Each job contains a unique string `id` and integer `arrival_ns`,
`priority`, `reserve_bytes`, `sample_ns`, `mesh_ns` and `store_ns`.
Give a smaller priority number to urgent jobs. Keep the reservation until
storage completes. The model excludes queue overhead, retries and CPU
interference. Run `python3 -m tools.horizon_proof.worker_sweep jobs.json`.

### Reproduce launcher checks

```sh
cargo build --locked --manifest-path launcher/Cargo.toml --bin horizon-launcher
python3 -B -m tools.mod_batch_smoke launcher/target/debug/horizon-launcher
python3 -B tools/mod_compat_audit.py native-hooks.json native-hooks.json
```

The smoke test creates temporary homes. For a compatibility comparison replace
the first catalog with a reviewed earlier version. Never modify a player's
installation or stage an update into a real game home for a test.
