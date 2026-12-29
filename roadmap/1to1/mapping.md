# Time the last correct mapping result

Use the frozen plan from the independent content oracle and a lossless capture
of one mapping request. Keep both files off the public tree when they describe
a player's world.

```sh
python3 -B -m tools.horizon_proof.mapping PLAN.jsonl EVENTS.jsonl
python3 -B -m unittest discover -s tests -p test_horizon_mapping.py -v
```

Exit 0 means a complete declared inventory finished within the time budget.
Exit 1 means it missed the deadline. Exit 2 means the trace failed validation.
The tool prints the last job, longest individual job, longest dependency chain
by active work and per-stage completion times. Waiting time is included in
elapsed time. Independent work may overlap. The total is the last completion
minus T0 plus both endpoint uncertainties. Exactly ten seconds fails.

## Freeze before capture

Both files use one UTF-8 JSON object per line and at most 65,536 bytes per
line. Use a single monotonic timebase with integer nanoseconds. For example,
the plan begins with a scope followed by one row per required result.

```jsonl
{"schema":"mapping-1","dimensions":["overworld"],"epoch":22,"revision":"edit-17","workload":"W08","cache":"cold"}
{"id":"o-index","dimension":"overworld","stage":"T1","after":[],"expected":"b2c7ca7acaccc58711f77c253c50f3dcae55e5990824540b4e0742949890d779"}
```

Use unique job IDs in dependency order. Record the independently expected
SHA-256 of canonical output at each boundary. Include all required dimensions,
leaves, edits, parent reductions, edges, durable roots, visible handoffs and
readbacks. Every dimension needs all six stages. Where a dimension has no
visible work, the oracle must independently verify the empty visible set.
A camera index alone cannot supply this inventory.

Every inventory, sample, reduction and publication job must feed an independent
reopen. A result can pass through other jobs at the same stage before advancing
through T1 → T2 → T3 → T4 → T6. A direct edge to a later stage cannot replace
a missing link. T5 may cover only the visible subset. This rule rejects an
unpublished reduction even when the renderer displayed it and all counters read
zero. The independent oracle must still confirm that each declared consumer
actually used its inputs.

| Stage | Required predecessor | Counters that must all be zero |
| --- | --- | --- |
| T1 inventory | T0 request | unresolved_records, multiple_owners |
| T2 samples | T1 | unknown_cells, stale_cells, pending_samples, pending_detail |
| T3 reductions | T2 | dirty_parents, dirty_edges, pending_edits |
| T4 durable publish | T3 | unsynced_writes, pending_index |
| T5 presented handoff | T3 | pending_meshes, pending_jobs, transitions, pending_fences, unpresented |
| T6 independent reopen | T4 | repairs, failed_queries, unchecked_queries |

## Capture completions

