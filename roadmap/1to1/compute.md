# Replay compute and energy counters

E04 and X01 require independent work and energy measurements over the
same gameplay window as the [physical memory trace](residency.md). A
one-byte attachment previously passed registered replay with all three
totals set to one. The [reducer](../../tools/horizon_proof/compute.py)
now derives the totals from the captured counters. Only a complete
registered packet invokes this check. The summary preflight alone cannot
validate a measurement.

## Freeze the observer

Before measurement, retain the observer binary, raw clock calibration,
counter definitions, process aliases and the basis for the physical
limits under independent review. Keep observer costs in the measured
run. Preserve each native counter stream alongside the normalized samples.
The reviewer controls the profile digest in the protected plan.

Put `compute-profile.json` beside the compute JSONL file. The example
shows the fields required for a single device. Use real lowercase SHA-256
digests and the same device ID and cell name as the plan.

```json
{
  "schema": "horizon-compute-1",
  "kind": "capture",
  "run": "cold-01",
  "device": "desktop-01",
  "processes": ["game", "helper"],
  "observer_sha256": "<observer binary digest>",
  "workload_sha256": "<workload lock digest>",
  "start_ns": 2000000000,
  "duration_ns": 1000000000,
  "clock_error_ns": 0,
  "max_gap_ns": 500000000,
  "cores": 4,
  "max_power_uw": 120000000,
  "modulus": {
    "cpu_core_ns": 18446744073709551616,
    "gpu_busy_ns": 18446744073709551616,
    "energy_uj": 100000000
  }
}
```

Use the sorted process IDs from residency, including workers and helpers.
Use the start offset, duration and workload digest from its gameplay
window. Every sample must describe the same instant on that timeline.
A missing counter, uncertain alignment or unobservable reset leaves the
run open. This schema requires exact timing and whole units. Where the
instrument cannot provide them, retain native data for a separate review.

| Cumulative reading | Scope and physical bound |
| --- | --- |
| `cpu_core_ns` | Sum scheduled execution time for the process tree in core-ns, including terminated workers. At most `cores` executing logical processors at once. |
| `gpu_busy_ns` | Time with any attributed work running on the measured GPU. Count parallel engines once. Elapsed query spans can include idle time. |
| `energy_uj` | Total system input energy in whole microjoules from one independent cumulative meter. Keep idle cost. Use a justified instantaneous upper bound in microwatts including spikes. A sustained design rating alone is insufficient. |

## Record the samples

Each line holds unsigned integer readings plus a digest of the exact
profile bytes. For instance, a single sample could read

```json
{"seq":0,"ns":2000000000,"profile_sha256":"<profile digest>","lost":0,"resets":0,"cpu_core_ns":6000000000,"gpu_busy_ns":700000000,"energy_uj":90000000}
```

Start at sequence zero, increment by one, include both exact endpoints
and sample at increasing times no more than `max_gap_ns` apart. The
observer reports cumulative losses and resets since the start. Both must
remain zero. Supply the exact modulus in each normalized unit, including
for a 64-bit counter. Keep every reading in the interval from zero up to
but excluding the modulus.

The maximum physical advance between samples must be strictly smaller
than the modulus. A decrease then denotes one wrap if the reset check
is clean and the resulting advance respects the cap. Reject ambiguous
intervals even when the readings increase. Energy rounding uses a single
cumulative meter. Over **every** contiguous span, measured energy may
exceed the physical cap by strictly less than a microjoule. At a ceiling
of 500 W two consecutive one-nanosecond intervals cannot both add a
whole microjoule. Checking each in isolation missed that violation.

The sums of observed advances must be positive and match the three report
fields exactly. Reproduce the synthetic controls from the repository root.

```sh
python3 -B -m unittest discover -s tests -p 'test_horizon_compute.py' -v
python3 -B -m unittest discover -s tests -p 'test_horizon_captures.py' -v
```

These checks establish consistency under the declared bounds. Independent
review still has to verify meter provenance, the process scope, device
attribution, alignment and calibration. Compare equal work across repeated
cells and include transfers and idle baselines before assessing Q8.
