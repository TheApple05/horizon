"""Compare one closed HLOD region with HLP2 and lossless repeat directories.

Run python3 -m tools.lod_dictionary_bench [region] [--page-bytes N].
Compares complete logical sizes for original, first, last and sorted value order.
The decoded page cap applies to HLP2 pages. Directory bytes are charged separately.
No files are modified. Horizon's game cache continues to use HLOD.
"""
import argparse
import io
import json
from pathlib import Path
import struct
import time
import zlib

from . import lod_lookup_frontier as lookup
from . import lod_storage_bench as hlod
from .lod_storage_bench import check

# Magic, representative order, directory layout, codec, repeat count, stored bytes.
# A single HLP2 file follows the directory. The final CRC covers everything above.
HEADER = struct.Struct("<4sBBBHH")
PAIR = struct.Struct("<HH")
CRC = struct.Struct("<I")
DENSE = struct.Struct("<1024H")
ORDERS = ("first", "last", "sorted")
LAYOUTS = ("slots", "steps", "dense", "ranks", "nearby")
LEVELS = (0, 6, 9)


def slot(x, z):
    return (z & 31) * 32 + (x & 31)


def partition(rows, last):
    # Dictionary membership requires equality of the entire canonical string.
    owners = {raw: slot(x, z) for x, z, raw in (rows if last else reversed(rows))}
    direct, repeats = [], []
    for x, z, raw in rows:
        index, owner = slot(x, z), owners[raw]
        if owner == index:
            direct.append((x, z, raw))
        else:
            repeats.append((index, owner))
    return direct, repeats


def directories(repeats):
    exact, steps, dense = bytearray(), bytearray(), [0] * 1024
    previous = -1
    for index, owner in repeats:
        exact.extend(PAIR.pack(index, owner))
        steps.extend(PAIR.pack(index - previous, abs(index - owner)))
        previous = index
        dense[index] = owner + 1
    for layout, raw in enumerate((exact, steps, DENSE.pack(*dense))):
        yield from methods(layout, raw)
    if all(abs(i - owner) <= 255 for i, owner in repeats):
        nearby = bytearray(1024)
        for i, owner in repeats:
            nearby[i] = abs(i - owner)
        yield from methods(4, nearby.rstrip(bytes(1)))


def methods(layout, raw):
    for codec, level in enumerate(LEVELS):
        data = hlod.deflate(raw, level) if level else bytes(raw)
        yield len(data), layout, codec, data


def unpack_directory(raw, layout, last):
    previous = -1
    if layout == 4:
        for i, distance in enumerate(raw):
            if distance:
                yield i, i + distance if last else i - distance
        return
    if layout == 2:
        for i, owner in enumerate(DENSE.unpack(raw)):
            if owner:
                yield i, owner - 1
        return
    for index, owner in PAIR.iter_unpack(raw):
        if layout == 1:
            index += previous
            owner = index + owner if last else index - owner
        check(previous < index < 1024, "repeats out of order")
        previous = index
        yield index, owner


