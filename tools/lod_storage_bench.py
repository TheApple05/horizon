#!/usr/bin/env python3
"""Lossless storage experiment for one closed HLOD region, or a synthetic fixture.

The experimental HLP2 layout is little-endian and byte aligned. One header
(magic, cache key, region x/z, page count) precedes a directory of page records
(codec, chunk count, absolute offset, stored length, CRC32 of canonical bytes).
Each page record is followed by its entries (local slot, raw length). Slots must
increase across all pages. A CRC32 over the complete header and directory
precedes independent page payloads. No external dictionary or shared state.
The byte minimum applies only to this layout, order, size cap and codec menu.
"""
import argparse
import hashlib
import io
import json
from pathlib import Path
import random
import struct
import time
import zlib

SOURCE = struct.Struct("<4sIQ")
RECORD = struct.Struct("<iiI")
HEADER = struct.Struct("<4sQiiH")
DIRECTORY_CRC = struct.Struct("<I")
PAGE = struct.Struct("<BHIII")
ENTRY = struct.Struct("<HI")
WIDTHS = (1, 2, 4, 8, 16, 32, 64)
CODECS = ("raw", "deflate6", "deflate9", "xor-deflate6", "xor-deflate9")
MAX_RECORD = 1 << 22
MAX_INPUT = 64 << 20


def check(ok, message):
    if not ok:
        raise ValueError(message)


def deflate(data, level=6):
    encoder = zlib.compressobj(level, wbits=-15)
    return encoder.compress(data) + encoder.flush()


def inflate(data, limit):
    # max_length=0 disables zlib's bound, so never accept a negative budget.
    check(0 <= limit <= MAX_INPUT, "invalid inflate limit")
    codec = zlib.decompressobj(-15)
    raw = codec.decompress(data, limit + 1)
    check(len(raw) <= limit and codec.eof and not codec.unused_data, "invalid or oversized DEFLATE")
    return raw


def validate(data):
    """Check the column layout in crates/horizon-client-render/src/lod/cache.rs."""
    at = 0
    for _ in range(256):
        check(at < len(data) and data[at] <= 2, "bad column")
        at += (1, 11, 19)[data[at]]
        check(at + 2 <= len(data), "short surface")
        spans = int.from_bytes(data[at:at + 2], "little")
        at += 2
        check(at + 12 * spans <= len(data), "short span")
        for _ in range(spans):
            low, high = struct.unpack_from("<hh", data, at)
            check(low < high, "empty span")
            at += 12
    check(at == len(data), "trailing column bytes")


def read_hlod(stream):
    magic, version, key = SOURCE.unpack(stream.read(SOURCE.size))
    check(magic == b"HLOD" and version in (1, 2), "expected HLOD v1 or v2")
    if version == 2:
        rx, rz = struct.unpack("<ii", stream.read(8))
        check(all(-(1 << 26) <= v < 1 << 26 for v in (rx, rz)), "invalid region")
    stride = 8 if version == 2 else RECORD.size
    file_header = 24 if version == 2 else SOURCE.size
    live = {}
    total = count = 0
    while header := stream.read(stride):
        if version == 2:
            word, checksum = struct.unpack("<II", header)
            x, z, n = rx * 32 + (word & 31), rz * 32 + ((word >> 5) & 31), (word >> 10) + 1
        else:
            x, z, n = RECORD.unpack(header)
        check(0 < n <= MAX_RECORD, "record size")
        compressed = stream.read(n)
        check(len(compressed) == n, "short record")
        if version == 2:
            prefix = struct.pack("<QiiI", key, x, z, n)
            check(zlib.crc32(compressed, zlib.crc32(prefix)) == checksum, "bad HLOD checksum")
        raw = inflate(compressed, min(8 * MAX_RECORD, MAX_INPUT - total))
        validate(raw)
        total += len(raw)
        live[z, x] = raw, n  # The last record for this chunk wins.
        count += 1
    check(len({(x >> 5, z >> 5) for z, x in live}) == 1, "expected one nonempty region")
    rows = [(x, z, live[z, x][0]) for z, x in sorted(live)]
    info = dict(hlod_version=version, source_bytes=stream.tell(), obsolete_records=count - len(rows),
                live_hlod_bytes=file_header + sum(stride + n for _, n in live.values()))
    return key, rows, info


