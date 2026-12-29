# Horizon 1:1+ • Codex work order

This work order applies to the [1:1+ engineering plan](README.md). Keep the
[task graph](tasks.json) and [claim register](claims.json) separate. A task can
produce a useful failing baseline while a product claim stays open.

## Start here

Read the checkout's AGENTS.md and CONTRIBUTING.md. Resolve the exact version and target branch. Recheck paths after a rebase. Preserve player data, licensing boundaries, independent reference tests and repository release rules. Use disposable test homes. Only use the player's own legitimately prepared resources. Never include them in a public proof.

Use the following as the task prompt.

> Work on the Horizon 1:1+ roadmap. Read roadmap/1to1/CODEX.md and roadmap/1to1/README.md. Use roadmap/1to1/tasks.json as the dependency graph. Start with E01 or the highest-impact unblocked item in the current evidence register. For each item reproduce the failure, define an independent oracle, state a falsifiable hypothesis, implement the smallest reversible change within scope, run the affected checks and challenge the result. Protect the nine original targets. Do not silently trade away fidelity, distance, settings, deadlines, tested devices or cold-start work. Record raw evidence, unfavorable results, a lower bound or missing proof and the next strongest counterexample. Keep pursuing unblocked alternatives. A measured win, a green CI run or a plateau cannot certify a ceiling. Use the review and release rules in section 11. Do not publish or ship without authorization.

## Required evidence per experiment

Copy the following record into the project's working evidence log. Give each rejected hypothesis its own row. Keep the raw trace files and their digests separately.

| Field | Record |
|---|---|
| Claim | Task ID, Q numbers, exact scope and verdict before the experiment |
| Frozen inputs | Baseline and candidate commits, binary and tool hashes, oracle, fixtures, driver and settings |
| Hypothesis | Mechanism, expected delta, strongest alternative and observation that would disprove it |
| Control | Positive control, failing mutation and reference independent of the candidate |
| Reproduction | Exact commands, order, repeats, isolation, cache status, workload and seed |
| Evidence | Artifact names and digests, first and worst counterexample, missing and excluded runs |
| Outcome | Per-cell hard-limit misses, paired deltas, uncertainty, transferred costs and remaining bound gap |
| Decision | Keep, revert, isolate or continue. Name the rollback mechanism and scope of any accepted result. |
| Next challenge | Strongest untested design, a concrete discriminating test and any required resource |

Keep the source claim open if any required output is missing. If a hardware or data dependency blocks one test, retain the exact missing cell and continue another unblocked test. Preserve the full history whenever a result changes.

## Reproduce the geometry finding

From the repository root, with Python 3.10+ and rustc available, use a trusted checkout of TheApple05/horizon at 7535b39bb4c7a82ed45527ef67f60c3ab458b831.

```sh
python3 tools/horizon_proof/plan_probe.py /path/to/horizon > rerun.json
python3 -c "import json; a,b=[json.load(open(p)) for p in ('roadmap/1to1/plan_results.json','rerun.json')]; assert a['cases']==b['cases']"
python3 -B -m unittest discover -s tests -p 'test_horizon_proof*.py' -v
```

The planner probe refuses source drift. It extracts the reviewed Rust tile and planning definitions, uses the standard hash set, and compares the original range predicate with a square-only indexing experiment. The sweep uses integer half-open areas and counts multiply covered area separately. Geometry results do not measure runtime game performance. Port the test into the crate before testing changed code. Do not disable the hash guard to compile arbitrary source.

## Numeric preflight for the combined review

In `tools/horizon_proof/`, `proof_check.py` checks a **summary** from a future independent trace reducer. It is designed for a combined all-target review per declared test cell. Each cell can include multiple linked subruns of the same package, workload suite, configuration and device. Keep held-out and repeated cells distinct. Use component reports to guide work until this complete evidence exists.

