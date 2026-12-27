# Checking a saved world and its LOD storage

Run these developer tools from the repository root with Python 3.11 or newer.
Keep worlds, manifests and raw records private. Neither tool writes to the world.

## Saved records

Use a frozen snapshot and a new output path outside it. Coordinates are chunks,
including the low corner and excluding the high corner.

```sh
python3 tools/world_lod_audit.py "$WORLD" --manifest "$REPORT/world.jsonl" \
  --bounds minecraft:overworld -32 0 32 1
```

Omit the bounds to inventory only allocated records across all dimensions.
The manifest is deterministic in dimension, region and slot order. Check the
digest and error counts before reusing an inventory. Missing required chunks,
truncation, sector overlaps and bad external records invalidate coverage.
An absent slot with a timestamp is a possible deletion. The inventory checks
the stored representation only. It cannot determine whether the payload
decodes to the right blocks or whether the renderer ever shows them.

## Lossless storage experiment

```sh
python3 tools/lod_storage_bench.py --page-bytes 32768
python3 tools/lod_storage_bench.py "$REGION" --page-bytes 1048576
```

The first command generates an in-memory synthetic region. The second reads
one closed HLOD v1 file. Compare canonical payload digest, live and obsolete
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
an experiment only. The game continues to read and write HLOD v1.
