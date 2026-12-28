# Source and reference review for F01, F02, F08 and E05

## Independent acquisition

Before the candidate run, freeze each cell's `reference_review` as the SHA-256
of its public `authority` JSON. Use schema `horizon-authority-1`, kind `capture`,
the cell ID in `cell`, the planned `device`, `settings`, `reference`, workload
name in `scenario`, `workload_sha256` from the protected workload lock and
`heights` mapping every dimension to [minimum Y, exclusive maximum Y].
Include `reference_sha256`, `first_tick`, `ticks`, `framebuffer`, `vanilla_sha256`
and `lod` from the independently prepared [replay plan](../../tools/lod_replay_audit.py).
Freeze the independent reviewer's public `reference_reviewer` in the same cell
as `ssh-ed25519 BASE64` without comments. Verify ownership and independence
outside the candidate's packet. Use the workload's `device.machine` as `device`.
Use the entire loaded window at 20 ticks per second with visible LOD tiles and
resident quads on every enabled tick. Verify the version,
settings, world origin, registry semantics, capture tools, loss monitoring and
Java streams independently. Use opaque IDs. Keep private data off the public tree.

## Private replay

On the trusted host, retain the frozen `world/`, `observer.bin`, `inputs.bin`,
`registry.bin` and `columns.jsonl` alongside the nine replay directories.
Follow [mapping](mapping.md) inventory order. Each span starts with its inventory
row excluding `expected`, plus schema `horizon-columns-1`, `registry_sha256` and
`height` for that dimension. In increasing chunk X order append 256 rows per
chunk, local X varying fastest, with consecutive `column` indices from zero
per span. Each row's `runs` partitions the full height bottom up into maximal
[exclusive Y end, block state ID, biome ID, block light, sky light] arrays.
Hash these rows including the span header for `expected`. Use sorted compact
ASCII JSON with LF for hashing and all event rows. Keep rows within 65,536 bytes.

Use a unique random SHA-256 run token per stream. On the opening tick, the
first input commits to the frozen input bytes. The first chunk commits to
SHA-256 of `horizon-source-1\n`, the binary inventory digest and every binary
span digest in order. Retain full saves and pixels per the replay plan.
Beside each events file keep the independent observer's `observations.jsonl`.
Start with a single-field `run` header. For each remaining event include
`seq` and lowercase `hex` of the observed bytes. Include an independently
observed `lod` object on every Horizon tick, including disabled ticks.

Call `tools.horizon_proof.transcript.export(root, lock, world, profile, output,
**review)` with absolute paths to the private root, lock, inventory, authority
and new public parity file. Supply independently reviewed `authority` and
`workload_sha256` digests, `cell`, `scenario`, `device`, `reference`, `settings_label`
plus the commit in `candidate` and measured binary SHA-256 in `client`.
See the [generated control](../../tests/test_horizon_transcript.py).
The register rejects synthetic profiles.

## Independent approval after capture

The trusted reviewer reruns private export and compares the exact output.
Write `transcript.statement(result, parity_sha256, reference_reviewer)` to
`review.json` using that export's result, its SHA-256 and the baseline key.
The statement commits to the observer, workload, source, authority, candidate
commit and binary, device, cell and all nine trace hashes and activity counts.
Review the statement before signing with OpenSSH on the independent host.

```sh
ssh-keygen -Y sign -f "$REVIEW_KEY" -n horizon-parity-1 review.json
```

Publish `review.json.sig` as the `parity_approval` evidence role alongside
`authority` and `parity`. Keep private keys outside all captures and packets.
CI reconstructs the statement and requires `ssh-keygen -Y verify` using the
baseline key. Replacing a packet's own hash cannot authorize a new trace.

## Public checks and remaining challenge

Each route writes a header and first event per mode in Java, off, on order,
then interleaves subsequent event rows and ends each stream with a blank line.
CI checks the frozen pins, source and
input commitments, candidate headers, LOD counters and every ordered event.
A valid signature proves the key approved these bytes. A copied or fabricated
trace could still match if the signer skipped acquisition review.
Check every source ID against the actual registry and independently decode
saved edits, air and generated terrain. Establish completeness, authorization
and native execution before citing a measurement. Every ceiling stays open.
