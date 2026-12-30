# Reopen and price a registered LOD image

S01 and S07 use [storage.py](../../tools/horizon_proof/storage.py) in the
registered replay. An arbitrary one-byte attachment previously passed with
one byte claimed for both allocation and peak space. This check prices the
closed HLOD v2 directory, compares its live slots to the [source
inventory](mapping.md) and computes a separate logical HLP2 comparison.

## Freeze the projection

The reviewer protects the digest of `storage-profile.json` before the run.
Use the planned device, run set to the cell ID and the exact workload lock.
An example for one region is shown below.

```json
{
  "schema": "horizon-storage-1",
  "kind": "capture",
  "run": "cold-01",
  "device": "desktop-01",
  "workload_sha256": "<workload lock digest>",
  "observer_sha256": "<observer binary digest>",
  "block_bytes": 4096,
  "page_cap": 262144,
  "zlib": "<zlib runtime version>",
  "canonical": {"0/r.-1.2.hlod": "<independent column digest>"}
}
```

Place the closed files under `storage-image/` beside the profile. Give each
dimension its zero-based directory number in sorted inventory name order.
Preserve all side files, indexes, dictionaries and rollback generations.
For each live region, independently project the authoritative source to
the expected HLOD columns. Order the live slots by Z then X. Hash a
little-endian stream beginning with ASCII HLOD, canonical version 1 (u32)
and the cache key (u64). Append each signed i32 X and Z, u32 decoded byte
length and all 256 columns as defined by the [column
reader](../../tools/lod_storage_bench.py). Reopen the actual v2 image with
checksum validation including superseded records. The last valid value per
slot contributes to the digest. Any malformed record fails the capture.

The projection must cover every mapped position, including saved outliers.
The original source oracle still needs to verify block states, revisions and
the projection itself. These LOD columns alone cannot establish full fidelity.

## Measure allocation through publication

The storage role names a JSONL log starting with the profile binding
`{"profile_sha256":"<digest of exact profile bytes>"}`. For separate
[metering](CODEX.md#charge-the-entire-mapping-interval), include the
matching `meter_sha256` in the same header. Start the ledger
empty and record existing files before mutation. Include every subsequent
file transition, with zero-based contiguous sequence numbers and elapsed
nanoseconds in nondecreasing order. Record independent total allocated file
bytes after each transition. For instance, two sample records could be

```jsonl
{"seq":0,"ns":0,"path":"index","size":4096,"sha256":"<file digest>","allocated":4096,"platform_bytes":4096}
{"seq":1,"ns":1000000000,"lost_events":0,"platform_bytes":4096}
```

A replacement sets the current file state. To remove it, use null size
and digest and zero allocation. Preserve scratch files, old and new pages
and every interval of overlap. Capture from before mapping and gameplay
until durable publication and close. The trace must span at least both
durations. Retain timing alignment and observer provenance for review.
Use independent dense, unshared file allocations in power-of-two blocks
of at least 512 bytes. Reconcile observed allocation with rounded logical
size. Sparse, compressed, shared, preallocated or linked files require
additional accounting. Leave their verdicts open.

Use actual platform observations. A small NTFS file can reside inside
its file record. For example, a 21-byte index with a reported allocation
of 24 bytes falls outside the dense 4096-byte block model. Keep the
observed value and leave the result open. Rounding that observation up
would misstate the measurement.

Report final physical file bytes as `allocated_lod_bytes`, final file lengths
as `logical_lod_bytes`, and maximum simultaneous allocation including scratch
as `temp_disk_peak_bytes`. Report superseded HLOD record bytes separately as
`obsolete_record_bytes`. They are already counted in the file lengths.

## Challenge the codec comparison

The cap applies to decoded bytes. Pages contain whole chunks, so the cap
must accommodate the largest live decoded chunk in every region. A cap of
32768 excludes a 74392-byte chunk even if it compresses to a few KiB.
Check this when planning the run. Changing the cap requires a new profile
and comparison.

Report `hlp2_plans` by path, with ordered `[width, codec]` pairs from
`lod_storage_bench.optimize`. Sum the winning framed lengths in
`hlp2_minimum_bytes`. The independent suffix recurrence reprices all widths
1, 2, 4, 8, 16, 32 and 64 under the decoded page cap. Each page permits raw
or DEFLATE level 6 or 9, with optional equal-length neighbor XOR before
compression. The selected stream must reopen byte for byte. This comparison
covers HLP2 logical region files only. Allocation, other codecs, latency,
scratch, update and recovery costs remain separate. Q4 stays open.

## What a smaller file costs per lookup

Run `python3 -B -m tools.lod_lookup_frontier` on the built-in fixture.
Pass a closed region path and `--page-bytes 262144` to price its live
chunks in directory order. Keep the input private. Record the source
digest and zlib runtime with the report. A cap below the largest decoded
chunk is an error.

Each row pairs the length of an entire HLP2 file with the largest
decoded page reachable by one uncached chunk request. The model keeps
the directory resident and decodes the requested page in full. It charges
the header, directory and CRC once per file. For each page of width
`w` and decoded size `s`, add `w × s` to `lookup_total`. This prices
one separate cold lookup per live chunk. The largest stored payload is
also reported. None of these sizes measures elapsed time or resident
memory.

A prefix plan can be discarded when another prefix at the same position
has no larger peak and no higher cost. Any suffix adds the same bytes to
both and takes the maximum of its own peak and the prefix peak. The
independent reverse search first minimizes bytes and then breaks ties
by smaller peak. After each optimum it lowers the cap to one byte below
the attained peak. No intermediate cap can admit a smaller file. A
feasible one-chunk page at every position keeps the search defined down
to the largest chunk.

The two searches must agree on every undominated pair. Both passes
rebuild each proposed file, check the directory and CRCs and compare
every reopened chunk with the sorted input. Reusing compressed output
requires the same codec and the complete tuple of chunk bytes with
boundaries preserved. Offsets and checksums are rebuilt. Tests enumerate
tiny partitions independently and remove an interior result to make sure
the checker rejects a plausible but incomplete list.

This bounds one fixed format, legal page set, encoder version and lookup
model. Challenge it with actual cold reads and updates, other layouts,
different orders and budgets, and a held-out source. Keep the measured
storage and recovery obligations above.

## Sharing identical chunks within a closed region

Run `python3 -B -m tools.lod_dictionary_bench` for a synthetic comparison.
An optional closed HLOD file and `--page-bytes 262144` select a private
region and a decoded page limit. The tool writes only a JSON report.

HLD1 stores one HLP2 body plus a checked reference directory. Compare
full canonical chunk bytes. Keep either the first or last matching slot,
or sort the distinct values and pack a rank at each original address.
Rank zero means absent. Every reference must resolve directly and the
expanded region must fit 64 MiB. Charge the header, directory, body
and checksum. Keep plain HLP2 on a tie. The report gives each order's
logical size and largest decoded page, plus the winning reopen time.

The result covers these orders, partitions, layouts and encoder settings.
The registered comparison still uses HLP2. Measure random reads, edits,
recovery and disk allocation separately before considering a game format.
