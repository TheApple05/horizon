# Replaying the installed-mods workflow

The [registered checker](../../tools/horizon_proof/mods.py) used to accept a one-byte attachment for the mods role. The [CLI exercise](../../tools/mod_batch_smoke.py) is useful for package recovery. Only an independently collected player interaction can support the one-action claim.

## Freeze the instance

The reviewer locks the SHA-256 of `mods-profile.json` before measurement. Put it beside the JSONL file named by the report’s `mods` evidence role. Do not put private data or binaries in the packet. The [synthetic example](../../tests/test_horizon_mods.py) documents the shapes. Its inputs have no standing as player evidence.

| Profile fields | Required meaning |
| --- | --- |
| `schema`, `kind` | `horizon-mods-1`, `capture` |
| `run`, `device`, `workload_sha256` | Exact review cell, device and digest of the same frozen workload |
| `instance`, `launcher`, `observer` | Pseudonymous instance ID and digests of launcher and independent recorder |
| `old`, `new` | Each holds the mod file tree digest in `tree`, the resolved lock digest in `manifest` and all relative file names mapped to their digests in `packages`. Include disabled files and native artifacts. |
| `settings` | Digests of `preferences`, `pins`, `enabled` and `trust`. Preferences must match the workload settings file. |
| `world`, `saves`, `edited` | Primary save ID and complete maps from save IDs to before and after tree digests. The original primary save must match the frozen world. Only its edited digest may differ and it must change. All unrelated saves retain their original digests. |
| `failed_package`, `bad_digest` | Changed relative file name and the independently injected corrupt download digest |
| `response` | Reference digests for `recovery`, `update` and `undo`. For each, bind the expected in-world response to the scripted input, world, enabled state and reference pixels. A menu frame is insufficient. |

Use lowercase SHA-256. This case covers compatible updates with stable file names. The checker reconstructs both trees with the [workload](workload.md) traversal, inferring parent directories from file paths. Include only trees without empty directories. Reject a changed or incomplete initial inventory. The resolution lock includes origins, dependencies, versions, hooks and native build identities. The reviewer must independently check that lock and the reference outputs.

## Record the complete sequence

Each line carries `profile_sha256`, consecutive `seq` starting at zero, a strictly increasing integer `ns` on one monotonic clock and `op`. Use at most 65,536 bytes per record. Capture each observed state in full. A state comprises `generation`, `settings`, `saves` and `retained`. The last maps each save ID to the original protected backup digest after a successful update and is empty beforehand.

1. Begin with `installed` and the observed instance, observer, launcher and original state.
2. Record a user `action` with a fresh `action_id`, surface `installed-mods` and button `update-all`. Record `checksum-failure` with `package`, `actual`, all other changed files in `staged` and unchanged active state. Run the restart sequence below, including `recovered`.
3. Record one fresh `update-all` action and `committed` with the new generation, original saves and protected backups. Run the restart sequence. Record `saved` with that session and the edited state.
4. Record one fresh `undo` action and `restored` with the old generation, edited live saves and original backups. Run the restart sequence.
5. Finish with `end`. The independent action counter `actions` must equal three including the deliberately failed trial. Require zero `terminal_steps`, `unapproved_actions`, `mixed_updates`, `manual_downloads` and `losses`.

Every restart must have a new process session. Observe the following operations in that session.

| Operation | Evidence |
| --- | --- |
| `restart` | New `session`, client `binary` digest and complete expected state. The binary must match the reviewed build and any workload candidate. |
| `recovered` | Same session and complete restored state, only during failure recovery |
| `probe` | Same session and a fresh `input_id` from the scripted gameplay test |
| `tick` | Same session and the probe ID in `applied` |
| `playable` | Same session, probe ID in `shown`, observed `response` digest and complete state |

Report exact action-to-playable intervals in `mods_recovery_ns`, `mods_update_ns` and `mods_undo_ns` on each cell. The failed attempt is charged separately from the successful update. A missing event, any extra action or a change to a protected state rejects the cell.

Use separate cells for cold and warm batches of 1, 10 and 100 packages. Repeat on held-out instances. Review capture provenance, real input and display attribution, changes between samples, rollback durability, mod behavior and terrain regeneration separately. An exact replay of submitted values alone establishes none of those properties.

## Stage the manifest once

An update checks every entry against the approved selection before downloading.
Installers share the staged list in memory. Each dependency can see earlier steps.
The launcher verifies file ownership, pins and the final versions before writing
one manifest with the optional undo generation. Preparation checks that generation
against the transaction and current backup policy before replacing live files.
Ordinary installs still save a checkpoint after each completed dependency.

Run from the launcher directory in a disposable instance.

```sh
cargo test --locked --lib update_batches_keep -- --nocapture
cargo test --locked --lib a_stale_staged_generation_never_publishes
cargo test --locked --lib undo_generation_is_in_the_first_staged_write
cargo test --locked --lib browser::
```

The [batch test](../../launcher/src/browser/installed/tests.rs) counts
calls through the installed-list writer and the serialized bytes passed to it.
The original 100-project fixture requested 102 writes totaling 4,902,222 bytes.
The revised fixture requested one write of 48,061 bytes. The test checks that all
100 files match and that the next check offers no updates. A separate
[transaction test](../../launcher/src/browser/installed/transaction/tests.rs)
measures a pack with undo enabled and restores it. Trace filesystem operations
independently to include journals, package writes, retries, syncs and physical
allocation. Keep end-to-end player time, peak memory and power-loss behavior open.