def synthetic():
    rng = random.Random(1234)
    out = bytearray(SOURCE.pack(b"HLOD", 1, 17))
    for i in range(64):
        raw = bytearray()
        for j in range(256):
            if i < 8:
                raw.extend(b"\0\0\0")
                continue
            water = 16 <= i < 32
            h = 64 if i < 16 else 65 + ((j // 16 + i) % 9)
            state = 3 if i < 48 else rng.getrandbits(32)
            raw.extend(struct.pack("<BiIH", 1 + water, h, state, j % 3))
            if water:
                raw.extend(struct.pack("<iI", h + 3, 13))
            caves = i >= 32
            raw.extend(struct.pack("<H", int(caves)))
            if caves:
                raw.extend(struct.pack("<hhIHH", -42, h - 8, state, 5, rng.randrange(256)))
        compressed = deflate(raw)
        out.extend(RECORD.pack(-32 + i % 8, 32 + i // 8, len(compressed)))
        out.extend(compressed)
    return bytes(out)


def predict(chunks, inverse=False):
    """XOR only equal-length neighbors, reset at each page boundary."""
    previous = b""
    for data in chunks:
        value = data
        if len(previous) == len(data):
            value = (int.from_bytes(data, "little") ^ int.from_bytes(previous, "little")).to_bytes(
                len(data), "little")
        previous = value if inverse else data
        yield value


def encode(rows, codec):
    chunks = [r[2] for r in rows]
    data = b"".join(predict(chunks) if codec.startswith("xor") else chunks)
    return data if codec == "raw" else deflate(data, int(codec[-1]))


def optimize(rows, cap, *, encode_page=encode):
    # D[j] includes all metadata. Independent byte-aligned pages have additive cost.
    best = [(HEADER.size + DIRECTORY_CRC.size, 0, "")]
    for j in range(1, len(rows) + 1):
        costs = []
        for width in WIDTHS:
            if width > j:
                break
            part = rows[j-width:j]
            if sum(len(r[2]) for r in part) > cap:
                break
            prefix = best[j-width][0] + PAGE.size + ENTRY.size * width
            for codec in CODECS:
                costs.append((prefix + len(encode_page(part, codec)), width, codec))
        check(costs, "decoded page cap below a single chunk")
        best.append(min(costs))
    plan, at = [], len(rows)
    while at:
        _, width, codec = best[at]
        plan.append((width, codec))
        at -= width
    return best[-1][0], plan[::-1]


def metadata_size(pages, chunks):
    return HEADER.size + pages * PAGE.size + chunks * ENTRY.size + DIRECTORY_CRC.size


def check_entry(previous, slot, size):
    check(previous < slot < 1024, "region slots must strictly increase")
    check(0 < size <= 8 * MAX_RECORD, "invalid chunk size")


def frame(key, rows, plan, *, encode_page=encode):
    check(1 <= len(plan) <= len(rows) <= 1024, "invalid partition size")
    check(sum(len(raw) for _, _, raw in rows) <= MAX_INPUT, "region over cap")
    rx, rz = rows[0][0] >> 5, rows[0][1] >> 5
    check(all(-(2**26) <= n < 2**26 for n in (rx, rz)), "chunk coordinate overflow")
    directory = bytearray(HEADER.pack(b"HLP2", key, rx, rz, len(plan)))
    start = metadata_size(len(plan), len(rows))
    payload = bytearray()
    at, previous = 0, -1
    for width, codec in plan:
        check(width in WIDTHS and codec in CODECS and at + width <= len(rows), "bad page")
        part = rows[at:at + width]
        data = encode_page(part, codec)
        crc = zlib.crc32(b"".join(r[2] for r in part))
        directory.extend(PAGE.pack(CODECS.index(codec), width, start + len(payload), len(data), crc))
        for x, z, raw in part:
            check((x >> 5, z >> 5) == (rx, rz), "mixed regions")
            slot = (z & 31) * 32 + (x & 31)
            check_entry(previous, slot, len(raw))
            previous = slot
            directory.extend(ENTRY.pack(slot, len(raw)))
        payload.extend(data)
        at += width
    directory.extend(DIRECTORY_CRC.pack(zlib.crc32(directory)))
    check(len(directory) == start and at == len(rows), "bad partition")
    return bytes(directory + payload)


def reopen(blob, cap):
    check(len(blob) >= metadata_size(1, 1), "short header")
    magic, key, rx, rz, pages = HEADER.unpack_from(blob)
    check(magic == b"HLP2" and 1 <= pages <= 1024, "invalid header")
    check(all(-(2**26) <= n < 2**26 for n in (rx, rz)), "chunk coordinate overflow")
    # The first absolute payload offset also delimits the metadata. Bound that
    # offset independently before checking the CRC or decoding any payload.
    end = PAGE.unpack_from(blob, HEADER.size)[2]
    check(metadata_size(pages, pages) <= end <= min(len(blob), metadata_size(pages, 1024)),
          "bad directory size")
    directory_end = end - DIRECTORY_CRC.size
    expected, = DIRECTORY_CRC.unpack_from(blob, directory_end)
    check(zlib.crc32(blob[:directory_end]) == expected, "bad metadata checksum")
    cursor, previous, total = HEADER.size, -1, 0
    rows = []
    for _ in range(pages):
        check(cursor + PAGE.size <= directory_end, "short page directory")
        codec, width, start, stored, crc = PAGE.unpack_from(blob, cursor)
        check(codec < len(CODECS) and width in WIDTHS, "invalid page")
        check(start == end and 0 < stored <= 2 * MAX_INPUT and start + stored <= len(blob), "bad offset")
        end = start + stored
        cursor += PAGE.size
        check(cursor + width * ENTRY.size <= directory_end, "short entries")
        entries = [ENTRY.unpack_from(blob, cursor + i * ENTRY.size) for i in range(width)]
        cursor += width * ENTRY.size
        size = 0
        for slot, n in entries:
            check_entry(previous, slot, n)
            previous = slot
            size += n
        total += size
        check(size <= cap and total <= MAX_INPUT, "decoded page or region over cap")
        check(codec or stored == size, "bad raw length")
        data = blob[start:end] if codec == 0 else inflate(blob[start:end], size)
        check(len(data) == size, "bad page length")
        parts, pos = [], 0
        for _, n in entries:
            parts.append(data[pos:pos+n])
            pos += n
        if CODECS[codec].startswith("xor"):
            parts = list(predict(parts, inverse=True))
        check(zlib.crc32(b"".join(parts)) == crc, "bad page checksum")
        for (slot, _), chunk in zip(entries, parts):
            rows.append((32 * rx + slot % 32, 32 * rz + slot // 32, chunk))
    check(cursor == directory_end and end == len(blob), "bad framing")
    return key, rows


def measure(key, rows, plan, cap):
    peak = at = 0
    for width, _ in plan:
        peak = max(peak, sum(len(r[2]) for r in rows[at:at+width]))
        at += width
    if peak > cap:
        return dict(eligible=False, max_decoded_page=peak)
    begin = time.process_time_ns()
    blob = frame(key, rows, plan)
    encoded = time.process_time_ns()
    restored = reopen(blob, cap)
    decoded = time.process_time_ns()
    check(restored == (key, rows), "failed byte-exact round trip")
    return dict(eligible=True, bytes=len(blob), pages=len(plan), max_decoded_page=peak,
                metadata=metadata_size(len(plan), len(rows)),
                encode_cpu_ns=encoded - begin, decode_cpu_ns=decoded - encoded)


def benchmark(stream, cap):
    key, rows, info = read_hlod(stream)
    n = len(rows)
    baseline = {}
    for width in WIDTHS:
        if width > n:
            break
        # Greedily cover a short tail with smaller legal powers of two.
        widths = [width] * (n // width) + [w for w in reversed(WIDTHS) if (n % width) & w]
        for codec in CODECS:
            plan = [(w, codec) for w in widths]
            baseline[f"{width}/{codec}"] = measure(key, rows, plan, cap)
    cost, plan = optimize(rows, cap)
    winner = measure(key, rows, plan, cap)
    check(winner["bytes"] == cost, "search cost disagrees with serialized file")
    canonical = hashlib.sha256(SOURCE.pack(b"HLOD", 1, key))
    for x, z, data in rows:
        canonical.update(RECORD.pack(x, z, len(data)))
        canonical.update(data)
    return dict(info, format="HLP2", live_chunks=n, column_bytes=sum(len(r[2]) for r in rows),
                canonical_sha256=canonical.hexdigest(), zlib=zlib.ZLIB_RUNTIME_VERSION,
                order="(z, x)", widths=WIDTHS, codecs=CODECS, decoded_page_cap=cap,
                fixed=baseline, optimum=dict(winner, plan=plan))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("region", type=Path, nargs="?", help="read one HLOD v1 or v2 file")
    parser.add_argument("--page-bytes", type=int, default=1 << 20, help="decoded page size limit")
    args = parser.parse_args()
    try:
        with args.region.open("rb") if args.region else io.BytesIO(synthetic()) as stream:
            result = benchmark(stream, args.page_bytes)
    except (OSError, ValueError, zlib.error, struct.error) as e:
        parser.error(str(e))
    result["source"] = f"HLOD v{result['hlod_version']} file" if args.region else "synthetic seed 1234, zlib DEFLATE level 6"
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
