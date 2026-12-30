# Measure simultaneous physical residency

E04, M01 and M06 use [residency.py](../../tools/horizon_proof/residency.py) to reduce a **single, complete capture** for Q7. The strict threshold is 512,000,000 bytes. The reducer consumes evidence from an independent observer. It does not collect platform data or turn allocator reservations into measurements of resident pages.

```sh
python3 -B -m tools.horizon_proof.residency --demo
python3 -B -m unittest discover -s tests -p test_horizon_residency.py -v
python3 -B -m tools.horizon_proof.residency profile.json events.jsonl
```

The demo exercises a one-nanosecond violation. Host and device each peak at 300,000,000 bytes. A shared 300,000,000-byte backing counts once. After the game requests retirement, a helper adds 212,000,000 bytes before the device actually releases its backing. The combined peak reaches exactly 512,000,000 bytes at event 5. The demo succeeds when the reducer detects the violation. To inspect the inputs, run the next block in an empty scratch directory where the module is importable.

```python
import json
from tools.horizon_proof.residency import demo
profile, events = demo()
with open("profile.json", "x") as f:
    json.dump(profile, f)
with open("events.jsonl", "x") as f:
    for event in events:
        print(json.dumps(event), file=f)
```

## Freeze the observation before launch

A reviewer must bind the profile, observer, raw sources, device, binary and workload to one run. Include all workers, the integrated server, child processes, shared libraries, driver allocations, mapped files, caches and helper processes. Use process incarnation IDs or stable observer aliases and retain their process-tree binding. The reducer checks that every declared owner and memory space was observed, and rejects additions. It cannot discover an omitted process on its own.

```json
{
  "schema": "horizon-residency-1",
  "kind": "synthetic",
  "run": "shared-transfer",
  "duration_ns": 10,
  "clock_error_ns": 0,
  "counter_error_bytes": 0,
  "processes": {
    "game": {"terrain": ["host", "device"]},
    "helper": {"jobs": ["host"]}
  }
}
```

Use `kind` equal to `capture` for observed data. Supply documented error bounds for the clocks and independent physical counter. Both errors are nonnegative integers. Use `unknown` as an owner for unresolved attribution. The profile must include at least one host and one device lane. Hash the profile using the module's `profile_hash` function, which uses SHA-256 over sorted, compact Python JSON with ASCII escapes. Identity strings use printable ASCII, up to 128 characters with no edge whitespace. The profile and each JSONL line are limited to 65,536 bytes. Keep the protected profile separate from the candidate.

## Align registered gameplay captures

