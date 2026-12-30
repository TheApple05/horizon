# Checking a saved world and its LOD storage

Run these developer tools from the repository root with Python 3.11 or newer.
Keep worlds, manifests and raw records private. Neither tool writes to the world.

## Saved records

Use a frozen snapshot and a new output path outside it. Coordinates are chunks,
including the low corner and excluding the high corner.

Horizon reserves `r.X.Z.mca.horizon-pending` before changing a region.
Saves require permission to create and remove files in the region folder.
An empty marker covers inline writes and deletions. The client can reuse it
for up to 16 ordered updates. An oversized chunk needs its own reservation
containing the external body. A successful rename publishes that body and
removes the pending name together. Windows writers retain delete access
through cleanup so another opener cannot prevent removal by denying delete
sharing. The file is never marked for automatic deletion on close.

Each slot commits separately. Earlier changes survive a later error, and
cleanup can fail even after a header was published. If both attempts to
restore a header fail, the writer leaves the pending file for inspection.
If the region cannot shrink back to its previous length, the writer also
checks all 1,024 locations and timestamps against the original index before
releasing the marker. An identical header can refer to additional slots
after the file grows. A failed or inconclusive check keeps the region blocked.
While that name exists, including during a live write, Horizon readers can
return `WouldBlock`. Retry transient errors. Treat the region as unresolved
for inventory, even if the marker is empty.

Inline updates take the region lock before reserving the name. They keep
both until the last slot finishes and the marker retires. On Windows a
lookup during deletion can return access denied. Horizon checks that name
once more. A present or just-removed marker defers the whole operation
with `WouldBlock`. A second denial or a different lookup failure propagates.
Only a fresh operation may proceed after that race.

An absent header alone cannot establish an empty region. The inventory
and region readers also look for a pending name without its header.
Preserve the marker even if it is empty. A dangling header link is an
invalid save input. If a header appears after an open fails, readers
defer to a fresh attempt. A handle that loses its name cannot establish
an empty region either.

If the name remains after all writers have stopped, preserve a copy of the
entire save including that file. Recover from a verified consistent snapshot
or have the header, ownership, timestamp, codec and external NBT checked
together offline. Deleting the pending file alone can expose a mismatched
record. Keep a single canonical region directory. A hard link into another
directory cannot tie the header to the same pending name and external bodies.
Horizon refuses noncanonical names, file symlinks and multiply linked region
headers. An open reader or writer checks the path against the locked file
identity before using its companions. A backup restored from a hard-linked
snapshot needs its own independent copy of the complete, consistent region
directory. Inspect unresolved markers in the original snapshot first.
Advisory locking does not protect against writers that ignore it or establish
crash durability.

The inventory rejects directory symlinks and Windows junctions at the world
root and along each dimension path. A junction to the overworld could supply
all of a missing dimension's chunks. The scanner also requires a nonzero
file ID for each region header and rejects repeated device and file ID pairs
across paths, even when a bind mount leaves the link count at one. These
checks finish before the first manifest row. Use independent files on a
filesystem that reports stable identities for the frozen snapshot.

```sh
python3 tools/world_lod_audit.py "$WORLD" --manifest "$REPORT/world.jsonl" \
  --bounds minecraft:overworld -32 0 32 1
```

Repeat `--bounds` once per requested dimension in the same command. For
example, append `--bounds minecraft:the_nether 0 0 32 32` to require
1,024 Nether chunks as well. The report adds per-dimension counts under
`coverage` and sums every rectangle in `required`, `covered` and `gaps`.
Even a dimension with no region files contributes its entire requested
area. A second rectangle for the same dimension is an error. The manifest
always covers the same saved records regardless of the requested bounds.

Omit the bounds to inventory only allocated records across all dimensions.
The manifest is deterministic in dimension, region and slot order. Check the
digest and error counts before reusing an inventory. Missing required chunks,
truncation, sector overlaps and bad external records invalidate coverage.
An absent slot with a timestamp is a possible deletion. The inventory checks
the stored representation only. It cannot determine whether the payload
decodes to the right blocks or whether the renderer ever shows them.

The reader follows nested dimension paths, including `region` as a path
component. Only files named exactly `r.X.Z.mca` with canonical decimal
coordinates count. Mixed-case extensions, padded coordinates and negative
zero make the scan fail. Keep the original files intact for review.