1. A separate reviewer controls the verifier version, the planned cells, expected identities and measurement duration. Use plan.template.json as a format guide. Fill in the real hashes and enumerate the full matrix before the run. Keep the protected copy outside the candidate change.
2. A trusted collector should generate one report per protected plan. report.template.json has null metrics and deliberately fails. Copy the four immutable build fields and schema. Bind the report to the exact plan file with its SHA-256 digest. Use the same cell IDs and identity strings. Each evidence entry names a nonempty local file below the report directory and its SHA-256 digest. Use role-specific artifacts. One identical artifact cannot stand for different roles. Each cell needs an independently acquired native completion trace. CI rejects repeated in-window timestamps across cells and packets even if the trace is renamed or frame IDs are changed. This detects reuse, while independent collection and review establish provenance.
3. Populate counts from complete event traces. Record native gameplay interval duration in nanoseconds and include boundary completions. Use conservative upper bounds for peak bytes and worst gap, and the conservative lower bound on native completions in any rolling second. All counts are integers. Report CPU core time, GPU busy time and energy in ns, ns and microjoules. Follow the roadmap for measurement scope and guards. Reject uncertain timing and memory attribution upstream. Never mark a required device or counter as measured without evidence.
4. Run `python3 tools/horizon_proof/proof_check.py protected-plan.json path/to/candidate-report.json` using the trusted script. A nonzero exit rejects the packet. Exit zero means only that the summary is ready for independent review. Store the checker output and digest along with the evidence.
5. Inspect the underlying trace, independent reference, smallest-file comparison and CPU/GPU lower bounds. Reviewers must verify provenance, compulsory work, uncertainty, device inventory and any proposed certificate. The checker cannot derive those facts from numbers or file hashes. It rejects a self-declared ceiling and always leaves the universal claim open.

### Native completion trace

The native_frames evidence file uses ASCII CSV with no header. Each row is a contiguous native frame ID and a GPU completion timestamp in integer nanoseconds relative to the measurement start, separated by a comma. The first row is the last completion at or before zero. The final row is the first completion strictly after the measured duration. Include exactly one guard per side, real timestamps only and every event in between. Keep the complete source trace linking native frame IDs to render input, output correctness, device timestamps and presentation in the other evidence files.

The checker recomputes the frame count, worst gap including guards and minimum count across every rolling second ending inside the measured interval with a full second of observations. A reported lower bound may be more conservative than the trace, and an upper bound may be higher. It checks digests for all other artifacts and screens their summaries. Independent review is still required to detect misclassified frames, invalid timestamps, hidden workloads and altered measurements.

### The required verify check

The required GitHub Actions `verify` job runs the
[contract comparison](../../tools/horizon_proof/contract.py) before Python
test discovery. It reads the pull request base, the previous revision on a
push to main, or the remote main revision on a manual run. A missing base
fails the job. Editing both copies of an acceptance test no longer lets a
candidate rewrite the test it must pass.

Run the same check locally from the repository root after fetching main.

```sh
python3 -B -m tools.horizon_proof.contract "$(git rev-parse --verify refs/remotes/origin/main)"
```

Keep the nine target definitions and the 57 task obligations intact. The
check compares titles, deliverables, acceptance tests, targets and
prerequisites. Progress records and source links can change. It checks the
numeric limits even before the first measurement. The registry then replays
every registered packet. Test discovery also exercises boundary cases and
mutated traces. A missing packet or unsupported completion claim fails the
job. An empty register leaves every target open.

Review changes to the workflow and verifier separately from performance
claims. This in-repository check depends on the integrity of the workflow
that invokes it. It cannot grant a ceiling verdict or enforce repository
permissions.

When citing a specific result in the implementation table, link the source
file, a plain Markdown heading such as `#file-scans`, or a source line range
such as `#L20-L35`. The register checks section links and ignores headings
inside fenced examples. Revisit the actual text after a change. A resolving
link alone cannot establish that the cited result remains accurate.

A new finite comparison must bind a plan to an earlier reviewed commit before the
candidate. Keep a redacted, reproducible packet in `roadmap/1to1/evidence/<run>/`
with plan.json and report.json and their relative evidence files. Never store
private player data, proprietary game files or credentials there. Register
the directory name under the appropriate target. A passing packet permits
review of the named cells only. Separate review of the raw traces, search space
and lower bounds is still required. Universal closure is intentionally unavailable
through this numeric preflight.