def ranked(rows):
    """Use virtual slots for sorted values. Store original addresses in the rank map."""
    values = sorted({raw for _, _, raw in rows})
    rx, rz = rows[0][0] & ~31, rows[0][1] & ~31
    direct = [(rx + i % 32, rz + i // 32, raw) for i, raw in enumerate(values)]
    lookup_id = {raw: i for i, raw in enumerate(values, 1)}
    bits = len(values).bit_length()  # 0 means absent
    packed = sum(lookup_id[raw] << (slot(x, z) * bits) for x, z, raw in rows)
    data = packed.to_bytes(128 * bits, "little").rstrip(b"\0")
    return direct, data


def expand_ranks(direct, raw, count):
    values = [v for _, _, v in direct]
    check(values == sorted(set(values)), "unsorted or duplicate value")
    check(all(slot(x, z) == i for i, (x, z, _) in enumerate(direct)), "invalid virtual slot")
    rx, rz = direct[0][0] & ~31, direct[0][1] & ~31
    bits = len(direct).bit_length()
    packed = int.from_bytes(raw, "little")
    seen, rows, total = set(), [], 0
    for i in range(1024):
        rank = packed & ((1 << bits) - 1)
        packed >>= bits
        if rank:
            check(rank <= len(values), "invalid rank")
            value = values[rank - 1]
            total += len(value)
            check(total <= hlod.MAX_INPUT, "expanded region over cap")
            rows.append((rx + i % 32, rz + i // 32, value))
            seen.add(rank)
    check(not packed and len(seen) == len(values), "unused value")
    check(len(rows) == len(values) + count, "invalid rank count")
    return rows


def reopen(blob, cap):
    check(type(cap) is int and 0 < cap <= hlod.MAX_INPUT, "invalid page cap")
    if blob[:4] == b"HLP2":
        key, rows = hlod.reopen(blob, cap)
        lookup.validate(rows, cap)
        return key, rows
    check(len(blob) >= HEADER.size + CRC.size, "short dictionary")
    magic, order, layout, codec, count, size = HEADER.unpack_from(blob)
    check(magic == b"HLD1" and order < len(ORDERS), "bad dictionary header")
    check(layout < len(LAYOUTS) and codec < len(LEVELS), "bad directory method")
    check(0 < count < 1024 and 0 < size <= 4096, "bad directory size")
    end = HEADER.size + size
    check(end < len(blob) - CRC.size, "short body")
    expected, = CRC.unpack_from(blob, len(blob) - CRC.size)
    check(zlib.crc32(memoryview(blob)[:-CRC.size]) == expected, "bad dictionary checksum")
    key, direct = hlod.reopen(blob[end:-CRC.size], cap)
    lookup.validate(direct, cap)
    check(len(direct) + count <= 1024, "too many entries")
    check((ORDERS[order] == "sorted") == (layout == 3), "wrong rank order")
    data = blob[HEADER.size:end]
    if layout in (3, 4):
        limit = 128 * len(direct).bit_length() if layout == 3 else 1024
        raw = hlod.inflate(data, limit) if codec else data
        check(0 < len(raw) <= limit and raw[-1], "noncanonical map")
        if layout == 3:
            return key, expand_ranks(direct, raw, count)
    else:
        length = DENSE.size if layout == 2 else PAIR.size * count
        raw = hlod.inflate(data, length) if codec else data
        check(len(raw) == length, "bad decoded directory size")
    last = ORDERS[order] == "last"
    refs = list(unpack_directory(raw, layout, last))
    check(len(refs) == count, "bad repeat count")
    table = {slot(x, z): value for x, z, value in direct}
    check(len(set(table.values())) == len(table), "duplicate representative")
    total = sum(map(len, table.values()))
    rx, rz = direct[0][0] >> 5, direct[0][1] >> 5
    rows = list(direct)
    for index, owner in refs:
        check(index not in table and owner in table, "invalid reference")
        check((owner > index) == last, "wrong representative order")
        value = table[owner]
        total += len(value)
        check(total <= hlod.MAX_INPUT, "expanded region over cap")
        rows.append((rx * 32 + index % 32, rz * 32 + index // 32, value))
    rows.sort(key=lambda r: (r[1], r[0]))
    return key, rows


def reuse_payloads():
    cached = lookup.page_encoder()

    def encode_page(part, codec):
        if codec == "raw":
            return hlod.encode(part, codec)
        # Prediction only changes chunks with an equal-length predecessor.
        if codec.startswith("xor-") and all(len(a[2]) != len(b[2]) for a, b in zip(part, part[1:])):
            codec = codec.removeprefix("xor-")
        return cached(part, codec)

    return encode_page


def encode(key, rows, cap):
    lookup.validate(rows, cap)
    check(type(key) is int and 0 <= key < 2**64, "invalid cache key")
    encoder = reuse_payloads()
    prices = {}

    def pages(part):
        cost, plan = hlod.optimize(part, cap, encode_page=encoder)
        encoded = hlod.frame(key, part, plan, encode_page=encoder)
        check(cost == len(encoded), "page price mismatch")
        at = peak = 0
        for width, _ in plan:
            peak = max(peak, sum(len(r[2]) for r in part[at:at + width]))
            at += width
        return encoded, peak

    best, peak = pages(rows)
    prices["plain"] = dict(bytes=len(best), page_peak=peak, overhead=0)
    selected = "plain"
    count = len(rows) - len({raw for _, _, raw in rows})
    for order_id, order in enumerate(ORDERS):
        if not count:
            break
        if order == "sorted":
            direct, ranks = ranked(rows)
            size, layout, codec, data = min(methods(3, ranks))
        else:
            direct, repeats = partition(rows, order == "last")
            size, layout, codec, data = min(directories(repeats))
        body, peak = pages(direct)
        header = HEADER.pack(b"HLD1", order_id, layout, codec, count, size)
        overhead = HEADER.size + size + CRC.size
        amount = overhead + len(body)
        prices[order] = dict(bytes=amount, page_peak=peak, overhead=overhead,
                             layout=LAYOUTS[layout], level=LEVELS[codec])
        if amount < len(best):
            packed = header + data + body
            best = packed + CRC.pack(zlib.crc32(packed))
            selected = order
    return best, dict(selected=selected, bytes=len(best), repeats=count, prices=prices)


def benchmark(stream, cap):
    key, rows, source = hlod.read_hlod(stream)
    start = time.process_time_ns()
    blob, result = encode(key, rows, cap)
    built = time.process_time_ns()
    check(reopen(blob, cap) == (key, rows), "lossy repeat directory")
    return dict(source, **result, chunks=len(rows), cap=cap, encode_cpu_ns=built - start,
                reopen_cpu_ns=time.process_time_ns() - built)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("region", type=Path, nargs="?", help="read a closed HLOD file")
    parser.add_argument("--page-bytes", type=int, default=256 << 10, help="decoded page cap")
    args = parser.parse_args()
    try:
        with args.region.open("rb") if args.region else io.BytesIO(hlod.synthetic()) as stream:
            result = benchmark(stream, args.page_bytes)
    except (ValueError, OSError, struct.error, zlib.error) as exc:
        parser.error(str(exc))
    print(json.dumps(result, sort_keys=True, indent=2))


if __name__ == "__main__":
    main()
