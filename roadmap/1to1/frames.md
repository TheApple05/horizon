# E02, R01 and R09 · Join a frame to its response

[frames.py](../../tools/horizon_proof/frames.py) runs an offline check of one continuous, unpaused, fixed-cadence gameplay interval. It consumes **independent GPU retirement, compositor, scanout and input observations**. Renderer timestamp query counts alone cannot establish any of these events. The collector must preserve the original clocks, mappings, capture calibration, frame IDs and independent correctness checks for review.

```sh
python3 -B -m unittest discover -s tests -p test_horizon_frames.py -v
python3 -B -m tools.horizon_proof.frames protected/profile.json capture/
```

The [synthetic fixture](../../tests/test_horizon_frames.py) writes a complete one-second test capture with 20,000 native frames, 100 display opportunities, 20 ticks and one input. Its two 50,001 ns gaps fail the continuous target despite the same rolling count. To exercise the CLI in a new scratch directory from the repository root, use the following commands.

```sh
temp=$(mktemp -d)
PYTHONPATH=tests python3 -B -c 'import sys, pathlib, test_horizon_frames as t; t.fixture(pathlib.Path(sys.argv[1]))' "$temp"
python3 -B -m tools.horizon_proof.frames "$temp/profile.json" "$temp"
```

## Freeze the plan

A reviewer controls `profile.json` and its sibling `intents.csv`. Bind the planned workload to the [E01 lock](workload.md), protect the input schedule, and retain independent evidence for each eligibility rule. Use real lowercase SHA-256 digests of the exact bytes. All numerical fields are integers. The interval must be at least one second and contain an integer number of 50 ms ticks.

```json
{
  "schema": "horizon-frames-1",
  "duration_ns": 1000000000,
  "present_period_ns": 10000000,
  "inputs": 1,
  "intents_sha256": "<digest of intents.csv>",
  "workload_sha256": "<digest of workload lock>"
}
```

The capture directory contains `capture.json` and the five measured CSV files below. Record `profile_sha256`, `frames` excluding guards, `lost_events`, `observer_overhead_ns` measured by paired calibration and `clock_error_ns` per timestamp. Never subtract observation cost. A nonzero error leaves the exact rolling bound open. Lost events invalidate the capture.

Normalize clocks relative to the same origin. Write headerless CSV with one comma-separated integer record per line in ascending stream order. Do not renumber surviving events. IDs start at one for ticks, inputs and presentations. Frame IDs may start at any nonnegative value and must be contiguous. Retain one native completion at or before zero and one after the measured interval. All five measured streams and the protected schedule are required.

| File | Ordered columns |
| --- | --- |
| `intents.csv` | Input ID, earliest legal sample ns, earliest eligible tick ID, first eligible presentation ID, physical response deadline ns |
| `render.csv` | Frame ID, finished image generation, camera sample ID, tick snapshot ID, sample ns, encode finish ns, submission ns, native 0/1, correct 0/1 |
| `gpu.csv` | Frame ID, image generation, GPU start ns, GPU end ns, independent completion ns, query status |
| `present.csv` | Presentation ID, source frame ID, image generation, present call ns, compositor acceptance ns, measured scanout ns |
| `ticks.csv` | Tick ID, actual snapshot publication ns, first eligible presentation ID |
| `inputs.csv` | Input ID, OS event ns, sample ns, accepted tick ID, first affected native frame ID, observed presentation ID, measured photon ns |

### Match the records