Run `python3 -m tools.horizon_proof.registry` to check the live register. Before
testing a proposed run, have the exact cells object reviewed and committed at
`roadmap/1to1/workloads/<run>.json` in the baseline. The candidate must descend
from that baseline and the report commit must contain the candidate in its
history. Use lowercase letters, numbers, underscores and dashes for run names.
Add the run name to the target's `packets` and change that entry from OPEN to
REVIEW. The check rejects dropped or changed workload cells, unregistered
packets and attempts to mark a target proven. Keep the input histories available
for the comparison. Full history is already fetched by the required verify job.

### Raw captures required for registered review

`proof_check.py` alone checks a summary. The required repository test also
runs [captures.py](../../tools/horizon_proof/captures.py) for each cell.
Before measurement, add a `captures` object to each protected workload cell
and the matching plan. Use the following named SHA-256 values.

| Key | Frozen artifact |
| --- | --- |
| storage | [storage-profile.json](storage.md) with the frozen projection and allocation policy |
| mapping | [mapping-plan.jsonl](mapping.md) |
| residency | [residency-profile.json](residency.md) with kind `capture` and run equal to the cell ID |
| compute | [compute-profile.json](compute.md) with the observer, physical limits and gameplay interval |
| mods | [mods-profile.json](mods.md) with the player workflow and expected generations |
| frames | [profile.json](frames.md) including the intended input digest |
| workload | [Workload lock](workload.md) digest recorded in the frame profile |

