# Challenge a candidate across workloads

Use `python3 -m tools.horizon_proof.frontier compare plan.json report.json`
for independently measured cost intervals in a frozen comparison.
The plan has three objects.

- `builds` maps baseline, candidate and additional design or ablation names to
  distinct SHA-256 binary digests.
- `cells` maps every required repeat and held-out cell to its complete identity.
  Include the frozen workload digest, machine and driver, display, assets, input
  and settings. Register W08 and W09 for every machine before collecting.
- `bounds` maps each cell to one lower bound per objective. Use null when the
  bound lacks an independent justification. Keep the derivation and review
  with the report.

The comparison can detect a missing observation only for a cell in the
frozen plan. It cannot discover a device or a workload left out of that plan.
Before interpreting a comparison, reconcile its cells against the independent
device inventory and the [workload matrix](README.md), including the planned
repeat and held-out assignments. Keep omissions open even when every declared
cell has a result.

The report carries `plan_sha256` and a list of `observations`. Each observation
has `cell`, `identity`, `design`, `binary`, `correct` and `costs`. Identity and
binary must match the plan and correctness must be independently established.

For registered review, [the frozen frontier receipt](CODEX.md#freeze-the-frontier-review)
pins the baseline observation and every challenge input before candidate
measurement. The required gate recomputes the candidate cost upper values
from the combined capture and checks each declared lower-bound calculation.
An accepted receipt is still subject to independent examination of the
baseline, capacity witness and actual challenge results.
Use inclusive [lower, upper] pairs of nonnegative integers for map_ns, gap_ns,
latency_ns, peak_bytes, lod_bytes, cpu_ns, gpu_ns and energy_uj.

The tool returns every missing pair, contradictions to proposed bounds, signed
candidate cost differences, residual upper gaps and the set of undominated
builds across **all** cells. One design dominates another only when it cannot
be worse under the given intervals and is strictly better somewhere. A
contradiction or hole suppresses the frontier. Audit the intervals, cell
completeness and cost transfers separately. A zero gap or a frontier of one
is insufficient for a universal verdict.

To rehearse a regression, run
`python3 -m tools.horizon_proof.frontier withdraw F03`.
The output lists affected tasks including transitive dependents. In the same
change, link the first failing input to the task record, withdraw dependent
review packets from the active register and preserve them in history. Recheck
the failing cell before any renewed review. The command itself is read-only.