- **Native frames.** Include both guards in render and GPU streams. Use strictly increasing image **generation** and camera sample IDs from a changing view. Reuse of a physical swapchain slot is permitted. Replaying the same finished image must retain its generation ID. Use an independent oracle for the correct flag. Any generated or incorrect frame, duplicate generation, stale snapshot or ID gap invalidates this native trace. Collect generated-frame trials separately.
- **GPU queries.** Status 0 means valid stamps. Use 1 for missing, 2 for invalid, 3 for failed and 4 for unresolved. For all four unavailable states write zeros for both GPU span stamps and retain the independent completion time. Unavailable spans never become zero-duration samples. Preserve the renderer coverage counters and original timing diagnostics to reconcile against the normalized capture, including guards and deferred callbacks.
- **Display.** Write one required opportunity per period with deadline `ID × present_period_ns`, through the last complete period. Use a period of at most 50 ms and zero phase. Only a subset of native images may reach this display. Each required presentation needs a unique matching generation, compositor acceptance and measured scanout. A late scanout misses its own deadline even when the GPU trace meets its budget. Never manufacture a scanout timestamp from a present call.
- **Simulation.** The first tick starts at zero. Tick N must publish by `N × 50,000,000` ns. Frame snapshots must match the latest published tick at camera sampling, starting with snapshot zero. The leading guard carries zero. A trailing guard sampled within the window must carry the last measured snapshot. A guard sampled later cannot go backwards or reference a tick before its start. Derive eligibility independently from the frozen rules and the display schedule. Every measured tick needs a physical view before a later tick replaces it. Keep this continuous active interval clear of intentional rule pauses and document excluded transitions separately.
- **Inputs.** Replay at least one ordered tick-mediated action. Retain events immediately before and after tick boundaries. Match the frozen eligibility row, sampled action, accepted tick, first eligible frame after publication, visible presentation and hardware photon marker. An action cannot earn credit for a later image with the same content. Use one independently observed marker at a fixed screen position for this ordered test. Photon timestamps must be nondecreasing in input order, including across scanouts. Actions shown together can tie. Preserve different scanline positions and independent response paths in separate tests with their own clocks and spatial calibration. Unobserved effects and non-tick camera inputs need separate evidence.

For this fixed-cadence protocol, take the first native frame sampled at or after each tick publishes. Its completion time divided by the display period, rounded up, gives the measured opportunity ID in the tick row. Check that ID against the joined trace. Score visibility against the earlier of that opportunity and `ceil((published_ns + 50,000) / present_period_ns)`. This response target allows one native period for fresh work before rounding up to the next display slot. A backlog of old samples can move the measured ID but cannot move that target. A later presentation counts as a miss. Report the maximum camera sample age at retirement separately. A tick's first scanout must occur strictly before the next publication, even when the compositor queues an older image. Include the photon observation inside the measurement interval.

## Interpret the output

For display period P, each complete interval `((k−1) × P, k × P]` needs a measured scanout.
`dropped_required_presents` counts empty intervals, including an empty final period.
Two distinct images in one period cover only that period. At 100 Hz, scans at
20, 29, 30 and 50 ms leave (30, 40] ms empty even if every listed presentation
meets its own deadline. The reducer returns `MISSED` on this exact timeline.
`late_presents` counts late IDs separately. These counts can overlap.
`max_scanout_gap_ns` measures the longest observed gap between consecutive
scanouts and excludes the time outside those observations. The native GPU
completion gap and its 50,000 ns target remain separate.

The join streams one row ahead, retains pending responses and passes verified completion IDs and times to the existing [rolling verifier](../../tools/horizon_proof/proof_check.py). It keeps a one-second rolling window and a bounded histogram. Gap percentiles use nearest ranks. Through 50,000 ns the histogram is exact. Above that it rounds durations upward to 12 significant binary digits. The reported 1% and 0.1% lows are rounded-down FPS from the mean of the slowest corresponding fraction. The worst gap, first violation and streak lengths always use the original integer timestamps. Gaps include the guard intervals. Recorded stage spans are wall-clock differences and cannot establish CPU thread cost or device utilization.

`avoidable_delay_ns` is the largest observed excess in sampling, accepted tick opportunities, presentation opportunities and response deadlines. The report also gives absolute worst input-to-photon and publication-to-view times. Review the original slowest and first-missed frames with the observer's queue, I/O and scheduling traces. Capture full coverage of all transitions and repeat across required hardware and workload cells.

| Status | Meaning |
| --- | --- |
| `WITHIN_TRACE` | The supplied records meet this interval's numeric checks. Exit 0. |
| `MISSED` | A cadence, presentation, tick or input bound fails on an exact timeline. Exit 1. |
| `OPEN` | Clock uncertainty or incomplete query coverage prevents a clean result. Exit 1. |
| Invalid capture | Missing, inconsistent, generated, duplicated, stale or unverifiable records. Exit 2. |

These checks cannot authenticate the capture, establish that the detector identified the right pixels or prove a result outside this interval. Use independently controlled capture and review before referring to a real hardware result.