For a standalone trace, the first event has exactly `plan_sha256` over the original plan bytes,
`request_ns`, `uncertainty_ns`, `epoch` and `revision`. Record T0 when the
request is accepted, before discovery and sampling. Give each completion
its continuous sequence number starting at one. In registered replay, follow the
[clock binding](CODEX.md#charge-the-entire-mapping-interval) for shared and
separate mapping runs. Order by completion time.
Read the actual output independently, including the revision. End T5 at
presentation and T6 after reopen with repair disabled. A completion looks
like this if the T1 output matches the example plan.

```jsonl
{"id":"o-index","seq":1,"epoch":22,"revision":"edit-17","begin_ns":500,"end_ns":510,"actual":"b2c7ca7acaccc58711f77c253c50f3dcae55e5990824540b4e0742949890d779","pending":{"unresolved_records":0,"multiple_owners":0}}
```

These fragments are intentionally incomplete. The tests include a complete
synthetic plan with T5 and T6 completing in either order. Always retain failed
and incomplete runs. The reducer checks consistency of declared evidence.
Independently audit source coverage, dependency completeness, correctness,
collector accuracy and the observer's cost before making any product claim.

## Bind a registered run to its source world

The standalone `mapping-1` example above checks the declared job graph and
clock. A registered packet must also supply source coverage. Use `mapping-2`
and put the following four files beside each other in the cell directory.
Run the same reducer as CI before submitting the packet.

```sh
python3 -B -m tools.horizon_proof.mapping mapping-plan.jsonl mapping-events.jsonl \
  --lock workload-lock.json --world world-inventory.jsonl
```

1. Freeze the complete save and registry before measurement. Record the
   [world directory fingerprint](workload.md), dimension extents, epoch and
   revision independently. Prepare `world-inventory.jsonl` outside the save.
   Include it as `files.world_manifest` in the workload specification. Freeze
   the specification into `workload-lock.json`.
2. In `mapping-plan.jsonl`, change the scope schema to `mapping-2` and add
   `workload_sha256`, the digest of those exact lock bytes. Use the same
   digest for the frame and residency profiles. The workload must name
   the same scenario, cache state, cell and observation duration.
3. Capture `mapping-events.jsonl` with the T0 record above and complete
   all stages. Add `spans` to each T1, T2 and T6 completion only. The job
   supplies the dimension. Enter the exact source coordinates and revision
   on each span. At T2 and T6 include `actual` for the independently observed
   canonical column content. Use an empty array for a support job that owns
   no spans. Job output digests and completion counters still apply.

### Inventory and observations

The inventory starts with `schema` equal to `mapping-world-1`, the same
`epoch` and `revision` as the plan, `world_sha256` equal to the locked
world directory fingerprint, `registry_sha256` for the pinned registry and
`bounds` mapping each planned dimension to `[x0,z0,x1,z1]`. Bounds are in
signed chunk coordinates with exclusive upper ends. Each subsequent line
describes full-height chunk columns on one Z row. This fragment covers
three columns with X equal to −2, −1 and 0.

```jsonl
{"dimension":"overworld","z":7,"x0":-2,"x1":1,"revision":"edit-17","expected":"b2c7ca7acaccc58711f77c253c50f3dcae55e5990824540b4e0742949890d779"}
```

Order runs within a dimension by Z then starting X. Use one unambiguous,
independently audited serialization of full column content and record the
version with the oracle. Pin the length, order, coordinates, lighting, block
states and revisions of the columns. Retain the original bytes privately.
The inventory gives their expected SHA-256 per run. At T1 omit `dimension`
and `expected` from each observed span. At T2 and T6 omit `dimension` and
replace `expected` with `actual`. Split long lists across jobs before the
65,536-byte line limit.

The check requires disjoint runs and exact coverage inside each rectangle.
Saved runs outside a rectangle remain mandatory. Extra area cannot cancel
a gap. Every run needs one owner at each of T1, T2 and T6, connected by
the required publication path. A matching digest checks agreement with
the supplied inventory. Compare the inventory independently to the actual
source, including outlying saves, deletion records and custom dimensions.
A record missing from both the manifest and the trace can evade this check.

### Cross-check private Anvil saves

When the workload manifest starts with `mapping-world-1`, the [workload
freezer](../../tools/horizon_proof/workload.py) scans the actual saved
regions using the [Anvil reader](../../tools/world_lod_audit.py). Use the
source dimension IDs, including `minecraft:overworld`,
`minecraft:the_nether`, `minecraft:the_end` and any `namespace:path` IDs
under `dimensions`. Use the same IDs in the bound plan and all source runs.
Close the world and keep the snapshot immutable during both scans.

Count each allocated slot and each timestamp without a location, including
records outside the generated rectangle. A timestamp alone is a possible
deletion. Do not infer a confirmed deletion from the marker alone. Full and
unfinished chunks both need exactly one source owner. Unknown status, bad
allocation, an unreadable payload, hidden dimension or multiple owners
prevent a valid lock. A world without records still has to pass the separate
rectangle check. Keep private saves and registry contents out of the packet.

Use a new `mapping-anvil-2` lock. The earlier scan could miss a dimension
such as `lab:ridge/region/valley` below the region folder of `lab:ridge`.
Repeat the private scan and freeze the inputs again. Renaming an old lock
does not recover the lost rows. [Audit the directory layout](../../docs/lod-audit.md#saved-records)
for ambiguous names and legacy files before capture. Check the registry
independently for dimensions with no region files.

The resulting `anvil` section in `workload-lock.json` binds the digests of
the world, source inventory and allocation census plus the region and slot
counts. The private replay repeats the scan. Registered CI checks the
reviewed lock and arithmetic. It needs a trusted capture of the lock digest
from the private scan. Independently verify the registry, source bytes,
unsupported storage formats and oracle. A fabricated lock cannot attest to
the contents of files the reviewer has never seen.

## Audit a measured worker pool

Use [worker timeline replay](../../tools/horizon_proof/worker_timeline.py) for
one pool of interchangeable workers processing uninterrupted jobs. The
[worker sweep](../../tools/horizon_proof/worker_sweep.py) separately models
alternative schedules. Keep both alongside the full mapping trace.

Freeze a job inventory for the stage before collection. Each job has a unique
ID, a positive unit count and an eligibility time on the pool's relative
nanosecond clock. Use zero only when the job is ready from the beginning.
For a measured arrival trace, lock that input independently.

```json
{"schema":"worker-plan-1","stage":"read","workers":2,"jobs":[{"id":"a","ready_ns":0,"units":4},{"id":"b","ready_ns":1,"units":3}]}
```

Record the exact plan file SHA-256, time when the pool drained, and independent
completed-unit counters indexed by worker, including idle workers. Replace the
digest placeholder with the hash over the original bytes. Intervals include the
start and exclude the end. Log order can differ from finish order.

```json
{"schema":"worker-trace-1","plan_sha256":"<digest>","drain_ns":13,"units_by_worker":[4,3],"events":[{"id":"b","worker":1,"begin_ns":9,"end_ns":12},{"id":"a","worker":0,"begin_ns":0,"end_ns":10}]}
```

```sh
python3 -B -m tools.horizon_proof.worker_timeline plan.json trace.json
python3 -B -m unittest discover -s tests -p 'test_horizon_worker_timeline.py'
```

The example's longest job is a at 10 ns. Job b finishes last at 12 ns, with
1 ns left to drain. During 8 ns a ready job could be paired with a free slot.
The checker integrates the smaller of the waiting and free counts between
clock changes. This sum has units of worker-nanoseconds and can exceed wall
time. Occupancy includes any stalls inside a job. Check thread creation,
affinity, reservations, priority, CPU time and conflicting locks before
attributing a delay. A clean report certifies neither starvation freedom nor
the ten-second target. Account for discovery, durability, handoff and fresh
queries in the full mapping trace.