Horizon migrates a legacy region folder only if its destination does not
exist. A legacy region file alongside the modern destination for that same
dimension is therefore unreachable, even when the modern folder is empty.
The scanner reports `shadowed_legacy_regions` and keeps disjoint records
visible in the census. Duplicate region coordinates abort the scan.

For large LZ4 saves the audit automatically uses `xxhash.xxh32_intdigest`
when available in your Python environment. The standard-library fallback
checks the same bytes. Record the Python and optional package versions
alongside timings. The comparison tests use `xxhash` 3.6.0 and also run
without the package.

### Keeping a server update during an import

A local Bobby import can take longer than a server update. Immediately
before publishing, compare the observed slot under the region write lock.
A missing record authorizes only an empty slot. Replacing an ignored older
format requires identical compression, timestamp and every compressed
byte. A reused sector and timestamp alone cannot establish that. On a
conflict, reopen the current region and use a valid server summary or
leave the request pending. Ordinary server updates still write directly.

Exercise `conditional_` in both
`cargo test --locked -p horizon-world --test world_io conditional_` and
`cargo test --locked -p horizon-client-render --lib conditional_`.
The first switches between inline and external records, reusing sector
locations and timestamps. The second creates the destination region in
the gap between a missing read and a writable open. Check the immediate
answer, restart, cached answer and the exact bytes the server published.
This covers cooperating region writers. It cannot serialize writes by
other software that ignores the region lock.

### Reusing NBT validation during a scan

The scanner hashes every stored payload and serializes every manifest row.
The workload lock indexes those same rows directly. It still takes both
source fingerprints, checks the declared spans and rejects uncovered slots.
The status parser always reads the current root, coordinates and status.

Only a list of compounds directly below the root can reuse validation.
The whole list must match byte for byte, including the type and count.
An individual compound can also match at the same depth and list position.
Its interpreted bytes must match at every original offset, through the
end tag. Up to four previously bounds-checked array bodies can vary.
The lengths remain part of the comparison. The parser originally skipped
those bodies, and the current stored bytes still contribute to the digest.
Each hit spends the original nested tag count against the 100,000-visit
budget. A scan copies at most 192 KiB for these comparisons, plus bookkeeping.
After repeated misses the scanner temporarily resumes ordinary traversal.
No cache entry or reference to a decoded chunk survives the scan.

Run the [regression cases](../tests/test_horizon_inventory_reuse.py)
with `python3 -B -m unittest discover -s tests -p test_horizon_inventory_reuse.py`.
For a new timing comparison, freeze the same snapshot twice in separate
processes at each revision. Compare the exact inventory and lock bytes
before using the elapsed time. Change a single array byte and confirm the
old lock fails. Report process CPU and peak residency separately.

### Decoding saved columns and face light

The saved sampler expands each packed block index once and resolves the 64
biome cells before building the columns. The non-straddling final word can
contain padding. Only actual cells participate. Duplicate section addresses,
unrepresentable heights, damaged light arrays and unresolved block IDs in use
leave the sample unavailable. A malformed record must never stand in for
confirmed air.

Gameplay loading checks both full and partially generated terrain before
a worker can publish or resume it. Section addresses must fit a signed
byte. A missing registry entry may remain in a palette if no cell references
it. A live reference, a bad block or biome index, or a malformed light
layer fails the load. The original file stays in place. A later request can
use a repaired file. A separate call to `load_light` for an existing chunk
still applies the usual defaults for missing layers.

Run `cargo test --locked -p horizon-client-lib --lib save::lod_tests::gameplay_`
to send each malformed record through the region writer at both stages.
The repaired control must load without starting the terrain generator.

For an Overworld chunk the old decoder allocated 98,304 light bytes even
when every section was uniform. A flat layer needs just one nibble.
Nonuniform layers borrow their packed data, and a missing sky layer inherits
the bottom slice above it. A varying section uses a 4,096-byte face buffer
plus a 4,608-byte working area with one boundary slice on either side. These
are stack buffers. Account for the separate 8,192 bytes of block indices
and concurrent workers when measuring memory.

Run the following checks with the same Rust toolchain as CI.

```sh
cargo test --locked -p horizon-client-lib --lib save::lod_tests::saved_
cargo test --locked -p horizon-client-lib --lib saved_far_surface_rejects_invalid_packed_palettes
```

