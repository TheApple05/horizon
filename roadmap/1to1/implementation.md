# Implementation and remaining proof

The task register distinguishes work in progress from completed measurements.
An active task has an implementation or a reproducible test in this checkout.
All nine product targets remain open. These are the first experiments against
the baseline at `7535b39bb4c7a82ed45527ef67f60c3ab458b831`.

## Evidence

| Tasks | What can be checked now | Next counterexample |
| --- | --- | --- |
| E01 | [Freeze the workload](workload.md) and compare repeated runs. Synthetic replays catch a one-frame range change. | Validate observer provenance and actual cold state on the target machine. |
| E02, E03 | [Renderer coverage](../../docs/renderer-coverage.md) counts missing and invalid timestamps. [LOD diagnostics](../../docs/lod-index.md) distinguish plan, sample and handoff work. | Join native frames to input, display and actual fences. Zero pending CPU jobs alone is insufficient. |
| E04, M01, M06 | [Process peaks](../../docs/benchmark-report.md) and [backing lifetimes](residency.md) catch transient residency, including a one-nanosecond synthetic 512,000,000-byte violation. | Compare a physical trace with platform and allocator totals on both unified and discrete devices. Energy remains unmeasured. |
| E05 | [Inventory reference runs](../../tools/parity_inventory.py) across trusted prepared hosts. A successful exit with a skipped harness leaves a gap. | Run every expected shard against locally prepared 26.3 references. |
| E06, X05 | [Required proof checks](CODEX.md#the-required-verify-check) reject changed plans, artifact reuse and replayed native timelines. | Independently audit collector provenance, evidence roles and all raw-to-summary reductions. |

## Terrain and rendering

| Tasks | Reproduction and result | Next counterexample |
| --- | --- | --- |
| F01, L01 | [Index tests](../../crates/horizon-client-render/src/lod/index.rs) independently sweep nine positions and shifted bounds. A camera-only plan leaves corner gaps. The spatial index covers the tested positions once. | Validate source content per dimension. The index alone performs no sampling. |
| F03, F07 | [Sampler failure](../../crates/horizon-client/src/vanillagen/lod.rs) and [network refusal](../../crates/horizon-client/src/lod_net.rs) distinguish a failed or short grid from a valid empty one. | Inject delayed replies across disconnects and dimension changes with an authoritative server. |
| F02, F04, F05 | [Save regressions](../../crates/horizon-client/src/save/lod_tests.rs) use the actual writer. A cached miss concealed a build, a fresh sampler returned old decoded data and queued detail missed a pending write. An uneven 16–15 material vote tests direct reduction. | Test external writers, registry changes, full lighting, arbitrary reductions and already-submitted GPU data. |
| L02 | [Saved-record audit](../../docs/lod-audit.md) checks structural inventory in a closed world. | Compare live revisions with a separate content decoder. Generated regions cannot substitute for the save. |
| L07, L08 | [Mapping clock](mapping.md) reconstructs the last required result and rejects unfinished work or a ten-second boundary. | Capture live T0–T6, validate the oracle and reopen with repair disabled. |
| R03 | [Queue tests](../../crates/horizon-client-render/src/gfx/lod.rs) coalesce repeated remove-and-replace operations for the same tile. | Stress simultaneous distinct keys, slow fences and worst-case upload bytes. |

## Storage and updates

| Tasks | Reproduction and result | Next counterexample |
| --- | --- | --- |
| S01, S03, S07 | [HLP2 experiment](../../docs/lod-audit.md) charges metadata, reopens canonical bytes and verifies a finite partition search. A header bit flip escaped payload-only checks. The revised decoder rejects it. | Test real regions larger than the single-page cap. Include random read cost and corruption recovery. No game format changed. |
| S04 | [Region cache](../../crates/horizon-client-render/src/lod/cache.rs) caps positive and negative entries at 64 per cache. | Quantify reopen churn and per-worker memory with many concurrent caches. |
| U01, U02, U03, U04, U07 | [Browser update tests](../../launcher/src/browser/installed/tests.rs) and [move rollback](../../launcher/src/browser/installed/transaction.rs) check version, state, ownership and partial failure. Batches of 1, 10 and 100 generated local packages preserved active bytes after a corrupt last download. | Exercise crash recovery, actual updater UI, native rebuilds, world continuity, offline undo and the complete workflow including launch. |

## Run the first checks

Use disposable homes as specified in [AGENTS.md](../../AGENTS.md). The fixture
tests do not require a player's assets. Record ignored or resource-dependent
cases separately.

```sh
python3 -B -m tools.horizon_proof.registry
python3 -B -m unittest discover -s tests -v
cargo test --locked -p horizon-client-render --lib lod
cargo test --locked -p horizon-client-render --lib gfx::timing::
cargo test --locked -p horizon-client-lib --lib save::lod_tests
cargo test --locked --manifest-path launcher/Cargo.toml --lib browser::installed
```

Retain the exact failing input and the build identity for every retry.
Unlisted tasks are open. They remain part of the required dependency graph.
