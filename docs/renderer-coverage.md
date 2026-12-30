# Reading renderer coverage

`horizon-ctl status` reports two groups under `renderer`.

- `gpu_timing` is null without a timer. When present, every attempt is
  missing, invalid, successful, failed or unresolved. Sum the five counts
  and check against `attempted`. Busy or disabled slots are missing. Zero,
  reversed or nonfinite samples are invalid. Failed readbacks count once.
  Outstanding reads stay unresolved. The GPU duration distribution includes
  only successful samples. It cannot establish a native presentation rate.
- `lod_handoff` counts meshes awaiting upload, tiles or sections in transition
  and whether a job is pending. An empty queue still requires independent
  checks for GPU completion, visible revision and presentation.

Sampling status scans live renderer state. Measure its cost separately.
These fields add no blocking GPU readback. Repeated removals and replacements
of a pending tile reuse its queue entry until consumed. This bounds redundant
entries per key, with no claim of a global limit on upload bytes.

The [generated terrain cache](../crates/horizon-client-render/src/lod/cache.rs)
keeps at most eight open HLOD regions on each of eight shards. A read that
finds an absent path returns before eviction and leaves the slot available.
The next lookup checks the path again so a second sampler can publish it.
A failed open after a successful path check can still cost an eviction.
Measure repeated probes and reopen churn separately.

The [save reader](../crates/horizon-client/src/save.rs) uses a different cache.
It records which chunks exist in Anvil files, including missing files, for up
to ten seconds in 2,048 groups of 4 × 4 regions per dimension. A write through
the same save handle invalidates the affected header. A worker that copies a
miss keeps the original deadline. A decoded observation has a separate
30-second lifetime and retains its own deadline. The next request rechecks
expired data. A mesh already on screen requires a separate refresh.

## GPU times for measured draws

`scene_replay` reports one `gpu_frame_ms` entry for each measured call in a
view, indexed from zero. A number is elapsed time in milliseconds between
the draw's GPU timestamps. The array is null if the device lacks timestamp
support. With support, unresolved or absent samples keep their positions.

| Entry | Meaning |
| --- | --- |
| `skipped` | The call returned before attempting a timestamp. |
| `missing` | The timer had stopped or the next slot was busy. |
| `invalid` | A timestamp or the converted duration failed validation. |
| `failed` | Reading the mapped result failed. |
| `pending` | The consumer did not collect a result before closing the view. |

For example, `[3.0,"missing",5.0]` has three calls and two GPU samples.
The accompanying `gpu_ms` summarizes just the numbers. It is null when
there are none. `render_call_ms` includes all measured calls and
`cpu_encode_ms` includes the calls that drew a frame. The per-pass medians
are rolling history. They can include warmup, drain, earlier-view or
screenshot work. These measurements leave presentation and display
latency unverified.

The example reserves room for the requested count, calls `render_measured`
and then makes up to 16 ordinary draws while measured results are pending.
The timer associates an index with the slot when it begins a measured draw.
Returning the list with `take_gpu_frame_times` closes the interval. A late
read can still advance the lifetime counters but cannot fill a new view.
Only measured draws need the result list. Callers should limit each batch
and take it before starting the next one.

Run `cargo test --locked -p horizon-client-render --lib gfx::timing::tests::`
and `cargo test --locked -p horizon-client-render --example scene_replay`.
The software Vulkan job also requires completed isolation, success, failed
readback and report checks. In an independent replay with two warmup calls
and three measured draws, collecting by arrival order gave the wrong list
on 13,675 of 15,625 synthetic schedules. In 7,084 of these it appeared to
have all three samples despite a gap. Check draw identities independently
when testing other submission paths and devices.

## Retention and submit waits

Take `status.renderer.audit` before and after the same camera path. Measure
the cost of collecting it separately. Record every frame with the independent
observer when analyzing a native throughput claim.

| Field | Scope |
| --- | --- |
| submit_thread, submit_receives | Thread availability, cumulative completed receives, total and maximum nanoseconds inside the receive call. Null if unavailable or contended. This omits lock wait and work that overlaps the caller. |
| frame_encode_ns, frame_wait_ns | Last CPU frame accounting. Display scanout and queue retirement need their own timestamps. |
| gpu_culling_supported, indirect_draw_calls | Compare supported and active indirect drawing with the CPU path and an unculled reference. |
| retained_pipeline_objects | Shader modules, layouts and pipelines still retained. Individual sizes and compile latency require separate observation. |
| entity_scratch_bytes | Capacity of the grouped vertices and per-material run tables. Excludes allocator overhead. |
| solid_arena, translucent_arena | Page count, reserved bytes, free bytes and largest contiguous free range. Memory retained after removal and actual residency require a physical trace. |

Run the following on each available backend with isolated homes.

```sh
cargo test --locked -p horizon-client-render --lib -- gfx::upload:: gfx::arena:: gfx::submit:: gfx::gpu_culling:: gfx::reuse:: gfx::entity_batch:: mesher::packed:: --nocapture
cargo test --locked -p horizon-client-render --lib -- --ignored --exact gfx::entity_batch::tests::benchmark_entity_batch --nocapture
```

An initial unoptimized Linux run under concurrent build load exposed a
counterexample. For 65,536 mixed-material quads the baseline took 5,077,117 ns
per iteration and grouping took 12,087,288 ns. At the same count with one
material the times were 5,160,043 and 1,135,039 ns. Both outputs agreed.
Repeat with release builds and reversed trial order before changing policy.

The follow-up [release comparison](../roadmap/1to1/experiments/entities/README.md)
alternates order and preserves all 2,100 pairs, including the rejected
prototype. The renderer caps recorded runs at 4,096 per call. Extra quads
use stable placement by material. Track retained capacity separately from
the count of live descriptors.