The lighting test reads a regular chunk through `load_light` and enumerates
the neighbors independently. It exercises dark and sky dimensions, shuffled
sections, a gap, unequal high and low nibbles, and edge cells. Roof tests
also cover the shortest columns at both height limits and the full height
range. The resident chunk supplies full sky above the build interval,
including in a dark dimension. Only the uppermost face sees that neighbor.

A fluid column over the void uses air at the dimension floor for the
surface record and keeps all the space below the fluid empty. Both loaders
resolve omitted properties from their defaults and preserve supplied
values.

When a local game opens a dimension, `SaveDir::with_lod_facts` binds a
material table built from the same block facts as the resident renderer.
It uses one byte per state plus the water source ID. Resolve each saved
palette entry before traversing the cells. Known thin blocks can disappear
from the summary, while a missing ID in use withholds the sample. A kept
block supplies at least its emitted light even in a dark section. Tools
that only have assets and call `SaveDir::new` retain heightmap-based rules.

The material test writes twelve synthetic block types through the region
writer and compares the spans and surfaces of all 256 columns in each
chunk with the resident path. It checks expected material, water and
emission separately. Test real
registries, waterlogged combinations, visible seams and the full mapping
clock in addition to these fixtures.

### Replay every registered state

Run the small public case with
`cargo test --locked -p horizon-client-lib --lib compact_registry_grid`.
For the full sweep point `HORIZON_TEST_RESOURCES` at the private prepared
26.3 directory and run the following in a disposable test environment.

```sh
cargo test --locked -p horizon-client-lib --lib prepared_registry_grid -- --ignored --nocapture
```

Both tests pack up to 256 distinct states in each saved chunk and reuse
the same negative-X coordinate. The first pass places them at Y = −1
and the second at the build ceiling, Y = 319. Check the gameplay decoder
against the input IDs before comparing the complete saved grid with the
resident columns at widths 1, 2, 4, 8 and 16. A missing or pending grid
fails the test. The separate floating-cell census uses the same material
table and requires complete 18×18 grids.

This comparison shares the reduction code. It can detect a difference
between the two inputs but cannot establish that their shared reduction
matches a reference image. Keep mixed vertical stacks, adjacent fluids,
dimension changes and moving cameras in the independent replay.

### Delivering a complete saved tile

A local sampler reduces each saved chunk directly into the tile. Saved
air counts as covered. Fully saved tiles need no preview. An empty save
still requests one ordinary grid. In a mixed tile, mark the covered cells
in traversal order and fill the remaining positions in place. An
independent sampler can skip every covered position. Whole-grid sources
can still request a full preview and copy just the missing entries.
Reduced detail retains its four-block cutoff.

The vanilla worker keeps the original density lattice and height band.
A saved column can decide the next visible biome. Multi-noise searches
keep the previous leaf on a climate tie, and a mapper can wrap that
search. A shared cell also takes its first biome in traversal order.
Keep geometry and material queries in order for all three cases.
Fixed, checkerboard and End sources can skip covered geometry when
each quart has its own entry. Superflat layers remain independent.

One regression case uses Overworld seed 1234, origin (1024, −2048),
an 18×18 grid and a spacing of 16 blocks. With alternating saved
chunks, check that covering position 154 preserves the biome, height,
surface block and spans at position 155. The regular generator tests
exercise a two-biome tie without the resource bundle. Cached decoration
can satisfy every gap directly. A cache miss after a prefix requires
replacing that prefix or retrying the tile.

At a spacing of 16 blocks, a 16×16 tile visits 256 chunks once each.
Keep existing hits in the 128-entry worker cache. Pass new chunks through
the shared reader without admitting them to that worker. Recheck one
revision per touched chunk and the earliest deadline before delivery.
A busy read, changed revision, expired observation or procedural answer
of the wrong length leaves the tile pending.

Run the focused tests with
`cargo test --locked -p horizon-client-lib --lib saved_grid`. The tests
cover negative coordinates, an empty save, a 256-chunk tile crossing a
region boundary, a locked last region, and an edit during a preview.
Run the same command with `mixed` to check the exact call coordinates
for solid and empty saves at five strides and five positions. With a
private prepared 26.3 bundle in `HORIZON_TEST_RESOURCES`, compare against
a second vanilla worker in all three dimensions with
`cargo test --locked -p horizon-client-lib --lib mixed_vanilla_grid_matches_independent_dense_worker -- --ignored --nocapture`.
Count the destination, mask, revision list, any full preview, worker
scratch and caches together. Stress edits during an actual flight and
compare the last presented replacement.

