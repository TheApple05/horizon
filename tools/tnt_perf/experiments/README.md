# Unfinished TNT and crowd experiments

These patches preserve work in progress. None is enabled. They target the source at `691402cc583a038e472e29df110cc29a70f85c99` individually. Each passed `git apply --check` in that tree. The complete patches have not passed a build, parity checks or a matched game comparison.

| Patch | Purpose | Check before adopting |
| --- | --- | --- |
| [client-motion](client-motion.patch) | Prepare exact movement on detached copies during a long server turn. Recheck entity and terrain generations, movement resources, border, dynamic shapes, memory pressure and hooks before reuse. | Verify partial batches, invalidation on every relevant write, attachment behavior, removal order and frame tails. Confirm that useful work survives until the release tick. |
| [dense-residency](dense-residency.patch) | Use a bounded dense range for locally issued, closely numbered IDs. Preserve the sparse fallback. | A previous unconditional layout regressed on scattered IDs. Retest transfers, delayed removals, UUID ordering, sparse IDs, memory and the million-row cases. |
| [tracked-draw](tracked-draw.patch) | Reuse a completion word only on rows that show locality. Keep per-ID checks and shadow casters. | Compare shuffled and consecutive populations, lighting, visible model bytes, ordering and actual flight captures. |
| [mob-defaults](mob-defaults.patch) | Keep the unchanged prefix of a reused mob's default metadata. | Verify resets, species changes, disguise, gravity, arrows, stingers, custom metadata and packet order on reused slots. |
| [counter-buffer](counter-buffer.patch) | Reuse an available single-value packet buffer for changing TNT fuses. | Compare complete packet streams, buffer ownership, credit, forced metadata and multi-viewer costs. |

Review one patch at a time in a disposable checkout. For example, run `git apply --check tools/tnt_perf/experiments/client-motion.patch` before applying it. Use [the same comparison rules](../../../docs/tnt-performance/README.md) for every trial.
