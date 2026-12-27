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

The region cache separately holds at most eight entries on each of eight
shards per cache. A missing region occupies one entry. Revisit hot regions
and record reopen churn on a working set larger than that bound before
choosing another capacity.