## Lossless storage experiment

```sh
python3 tools/lod_storage_bench.py --page-bytes 32768
python3 tools/lod_storage_bench.py "$REGION" --page-bytes 1048576
```

The first command generates an in-memory synthetic region. The second reads
one closed HLOD v1 or v2 file. Compare canonical payload digest, live and obsolete
bytes, framing, index size, largest decoded page and CPU time. The optimizer
searches every legal page partition in the declared order with power-of-two
widths through 64 chunks. Each page chooses raw bytes, DEFLATE at 6 or 9,
or a reversible XOR predictor followed by DEFLATE at 6 or 9. The directory,
checksums and framing are charged. HLP2 checks the header and directory
with an extra four-byte CRC and requires unique, increasing slots. A separate
decoder verifies the bytes with a 64 MiB aggregate decoded payload limit.

In a local synthetic run with zlib 1.3.2, seed 1234 and 64 chunks, the HLOD
control was 59,364 bytes. The complete experimental file sizes were as follows.

| Page decode cap | Pages | Largest decoded page | File bytes |
|---:|---:|---:|---:|
| 8,192 | 53 | 6,656 | 59,290 |
| 32,768 | 13 | 32,768 | 49,813 |
| 1,048,576 | 4 | 102,400 | 46,838 |

The 21.1% reduction at the largest cap fell to just 74 bytes at the smallest.
The cap measures decoded payload, excluding decoder scratch. Repeat on real
snapshots and measure random reads, temporary bytes, recovery, physical
allocation and frame effects before selecting any shipped format. HLP2 is
an experiment only.

## Reusing verified section lists

In a wide saved grid the same terrain can appear under different timestamps,
coordinates and extension tags. The reader still fetches and decompresses each
record. For disk input it can avoid building a second tree for a repeated list
while the decoded columns are live. Pending edits take their usual path.

A candidate starts at the previous offset or at a list label found in the first
4 KiB. Two short comparisons suggest one length. A recent hash is a filter.
Every byte from the type through the end of the field must match the previously
parsed field. At most 4 KiB outside the field can take this path.

The normal NBT parser reads the surrounding bytes with one empty list in that
position. The parser must identify exactly this replacement as the **last**
direct `sections` field of the root. This rejects lookalikes inside arrays,
nested tags and shadowed fields. The original record must fit the byte limit.
The unchanged list already passed the same depth checks at that position.
Reserve one node per original field byte, an upper bound even for byte lists.
The new root must have the current integer data version, the requested address
and a status accepted by the ordinary reader. Any uncertainty returns to a
full parse. Only complete records can reach an upgrade or terrain decode.
Run `cargo test --locked -p horizon-client-lib --lib save::lod_sections::`
and the same command with `save::lod_tests::` for grid delivery and edits.

A generated file replay held the writer, parents and fresh reader fixed. At
49,152 chunks with 16 recurring layouts per region, the sum of process CPU
times fell 18.5% over eight pairs. Elapsed time improved in seven pairs.
The separate reader's peak RSS rose 10.2% in aggregate. At 3,072 unique chunks
the CPU change was unresolved (+0.01%, paired bootstrap interval −7.5% to
+7.6%, 12 pairs). These runs used memory-backed files and a separate mapping
driver. Repeat on diverse saves with live revisions and profile the frame
thread before attributing a gameplay gain.

### Retaining large section keys

At 8,210 bytes per field a 512 KiB payload budget holds only 63 complete
fields. With 64 recurring fields in order, the oldest is evicted just
before its next use. The grid can now share identical bytes at either end
of a field larger than 8 KiB. It retains one immutable field and the
unmatched middle of each related key. Two short probe windows remain
contiguous. Less than 128 common bytes buys no sharing. A hash alone can
never authorize a hit. The reader checks the complete field, including
both shared ends, before offering the decoded columns.

The grid charges the full backing field exactly once until its last user
leaves, even if the original entry expired. Large admissions remove expired
weak owners before evicting live entries. The 64-key and 512 KiB limits
apply to key count and payload. Metadata, decoding scratch and backing
allocations kept by weak references require separate accounting.

