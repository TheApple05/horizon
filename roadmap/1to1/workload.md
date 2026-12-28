# E01 · Lock one replay cell

Use [workload.py](../../tools/horizon_proof/workload.py) to compare two observations against a separately reviewed lock. A successful check establishes consistency of the supplied evidence for that cell. The tool never launches a submitted binary. Keep observer provenance, real device evidence, correctness checks, raw performance traces and failure records with the run.

```sh
python3 -B -m unittest discover -s tests -p test_horizon_workload.py -v
python3 -B -m tools.horizon_proof.workload freeze prepared/spec.json protected/lock.json
python3 -B -m tools.horizon_proof.workload verify protected/lock.json trial-a/run.json
python3 -B -m tools.horizon_proof.workload compare protected/lock.json trial-a/run.json trial-b/run.json
python3 -B -m tools.horizon_proof.workload compare protected/lock.json trial-a/run.json trial-c/run.json --contrast
```

The [isolated test](../../tests/test_horizon_workload.py) creates disposable files and runs a separate observer and miniature renderer twice with identical inputs, then once with the other approved build. It also mutates one frame, one input and one cache file at a time. It requires only the Python standard library. Its synthetic timestamps cannot support performance claims.

## Prepare the lock

Before measuring, place immutable input snapshots next to the specification. Keep private game data outside the repository. A reviewer records the returned SHA-256 independently and controls the lock file. The output must be new. Freeze a distinct cell per stable set of display, range, quality, device, scenario, world and cache conditions. For a resize or settings transition, retain the entire transition trace separately and check each stable segment against its own locked settings.

This example uses illustrative hardware, filenames and commit IDs. Replace all values with actual evidence.

```json
{
  "schema": "horizon-workload-1",
  "cell": "w08-device-a-cold",
  "scenario": "W08",
  "duration_ns": 30000000000,
  "device": {
    "machine": "device-a",
    "cpu": "cpu-model-and-topology",
    "gpu": "adapter-id",
    "memory_model": "unified",
    "ram_bytes": 16000000000,
    "os": "os-build",
    "driver": "driver-build",
    "backend": "Vulkan",
    "display": "panel-mode-and-refresh",
    "power": "ac-performance"
  },
  "settings": {
    "framebuffer": [1920, 1080],
    "requested_near_chunks": 16,
    "requested_far_chunks": 1024,
    "near_chunks": 16,
    "far_chunks": 1024,
    "detail": "full",
    "render_scale_permille": 1000,
    "vsync": false,
    "fps_cap": 0,
    "frame_generation": false
  },
  "files": {
    "observer": "observer.bin",
    "reference": "reference.bin",
    "scenario": "scene.json",
    "inputs": "recording.bin",
    "settings": "complete-settings.json",
    "mods": "mods",
    "packs": "packs",
    "world": "saved-world",
    "world_manifest": "world-inventory.jsonl"
  },
  "cache": {"state": "cold", "snapshot": "initial-cache"},
  "builds": {
    "base": {"commit": "abababababababababababababababababababab", "binary": "base.bin", "source": "base-source"},
    "candidate": {"commit": "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd", "binary": "next.bin", "source": "next-source"}
  }
}
```

- Use a scenario from W01 through W09. Include seeds, transitions, simulation, input schedule and load generators in the scenario file. Include registry order, world bounds, revisions, dimensions and the independent region inventory in the world manifest. Preserve the frozen source world as well.
- All paths are relative to their own specification or run file. Absolute paths, parent traversals, symbolic links and special files are rejected. Use ordinary files except for `mods`, `packs`, `world` and cache directories. Build `source` may be a source tree or a reviewed nonempty source manifest. Pin the complete source, dependencies and compiler settings. An opaque manifest requires separate validation against the original checkout.
- File identities use SHA-256 of the exact bytes. Tree identities include ordered relative paths, empty directories and file digests. The root folder name is immaterial. Include enablement, disabled mods, configuration and pack order. Empty mod and pack folders are allowed.
- `cold` requires an empty cache directory. `warm` and `stale` require a nonempty snapshot with at least one file. Capture each actual starting image before launch. Use private working copies for writes. Matching snapshot digests cannot prove OS page-cache eviction or semantic staleness.
- `near_chunks` and `far_chunks` are effective distances. Keep requested distances separately. Record the selected framebuffer in pixels, the actual render scale in thousandths and the actual detail mode (`off`, `full`, `reduced`). Zero far distance requires `off`. A reduced-distance cell earns evidence only at its effective range.
- The `base` role is mandatory. Omit `candidate` for repeat-only checks. For contrast, freeze distinct commit, source and executable identities for both roles. Only these build fields may differ between arms.

For a registered mapping trial, supply the [typed Anvil inventory](mapping.md#cross-check-private-anvil-saves).
The freezer checks the private world before issuing the lock. Preserve the lock
and record its digest on an independent system. Replay checks the private
files again. Timing studies with an opaque manifest are still separate.

## Observe each run

Copy the specification's common fields into `run.json` for each independently observed launch. Change `schema` to `horizon-replay-1`. Replace `builds` with the single selected `build` object and add a unique `run` string, `role` (`base` or `candidate`), `lock_sha256` and a relative `observations` path. Resolve paths against that run's own captured files. Each verification hashes those files again.

Write the observation stream as JSONL, one object per line, each at most 65,536 bytes. Every record includes integer `seq` and `ns`. Sequence starts at zero and increases by one. Time is relative to the capture start and never decreases.

| `op` | Required evidence |
| --- | --- |
| `start` | At zero, include `run`, `role`, `lock_sha256`, actual `binary_sha256` and the independently observed `device` object. |
| `frame` | For every rendered frame, supply `actual` containing exactly the settings fields above except the two `requested_*` fields. Read effective values from active renderer state. |
| `end` | At the exact planned duration, include the positive `frames` count, zero `losses`, and `inputs_sha256` over the actual consumed input bytes. |

By default `compare` requires two runs of the same arm. With `--contrast` it requires opposite arms, in either launch order. It rejects repeated run IDs, identical observation files and any change to the frozen workload. A comparison result describes identities and frame counts. Verifying the observer's completeness, confirming separate launches and analyzing measurements remain independent review steps. Keep all failed attempts and use the wider roadmap's repetition policy.