Store each cell in its own evidence directory. Mapping requires a [bound source inventory](mapping.md#bind-a-registered-run-to-its-source-world)
with `workload-lock.json` and `world-inventory.jsonl` next to the mapping plan.
The mapping, storage, residency, compute and mods evidence roles point to their respective JSONL event files with their frozen
profiles beside them. The presentation role points to `capture.json` with
`profile.json` and all six frame streams beside it. The input role points to
that same folder's `inputs.csv`. The native frames role points to the original
two-column completion trace, including guards. Give the report cell the
`frame_streams_sha256` object returned as `stream_sha256` by the frame tool.
Include the closed `storage-image` tree beside the allocation log. Use
redistributable test data and retain any private source outside
the packet. Keep all packet artifacts inside its directory and avoid symlinks.

CI now compares the actual native IDs and retirement times, displayed
generations, inputs, deadlines, memory peaks, CPU time, GPU busy time and
energy against the combined report. Include the [three time-to-playable
intervals](mods.md) in each cell. The workflow requires fresh client
sessions, one successful update action and one undo action. Its separate
failed attempt must recover the entire prior instance.
It checks the mapping deadline including both clock uncertainties. Even
a successful replay still requires external review of provenance, scope,
non-replayed roles, shared timelines and the lower bound. Never commit a
player's save, licensed assets or personally identifying telemetry.

### Keep private captures out of Git

The registry checks [every packet file](../../tools/horizon_proof/packet_files.py)
before replay. The public tree hook also checks staged blobs and the original
trees of packet changes. Removing a private file in a later commit leaves it
in history. Assemble the complete packet outside Git and check the staged
tree with `python3 -B tools/check_public_tree.py` before committing.

Include only the plan, report, named evidence roles, required profiles and
streams, and reviewed comparison inputs. Use JSON for authority, comparison
and presentation files, CSV for native frames and inputs, JSONL for event
streams and parity, and .sig or .sshsig for a detached parity approval.
Reject links, unlisted files, raw observations, columns, private binaries,
pixels, NBT and Anvil data. Keep player information out of paths, labels
and allowed file contents. Review every approved file for redistributability.
The path check cannot determine the origin of its contents.

Use only redistributable generated storage images. The canonical HLOD
regions and final ledger-bound `storage-image/index` are supported.
For other required generated companions, freeze `public_storage` in the
protected workload cell as a map of relative image paths to SHA-256.
Use index, dictionary or rollback, optionally followed by a dot or dash
and a numeric generation, under an optional numeric dimension directory.
Include every companion in the final allocation ledger. If an image
cannot be shared in full, withhold registration and keep its costs open.

### Charge the entire mapping interval

Normalize mapping, storage, compute and residency to the same monotonic
nanosecond origin for each run. A shared capture must include T0 minus
its clock error through the last required completion plus its clock error
inside the active gameplay window. An eight-second mapping cannot use a
one-second sample of its cost. The physical ledger must also include
launch and teardown. Retain independent clock calibration. A duration
alone cannot establish simultaneous load.

For a **separate mapping run**, freeze both additional SHA-256 values
`mapping_residency` and `mapping_compute` under the planned `captures`
before measurement. Use both matching report evidence roles. Give the
two profiles and their JSONL logs a separate directory under the cell.
Keep the original profile filenames. Both profiles use the cell ID with
`.mapping` appended as the run name. Use the same device, workload and
approved client. In the second profiles, set the active interval to
cover the complete mapping under load, with synchronized host and device
measurements and no gaps. The primary gameplay window stays unchanged.

Add `meter_sha256` equal to the exact digest of that second residency
profile to both the mapping T0 and storage log header. In a single run
the sole pair is implicit. An explicit binding must name that sole
residency profile in both headers. Preserve all publication and scratch
events through the active interval in the storage log.

For separate runs report a `mapping_costs` object with exact
`cpu_core_ns`, `gpu_busy_ns` and `energy_uj`. Keep the gameplay totals
in their existing fields. A shared interval is charged once. For Q7
report the larger host peak and larger device peak across complete
captures. The combined bound must cover the largest simultaneous charge
in either capture. Never add peaks from different times or runs.

When a workload lock approves a candidate, both its commit and binary
must agree with the registered plan. A baseline-only lock still requires
the reviewed client binary in the player restart events.

### Freeze the frontier review

For each registered cell, freeze the SHA-256 of `review-profile.json` as
`frontier_review` in the baseline workload and its protected plan. The
profile fixes the cell identity, baseline binary, baseline observation digest,
independent lower-bound witnesses and named challenge input digests.
Put the profile, `baseline-observations.json`, `compare.json`, `bound.json`,
`challenges.json`, each `bound-source-<cost>.json` and each
`challenge-<id>.jsonl` together in the cell directory. The three report roles
`comparisons`, `bound_review` and `counterexample_search` point to the three
named result files. `review_receipts.py` checks the frozen inputs, arithmetic,
candidate identity and all eight candidate cost upper values against the
reduced capture. An unsupported lower bound is `null`. The source witness
specifies mandatory work and a justified maximum rate per second. The
lower bound is the ceiling of work multiplied by one billion divided by rate.
This formula yields nanoseconds. Keep byte and energy bounds `null` until a
separately specified formula with matching units and an independent witness
is checked by the required gate.

Keep the physical source of each maximum rate, a valid baseline capture,
and the real outcome of every challenge available for independent review.
The automated check validates their digests and relationships. It cannot
establish that a stated rate is a hard capacity or that a challenge was
honestly run. A missing witness stays open. Generated fixture comparisons
and a one-build frontier never establish a universal optimum.

### Reopen when the candidate changes

The required check compares the measured candidate to the review head.
A changed product, build recipe, independent oracle, workload lock or
measurement tool invalidates the active packet. Withdraw it and retain its
history. Only reports, the claim and task registers, and documentation may
change without a new run. See [withdrawal and cost comparison](frontier.md)
for the dependency replay. Every task past OPEN needs a local implementation
record identifying that task. ACTIVE says work has started. It confers no
measurement or completion verdict.

Keep the task table and JSON contract in sync. CI checks the entry point,
prerequisites, target list and acceptance text against the published roadmap.
Add an explicit row to [implementation.md](implementation.md) with a local
source or test link and a next challenge for any task that leaves OPEN.
A MEASURED row also needs a `run` registered for each of its targets. CI
replays that packet. Review its relevance to the task before changing status.

For registered authority and parity evidence, follow [source and reference review](reference-review.md).