Run `cargo test --locked -p horizon-client-lib --lib save::lod_sections::`
to check the boundary, expiration, collisions and edits in all three
ranges. With 512 requests for the 64 fields above, a separate reader
replay went from zero hits to 384 and from 517,230 retained bytes to
8,273. The first two observations of each field still missed. Aggregate
CPU fell 70.28% and 71.52% in two 120-pair trials. In the second trial
random misses cost 7.97% more CPU in aggregate, with a paired median
increase of 0.71%. One slow pair contributed 6.35 percentage points.
Another lighting workload cost 33.97% more. These are per-trace costs
from a generated reader driver. Recheck varied edits and compare
per-worker lifetime peaks in the game before generalizing.

### Reusing reductions of a whole saved chunk

A grid with more than 128 cells may bypass the worker cache on a cold
miss at stride 16. Each cell then covers exactly one aligned chunk. A
verified section entry can supply a shared identity to the observations
that received its exact column array. The identity belongs to that entry.
An address, hash or chunk coordinate alone cannot authorize a hit. A weak reference keeps a
dead allocation from acquiring a new owner during the pointer comparison.
The identity holds no reference back to the columns.

A worker can publish the resulting vertical spans once for that identity.
Concurrent workers can compute the same vote before publication. A hit
copies the spans into an independent output column. Whole reductions have
no leaf surface. Results over 64 spans can reuse a previous cell in this
grid through at most 64 temporary identities. They never publish a span
array. Partial footprints use the original offsets and vote. A replacement
or light edit must still pass the record, revision and expiry checks.
The final validation covers every address, even when several used one
result.

Run `cargo test --locked -p horizon-client-lib --lib save::lod_sections::`
for concurrent readers and turnover, and run the same command with
`save::lod_tests::` for subgrids, light edits and saved record validation.
The test caught two injected errors. One reused the old lighting after
an edit. The other treated partial cells as whole chunks.

In one generated turnover test a shared cache of 1,024 observations and
one worker retaining 128 evicted observations added 994,304 bytes at the
64-span limit. Raising it to 256 added 3,648,512 bytes over the control.
That counts live allocation requests for those tables and results. Budget
other workers, active grids, temporary votes and allocator overhead separately.

A file-backed trial compared the algorithms inside one instrumented
binary on 24 generated layouts, eight methods and two visits in each of
16 processes. All 1,572,864 cells matched the full reduction. With the
same decoded keys the candidate avoided 3,525 reductions on first visits
and 4,044 on returns per process. Aggregate CPU fell 15.40% and 71.50%
respectively. Four layouts without sharing cost 8.13% more on first
visits in aggregate. The largest combined CPU time for those four grew
from 481 ms to 730 ms. The input files had just been written, and a
separate build was running.

A second run without the build compared the four layouts in 32 processes.
First-visit CPU rose 4.77%. One layout with 256 distinct 8,210-byte
section lists rose 16.23%. In 160 new processes on just that layout,
first-visit CPU rose 0.91% and return CPU rose 2.39%. The middle 95% of
4,000 paired resamples ranged from −3.90% to +5.83% on the first visit
and −3.28% to +8.50% on return. The slowest first visit rose from
151 to 180 ms elapsed. These comparisons leave the extra cost on
nonsharing inputs open. Measure this path again on mixed real saves
with repeated edits and concurrent workers before projecting world time,
peak client memory or frame deadlines.

## Runtime HLOD v2

Horizon stores a regenerable cache. It treats v1 or a mismatched key as a
miss and replaces that region only when writing fresh data. The offline
readers retain v1 support. Never use either cache as the authoritative save.

The 24-byte little-endian header adds signed region coordinates to v1.
Each record uses a 32-bit word with five low bits for local X, the next
five for local Z and the top 22 for compressed length minus one. A CRC32
follows, computed over the 64-bit build key, signed global 32-bit chunk X
and Z, 32-bit compressed length and the raw DEFLATE payload. The payload
comes last. Metadata changes from 16 + 12n to 24 + 8n bytes for n records.
A one-record file grows by four bytes. A complete region of 1,024 unique
chunks saves 4,088 bytes at equal payload sizes.

Each open region holds a nonblocking exclusive OS lock. A competing
sampler skips a busy region and can retry on the next read or write. A checksum failure is
a cache miss. Test contention, unsupported locks, truncated writes and
reconstruction cost on every filesystem used for release.

