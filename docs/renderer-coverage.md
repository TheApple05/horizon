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