For [combined review](CODEX.md#raw-captures-required-for-registered-review), add a `gameplay` object to the protected residency profile before recording. Set the profile's `run` to the cell ID. The following example starts a one-second frame measurement two seconds into a longer residency trace.

```json
{
  "start_ns": 2000000000,
  "duration_ns": 1000000000,
  "host": "game",
  "device": "game",
  "workload_sha256": "<same workload digest as the frame profile>"
}
```

Bind `host` and `device` to the corresponding process identities in `processes`. The start offset must be the frame clock's zero on the residency timeline. The duration must match the full active frame interval. Preserve the independent clock alignment and evidence of joint capture for review.

For each space, `gameplay_gaps_ns` totals the time without a known resident backing in that process during the half-open interval from start to end. A shared physical extent can cover both spaces. A helper's allocations cannot mask a missing game allocation. The reducer leaves any positive gap or uncertain clock alignment open. It still charges the full trace's peak, including launch and shutdown. Standalone diagnostics may omit `gameplay` and then return null for coverage. A continuous allocation alone cannot establish the workload's authenticity.

## Normalize the raw trace

Each line is one atomic transition with exactly `seq`, `ns`, `op`, `platform_bytes` and the fields below. Use unsigned 64-bit integers for all numbers. Sequence starts at zero and increases by one per event. Times are nondecreasing nanoseconds. Equal timestamps use the observer's actual sequence order. If order is uncertain, supply a positive clock error that covers it. Capture from before first residency through final teardown. Emit explicit transitions for all physical arrivals and departures including evictions and migrations.

| Operation | Extra fields | Meaning |
| --- | --- | --- |
| `start` | `profile_sha256` | First event at zero on an empty ledger |
| `map` | `id`, `process`, `owner`, `space`, `backing`, `bytes` | Admit a positive-sized resident extent or verified alias. Mapping IDs strictly increase from a positive value. |
| `retire` | `id` | Optional release request. Charge the mapping until actual release. |
| `unmap` | `id` | End one live mapping. Reject duplicate frees. |
| `swap` | `bytes` | Positive observed swap-out traffic. Emit separate unmaps for lost residency. |
| `steady` | none | Optional repeat of the same quiescent workload point. Retain both growth above the first observation and the largest later increase. |
| `end` | `lost_events`, `swap_out_bytes` | Exact declared end time, no remaining mappings, zero losses, matching swap total |

Normalize overlapping physical ranges into disjoint extents first. Give every new physical incarnation a strictly increasing positive `backing` integer. A live backing may be referenced at multiple addresses, in another process, or from host and device. Every alias must cover that **same entire extent** with the same byte count. Never infer aliasing from size, a virtual address or identical contents. Use `null` for unknown physical identity. It receives a separate full charge in the upper bound. A helper copy gets a fresh backing. A transfer that retains physical identity maps the receiving alias before releasing the sender's alias.

`platform_bytes` is an independently observed, simultaneous, deduplicated physical total just after that transition. Include unrelated-to-allocator residency within the frozen process scope. Use `null` if unavailable. Never fill a gap with an interpolated RSS poll, a copied ledger value or an assumed zero. Any missing counter leaves the combined upper bound null. Keep OS and driver observations, calibrated error evidence, process inventory and evidence of loss-free event delivery for independent verification.

## Read the result

The reducer charges each backing once globally, once per relevant memory space, and separately per process and owner. These individual peaks can occur at different times. The global peak comes from the event sequence. An uncertainty sweep retains released references for twice the clock error, covering early admission and late release. The maximum over that sweep and the platform upper envelope gives the conservative combined upper bound. This assumes every transition has a matching independent counter with the stated accuracy. A missing counter precludes a finite result. The lower bound uses individual extents, the platform lower envelope and, with exact ordering, the simultaneous known backings.

The output records the peak sequence, time, space breakdown, upper-bound witness, unexplained bytes, swap, maximum observed retirement delay, checkpoint growth and trace digest. Unknown identity, unknown ownership and discrepancies outside measurement error remain visible. The algorithm retains live records and releases in the clock-error window. Large errors can require retaining a substantial portion of the trace.

| Result | Interpretation |
| --- | --- |
| `EXCEEDED` | The lower bound reaches the limit. Exit 1. |
| `OPEN` | The upper bound is missing or reaches the limit, or attribution, swap or growth needs investigation. Exit 1. |
| `BELOW_LIMIT` | This trace's upper bound is strictly below the limit and the listed guards are clean. Exit 0. |
| Invalid input | The trace fails structural checks. Exit 2. |

A large first checkpoint can conceal subsequent growth. At 400, 300, 350
and 390 MB, `steady_growth_bytes` above the first observation remains zero.
The largest rise from any earlier checkpoint (`steady_max_increase_bytes`)
is 90,000,000 bytes. Its `steady_growth_witness` records the two events.
Use only repeats of the same quiescent workload. Temporary peaks between
visits still count toward the limit. The reducer reports
`steady_checkpoints` and keeps a rise of even one byte open for investigation.
A rise by itself does not establish a leak. Fewer than two visits provide
no comparison.

Repeat actual cold mapping, reload, rollback and stress runs with matching checkpoints on discrete and unified hardware. Keep each failed trace. Optional checkpoint growth is a diagnostic, and absent checkpoints say nothing about leaks. This reducer cannot establish energy, complete workload coverage, authenticity, or results for other devices or runs. Synthetic data is for verifier tests only.

## Check retained meshes during a handoff

Use the offscreen [Vulkan example](../../crates/horizon-client-render/examples/lod_handoff_memory.rs)
in a disposable test home with a working window system. It creates its own
geometry, textures and hidden window. From the repository root, run

```sh
D=$(mktemp -d)
HORIZON_HOME="$D/game" HORIZON_LAUNCHER_HOME="$D/launcher" \
XDG_DATA_HOME="$D/data" XDG_CONFIG_HOME="$D/config" HORIZON_NO_AUDIO=1 \
HORIZON_LAUNCHER_NO_SELF_UPDATE=1 HORIZON_TELEMETRY_URL=off \
cargo run --locked -p horizon-client-render --example lod_handoff_memory
```

The first mesh uses 36 slots. During replacement, the old mesh remains
allocated alongside 12 new slots. A second replacement keeps the original
36 and the latest 20. After the fade, only 20 remain. Removing the tile
must leave no live vertices. Repeat 64 invalid uploads with missing bounds
and check that arena occupancy stays unchanged. Each invalid upload once
lost 6,144 bytes on the tested Linux software Vulkan configuration.

Compare requested vertex bytes with the occupied ranges in the solid and
translucent arenas. Packed solid quads occupy their actual packed length.
Water quads use four slots. A range may include padding, and an empty page
can stay reserved for reuse. The three values describe overlapping storage.
Never add them together or substitute them for a simultaneous physical
residency trace. The portable unit test also counts both animated layer
lists until the stand-in is released.

The example emits the Vulkan adapter, backend and driver as JSON on stderr.
On stdout the initial seven rows are followed by eight batches with 1, 64,
256 and 1,024 tiles in ascending and descending order. Each batch records
the initial range, two overlapping generations, a third superseding the
second, and removal in a different order. All removals must restore the
initial occupied byte count. The large batches exercise arena ownership
without rendering or waiting for a physical display.

### Follow empty pages into the release queue

An empty page can move from an active arena to the renderer's deferred
release queue at the start of a frame. Include both separately in a
snapshot. After a batch is removed, the probe records five more frames.
It checks the original vertex page sizes plus the sorted index pages
against `deferred_buffer_bytes` in both the renderer audit and its resource
census. The first three advances keep these buffers. On the fourth,
the queue hands the batch off to a background thread.

Three offscreen runs on Linux software Vulkan each reported 25,165,824
vertex page bytes and 2,097,152 sorted index page bytes before trimming.
The first model omitted those indices. The observed queue then held
27,262,976 bytes on each of the first three visits and zero on the last
two. These are requested buffer sizes. The background thread, outstanding
GPU work and driver may extend the lifetime. Reconcile them with independent
allocation and physical residency events before counting actual release.