### Reading after another sampler writes

Keep only locked files with current headers in the eight shards of eight
regions each. After a miss, another process can create the file or replace
a stale header and release its lock. The next read checks the path again.
Check existence before evicting an open region so a walk through empty
space preserves the current files and their order. A missing chunk inside
an already locked region still uses its in-memory index.

This costs a filesystem metadata query on every repeated lookup of an
absent file. Measure that path separately from a sweep of distinct misses
and from alternating full-shard hits and misses. Count file opens as well
as elapsed time. An existing but contended file can still displace a
region when the shard is full, because a free handle is needed before
opening the replacement. Do not infer network filesystem consistency
or whole-world throughput from local tests.

### Replacing a cache file with an open reader

The lock stays with the file when its name moves. Each lookup verifies
that the cache name still identifies that regular file and has no other
hard links. A replacement forces a fresh index. This check also runs at
the write boundary, so an old index cannot suppress a new record or send
the append to a renamed backup. A new cache uses exclusive creation.
A dangling link cannot direct creation to a different name.

Run `cargo test --locked -p horizon-client-render --lib lod::cache::tests::region_name`.
The tests replace a file with the same build key, remove it, introduce a
hard link, and on Unix check both dangling and existing symbolic links.
Measure the extra metadata queries on warm hits, duplicate puts and empty
slots. Checks at operation boundaries cannot exclude a simultaneous rename
between the final query and a write by a process ignoring the lock.

### Reusing decoded detail within a request

A saved sampler looks for saved columns first. For an explicit request
of two or more chunks, its generated fallback shares a DEFLATE decoder
and a raw buffer until the last lookup. It drops raw capacity above
128 KiB after each decode, including on error. Larger valid chunks can
still be read. The 32 MiB raw limit applies to one chunk. Every read
reserves only the recorded span count beyond the four inline spans.

Each hit still checks file ownership, reads the addressed payload and
checks its CRC against the key, coordinates and length. Up to sixteen
distinct payloads of at most 4 KiB each can match by exact bytes. A
weak reference can reuse an immutable answer already in the delivery.
It can keep the inline allocation alive after the last owner drops,
while any spilled spans are freed. Count both costs. No payload history
survives the request. A later revision still replaces queued columns
independently for each address.

Run the renderer's `lod_batch_allocations` integration test and
`lod::cache::tests::read_batch` unit tests. In `horizon-client-lib`,
`repeated_generated_detail_shares_storage_but_an_edit_changes_only_its_address`
edits one of three identical chunks before delivery. Compare mixed
depths and unique payloads as well as repeated chunks. Requested bytes
are allocator traffic. The live result size excludes game state, GPU
resources, allocator overhead and other threads.

### Index memory and writer limits

Only after verifying both signed region coordinates, map a chunk to the
ten low coordinate bits in the record descriptor. A sparse map remembers
up to 224 distinct addresses. On the 225th address, promote to 1,024
direct slots. Keep invalidated sparse addresses as empty values until
eviction so failed records cannot force another hash table growth. Length
is always nonzero. A spare high bit inside the in-memory length records
validation. Neither the flag nor any part of this index goes on disk.

Reject more than 65,535 spans in one column, empty or reversed intervals,
over 32 MiB of canonical data and over 4 MiB of compressed data. A rejected
record must leave the previous bytes unchanged and allow a later valid put.
The writer reserves the canonical length, compresses into the final buffer
and fills the eight-byte frame header in place. The reader verifies that
all advertised span bytes are present before reserving their storage.

Run the portable regressions with
`cargo test --locked -p horizon-client-render --lib lod::cache::`.
They cover promotion, repairs, all 1,024 slots, extreme signed coordinates,
a complete negative region reopened from disk, the largest span count
and the first invalid count. Keep profile results separate from the
[whole-client memory test](../roadmap/1to1/residency.md).

### Reusing the compressor for a generation batch

A terrain worker owns one `WriteBatch` while draining generated neighbors.
Each record keeps the v2 header, a complete DEFLATE stream and its own
keyed position checksum. The writer can reuse a previous small payload only
when every canonical byte matches. A changed payload resets the compressor.
A raw or framed buffer larger than 64 KiB is released after the write, and
the compressor is dropped at the end of the delivery. Readers and unrelated
workers never wait on a shared compressor.

