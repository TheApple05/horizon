"""HLC1 lossless column-page experiment. Never writes the game's cache.

python3 -m tools.lod_column_bench [REGION] --page-bytes 32768
"""

import argparse
from collections import Counter
import hashlib
import io
import json
from pathlib import Path
import random
import struct
import time
import zlib

from .lod_storage_bench import (
    MAX_INPUT,
    RECORD,
    SOURCE,
    check,
    deflate,
    inflate,
    read_hlod,
    synthetic,
    validate,
)

HEADER = struct.Struct("<4sQiiHI")
SLOT = struct.Struct("<H")
PAGE = struct.Struct("<BIIII")
CRC = struct.Struct("<I")
SPAN = struct.Struct("<HH6s2s")
CODECS = ("raw", "deflate", "planes", "gaps", "palette-gaps")


def prefix(data, at):
    check(at < len(data) and data[at] < 3, "bad surface tag")
    end = at + (3, 13, 21)[data[at]]
    check(end <= len(data), "short prefix")
    return end, int.from_bytes(data[end - 2 : end], "little")


def columns(chunk):
    validate(chunk)
    at = 0
    for _ in range(256):
        end, spans = prefix(chunk, at)
        end += spans * SPAN.size
        yield chunk[at:end]
        at = end


def partition(rows, cap):
    check(0 < cap <= MAX_INPUT, "bad page limit")
    page = []
    used = 0
    for x, z, chunk in rows:
        for i, col in enumerate(columns(chunk)):
            check(len(col) <= cap, f"chunk {x},{z} column {i} needs {len(col)} bytes")
            if used + len(col) > cap:
                yield page
                page = []
                used = 0
            page.append(col)
            used += len(col)
    if page:
        yield page