```sh
cargo test --locked -p horizon-client-render --test lod_batch_allocations -- --nocapture
cargo test --locked -p horizon-client-render --lib lod::cache::
cargo test --locked -p horizon-client-lib --lib generated_batch_reopens
```

The first test writes 64 distinct chunks, reopens all 64 with a fresh
index, and compares the full files. It meters successful allocation requests
on the writing thread. On Linux, individual writes requested 26,847,914
bytes and the batch requested 432,868. Peak live bytes rose from 424,521
to 430,922. Both counters returned to zero. A control using a fresh writer
for every chunk broke the fourfold savings requirement. The fixture also
requires a batch peak below 1 MiB. These budgets cover this writer only.

A separate release harness compared the previous and new writers on
1,024 synthetic chunks at a time. Across 360 processes and 15 cases, the
independently decoded records, framed bytes by address, and file sizes
matched. The 64-chunk batches cut allocation traffic on mixed terrain.
With one worker, median write CPU time for interleaved terrain rose from
194.00 to 202.35 ms, while grouping similar terrain reduced it from 197.74
to 188.03 ms. With 16 workers sharing one logical CPU, the grouped peak
rose from 3,846.5 to 4,361.3 KiB. Timings include competing build activity.
Recheck the comparison on a quiet host with real delivery sizes, concurrent
uploads and a client memory trace before making a frame or residency claim.

## Splitting a chunk into column pages

HLP2 needs at least one complete chunk per page. A chunk with 29 spans and
a water surface per column takes 94,464 canonical bytes. At a 32 KiB limit
it has no legal HLP2 encoding. Try the HLC1 experiment on the same input.

```sh
python3 -m tools.lod_column_bench --page-bytes 8192
python3 -m tools.lod_column_bench "$REGION" --page-bytes 32768
python3 -B -m unittest discover -s tests -p 'test_lod_column_bench.py'
```

HLC1 packs whole columns greedily in chunk order. The header and checksummed
directory include a slot per chunk and a record per page with column count,
stored length, canonical length, codec and CRC. Each page chooses the shortest
of raw bytes, raw DEFLATE, byte planes, gap and width planes, or gaps with
a page-local state and biome palette. Heights wrap reversibly at 16 bits.
The previous height resets at every column. Both light bytes survive.
An oversized single column is reported with its coordinates and byte count.

Reopening decodes pages in shuffled order, reassembles chunk coordinates and
compares every canonical byte. Local synthetic seed 1234 results with zlib
1.3.2 include all framing and directory bytes.

| Page limit | HLP2 bytes | HLC1 bytes | HLC1 pages | Largest HLC1 decoded page |
| ---: | ---: | ---: | ---: | ---: |
| 8,192 | 59,290 | 53,520 | 40 | 8,190 |
| 32,768 | 49,813 | 50,207 | 10 | 32,768 |
| 1,048,576 | 46,838 | 51,122 | 1 | 323,584 |

HLC1 saved 5,770 bytes at 8 KiB and cost 394 extra bytes at 32 KiB.
Measure random access and rebuild cost on actual workloads. This greedy
split does not exhaust all partitions. Neither experiment modifies its input.

## Separate saved records from generated chunks

Both `world_lod_audit.py` and `lod_replay_audit.py save` retain their structural
counts. The latter calls that count `chunks`. Each structurally valid record
belongs to exactly one of `full_chunks`, `proto_chunks` or `unknown_status_chunks`.
The `generation_statuses` histogram uses the ten 26.3 registry names.
An unqualified name such as `full` is normalized to `minecraft:full`.
Only that status earns full credit. A 25-record inventory containing one
full chunk, sixteen terrain chunks and eight features chunks therefore has
one full and twenty-four unfinished chunks. Bounds affect structural coverage
only. Status totals cover every structural record in every audited dimension.

The v2 JSONL inventory records `generation_status` per structural record.
A null value has a `status_error` included in the summary's `status_errors`.
The scanner validates the entire named NBT compound, checks root `xPos` and
`zPos` against the slot, and reads the root `Status` string. It accepts gzip,
zlib, raw payloads and Minecraft's `LZ4Block` streams, including external
chunks. The audit checks the method, declared block size, match bounds and
28-bit XXH32 checksum on every LZ4 block. The blocks share one output budget.
A zero-length terminator must have a zero checksum and end the record. The
runtime can stop earlier when reading a chunk. This audit hashes every
stored byte, including bytes after a rejected block. Unknown registry names,
incomplete streams, malformed NBT, mismatched coordinates and records beyond
the decoder limits stay unknown. The decoder limits each record to 8 MiB of
NBT, nesting depth 64 and 100,000 tag visits. It skips packed arrays without
expanding them into objects and continues hashing all stored bytes on failure.

A successful structural audit can still have unknown or unfinished chunks.
Retain their coordinates and investigate them before claiming generation
coverage. A full status alone cannot establish terrain fidelity or LOD coverage.

## Reproduce a finite HLC1 size bound

`tools.lod_column_proof` checks the complete set of candidate pages on the
built-in synthetic fixture. Keep the page cap, stride and sorted chunk
number fixed between creation and independent verification. Specify a new
output path. The certificate contains sizes and indexes, with no game data.

```sh
python3 -m tools.lod_column_proof chunk-32.json --create --chunk 32 --stride 1 --cap 1024
python3 -m tools.lod_column_proof chunk-32.json --chunk 32 --stride 1 --cap 1024
python3 -m unittest discover -s tests -p test_lod_column_proof.py
```

Each vertex of the search graph is a permitted column boundary. Stride 1
allows every boundary. A larger stride includes the greedy cuts and grid
multiples. An edge covers at least one column and respects the decoded page
limit. For each edge, reproduce every eligible codec length using the same
zlib version. Include the page header and preserve the original order.
The verifier regenerates the boundary set and visits every legal edge.
It builds the planes separately from the search encoder and uses their
actual lengths. Palettes assign indexes in first-occurrence order, up to
255 entries. An inflated transform exactly as long as the raw page remains
eligible. On zlib 1.3.2, the 277-byte cap and 16,384 stride expose a
regression at columns [12285,12296). Including the equal-length transform
reduced this file from 115,040 to 115,034 bytes. A
missing option, altered byte cost or extra edge fails. The experiment has
a 100,000-edge work limit. Reduce the fixture or use a coarser stride if a
planned search exceeds it. Always report how the domain changed.

The initial prefix cost must equal zero. For each edge from i to j, every
eligible encoding must satisfy `prefix[j] <= prefix[i] + header + payload`.
Adding those inequalities along any path gives a lower bound at the last
boundary. The selected file must attain that bound after adding the fixed
region header, slots and directory checksum. Reopen the serialized result
in three page orders and compare the key, coordinates and every column byte.
The independent tiny test enumerates all partitions and codec combinations.

On the 64-chunk synthetic fixture using zlib 1.3.2, the 8,192-byte cap gave
53,520 bytes with greedy cuts, 53,170 with stride 64 and 53,131 with stride 16.
At a 1,024-byte cap, the stride-1 minima for sorted chunks 32 and 63 were
858 and 3,183 bytes. These are finite results for HLC1, a fixed codec menu,
DEFLATE settings and declared input order. Other codecs, different access
costs and production data remain open.

## Challenge the codec family with a surface predictor

Run the opt-in HLX1 experiment on the same canonical columns and page cap.

```sh
python3 -m tools.lod_column_bench --page-bytes 32768
python3 -m tools.lod_column_bench --page-bytes 32768 --surface-predictor
```

The sixth candidate separates surface, water and span fields into byte
planes and XORs each span state with the surface state in that column.
An absent surface predicts zero. Gaps wrap at 16 bits. Both light bytes
and the full biome and state survive. The extra codec competes on each
page with all five HLC1 options, including raw. Only smaller payloads win.
A separate file magic keeps HLC1 certificates tied to the original menu.

| Page cap | Greedy HLC1 | HLC1 minimum on the indicated grid | Greedy HLX1 |
| ---: | ---: | ---: | ---: |
| 8,192 | 53,520 | 53,131 at stride 16 | 31,490 |
| 32,768 | 50,207 | 49,889 at stride 32 | 27,559 |

These byte counts include all framing on synthetic seed 1234 with zlib
1.3.2. The fixture frequently reuses surface states underground. The
predictor can add CPU and scratch memory even if it wins no pages.
Compare the canonical hash, decode cost and allocation peak on held-out
regions before considering a runtime change. HLX1 has no minimum-size claim.