def transform(page, codec):
    heads = bytearray()
    spans = bytearray()
    palette = {}
    for col in page:
        end, _ = prefix(col, 0)
        heads.extend(col[:end])
        previous = 0
        for low, high, material, light in SPAN.iter_unpack(col[end:]):
            if codec == 4:
                if len(palette) == 255 and material not in palette:
                    return None
                material = bytes([palette.setdefault(material, len(palette))])
            a, b = (low, high) if codec == 2 else ((low - previous) & 65535, (high - low) & 65535)
            spans.extend((a & 255, b & 255))
            spans.extend(material)
            spans.extend((a >> 8, b >> 8))
            spans.extend(light)
            previous = high
    width = 7 if codec == 4 else 12
    if codec == 4:
        # The decoder bounds the inflated transform by the raw page size.
        # Equal-size inputs are legal and can still win after DEFLATE.
        if 1 + 6 * len(palette) > 5 * (len(spans) // width):
            return None
        heads.append(len(palette))
        heads.extend(b"".join(palette))
    return bytes(heads) + b"".join(spans[i::width] for i in range(width))


def best(page):
    raw = b"".join(page)
    choices = [(len(raw), 0, raw)]
    for codec in range(1, len(CODECS)):
        data = raw if codec == 1 else transform(page, codec)
        if data is not None:
            packed = deflate(data)
            choices.append((len(packed), codec, packed))
    length, codec, packed = min(choices)
    return PAGE.pack(codec, len(page), length, len(raw), zlib.crc32(raw)), packed


def unpack(data, codec, count, size):
    if codec < 2:
        raw = data if codec == 0 else inflate(data, size)
        check(len(raw) == size, "wrong page size")
        at = 0
        for _ in range(count):
            end, n = prefix(raw, at)
            at = end + 12 * n
            check(at <= size, "short body")
        check(at == size, "trailing body")
        return raw
    buf = inflate(data, size)
    # Read prefixes independently, then invert the byte planes without a
    # previous page or a dictionary from a different page.
    at = total = 0
    for _ in range(count):
        at, n = prefix(buf, at)
        total += n
    check(at + total * 12 == size, "incorrect decoded size")
    width = 12
    table = None
    if codec == 4:
        check(at < len(buf), "missing palette")
        width = 7
        entries = buf[at]
        at += 1
        table = [buf[i : i + 6] for i in range(at, at + entries * 6, 6)]
        at += entries * 6
    check(at + width * total == len(buf), "wrong plane length")
    pos = i = 0
    out = bytearray()
    for _ in range(count):
        end, n = prefix(buf, pos)
        out.extend(buf[pos:end])
        pos = end
        previous = 0
        for _ in range(n):
            lane = buf[at + i :: total]
            low = lane[0] + (lane[-4] << 8)
            high = lane[1] + (lane[-3] << 8)
            if codec != 2:
                low = (low + previous) & 65535
                high = (high + low) & 65535
            material = lane[2:8]
            if table is not None:
                check(lane[2] < len(table), "bad palette index")
                material = table[lane[2]]
            out.extend(SPAN.pack(low, high, material, lane[-2:]))
            previous = high
            i += 1
    return bytes(out)


def serialize(key, rows, cap):
    rx, rz = (v >> 5 for v in rows[0][:2])
    slots = []
    for x, z, chunk in rows:
        check((x >> 5, z >> 5) == (rx, rz), "mixed regions")
        slot = (x & 31) + 32 * (z & 31)
        check(not slots or slots[-1] < slot, "noncanonical slots")
        slots.append(slot)
    check(sum(len(row[2]) for row in rows) <= MAX_INPUT, "oversized region")
    directory = bytearray()
    payload = bytearray()
    for page in partition(rows, cap):
        header, body = best(page)
        directory.extend(header)
        payload.extend(body)
    meta = HEADER.pack(b"HLC1", key, rx, rz, len(rows), len(directory) // PAGE.size)
    meta += b"".join(SLOT.pack(slot) for slot in slots) + directory
    return meta + CRC.pack(zlib.crc32(meta)) + payload


def reopen(blob, cap, seed=1234):
    check(len(blob) >= HEADER.size and 0 < cap <= MAX_INPUT, "bad input")
    magic, key, rx, rz, chunks, pages = HEADER.unpack_from(blob)
    check(magic == b"HLC1" and 1 <= chunks <= 1024 and 1 <= pages <= chunks * 256, "bad header")
    directory = HEADER.size + chunks * SLOT.size
    end = directory + pages * PAGE.size
    check(
        end + CRC.size <= len(blob) and zlib.crc32(blob[:end]) == CRC.unpack_from(blob, end)[0],
        "bad directory checksum",
    )
    slots = [SLOT.unpack_from(blob, i)[0] for i in range(HEADER.size, directory, SLOT.size)]
    check(slots == sorted(set(slots)) and slots[-1] < 1024, "bad slots")
    cursor = end + CRC.size
    total = seen = 0
    records = []
    for index in range(pages):
        c, count, length, size, crc = PAGE.unpack_from(blob, directory + index * PAGE.size)
        check(c < len(CODECS) and count and 0 < length <= size <= cap and count * 3 <= size, "bad page")
        total += size
        seen += count
        check(total <= MAX_INPUT and cursor + length <= len(blob), "region overflow")
        records.append((index, cursor, c, count, length, size, crc))
        cursor += length
    check(seen == chunks * 256 and cursor == len(blob), "bad column count or trailing bytes")
    decoded = [None] * pages
    random.Random(seed).shuffle(records)
    for index, start, c, count, length, size, crc in records:
        raw = unpack(blob[start : start + length], c, count, size)
        check(zlib.crc32(raw) == crc, "page checksum")
        decoded[index] = raw
    data = b"".join(decoded)
    at = 0
    rows = []
    for slot in slots:
        start = at
        for _ in range(256):
            at, n = prefix(data, at)
            at += n * 12
        chunk = data[start:at]
        validate(chunk)
        rows.append((rx * 32 + slot % 32, rz * 32 + slot // 32, chunk))
    check(at == len(data), "unused data")
    return (
        key,
        rows,
        dict(
            pages=pages,
            metadata_bytes=end + CRC.size,
            codecs=Counter(CODECS[r[2]] for r in records),
            largest_page=max(r[5] for r in records),
        ),
    )


def benchmark(stream, cap):
    key, rows, info = read_hlod(stream)
    begin = time.process_time_ns()
    blob = serialize(key, rows, cap)
    middle = time.process_time_ns()
    other_key, decoded, stats = reopen(blob, cap)
    end = time.process_time_ns()
    check(key == other_key and rows == decoded, "column page round trip failed")
    canonical = hashlib.sha256(SOURCE.pack(b"HLOD", 1, key))
    for x, z, data in rows:
        canonical.update(RECORD.pack(x, z, len(data)))
        canonical.update(data)
    return dict(
        info,
        **stats,
        format="HLC1",
        canonical_sha256=canonical.hexdigest(),
        live_chunks=len(rows),
        bytes=len(blob),
        page_limit=cap,
        encode_cpu_ns=middle - begin,
        reopen_cpu_ns=end - middle,
        zlib=zlib.ZLIB_RUNTIME_VERSION,
        partition="greedy whole columns",
        ceiling="OPEN",
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("region", type=Path, nargs="?")
    parser.add_argument("--page-bytes", type=int, default=32768)
    args = parser.parse_args()
    try:
        with args.region.open("rb") if args.region else io.BytesIO(synthetic()) as stream:
            result = benchmark(stream, args.page_bytes)
    except (ValueError, OSError, struct.error, zlib.error) as exc:
        parser.error(str(exc))
    print(json.dumps(dict(result, source=f"HLOD v{result['hlod_version']}" if args.region else "synthetic seed 1234"), indent=2))


if __name__ == "__main__":
    main()
