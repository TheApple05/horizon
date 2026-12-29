"""Price the complete HLP2 file-size versus worst decoded page frontier.

Run python3 -B -m tools.lod_lookup_frontier [region.hlod] --page-bytes 262144.
One cold lookup starts with a resident directory and decodes one entire page.
"""
import argparse
from array import array
from collections import OrderedDict, deque
from functools import lru_cache
import hashlib
import io
import json
from pathlib import Path
import struct
import sys
import zlib

from . import lod_storage_bench as hlod
from .lod_storage_bench import check


def validate(rows, cap):
    check(type(cap) is int and 0 < cap <= hlod.MAX_INPUT, "invalid page cap")
    check(0 < len(rows) <= 1024, "expected one nonempty region")
    check(sum(len(c) for _, _, c in rows) <= hlod.MAX_INPUT, "region too large")
    rx, rz = rows[0][0] >> 5, rows[0][1] >> 5
    previous = -1
    for x, z, raw in rows:
        check((x >> 5, z >> 5) == (rx, rz), "mixed regions")
        slot = (z & 31) * 32 + (x & 31)
        hlod.check_entry(previous, slot, len(raw))
        previous = slot
        check(len(raw) <= cap, "cap below a single chunk")
        hlod.validate(raw)


def page_encoder(budget=8 << 20):
    """Share encoded payloads across adjacent witnesses of this one region.

    Keys hold references to the original immutable chunk bytes. No cached
    offset, CRC or decoder result is trusted by a second witness.
    """
    retained = OrderedDict()
    used = 0

    def encode(part, codec):
        nonlocal used
        key = (codec, tuple(c for _, _, c in part))
        if key in retained:
            retained.move_to_end(key)
            return retained[key]
        data = hlod.encode(part, codec)
        if len(data) <= budget:
            while used + len(data) > budget or len(retained) >= 4096:
                used -= len(retained.popitem(last=False)[1])
            retained[key] = data
            used += len(data)
        return data

    return encode


def describe(key, rows, plan, peak, encoder):
    blob = hlod.frame(key, rows, plan, encode_page=encoder)
    check(hlod.reopen(blob, peak) == (key, rows), "lossy or oversized lookup plan")
    # Read lengths and offsets back from the framed directory. Charge the
    # whole page once for each possible independently requested chunk.
    cursor = 22
    stored = []
    sizes = []
    total = 0
    for width, _ in plan:
        _, count, offset, length, _ = struct.unpack_from("<BHIII", blob, cursor)
        check(count == width, "page width mismatch")
        if not stored:
            directory = offset
        cursor += 15
        size = sum(struct.unpack_from("<HI", blob, cursor + 6 * i)[1] for i in range(count))
        cursor += 6 * count
        sizes.append(size)
        stored.append(length)
        total += count * size
    check(max(sizes) == peak, "unattained page bound")
    check(cursor + 4 == directory and directory + sum(stored) == len(blob), "framing cost mismatch")
    return dict(max_decoded_page=peak, bytes=len(blob), max_payload=max(stored),
                directory_bytes=directory, lookup_total=total, sha256=hashlib.sha256(blob).hexdigest(),
                plan=plan)


def frontier(key, rows, cap):
    """Keep every undominated (peak, bytes) prefix and one witness per pair."""
    validate(rows, cap)

    @lru_cache(maxsize=128)
    def price(parts):
        page = [(0, 0, c) for c in parts]
        return min((len(hlod.encode(page, name)), name) for name in hlod.CODECS)

    # A later suffix adds the same cost and takes max with the same peak.
    # A dominated prefix can therefore never strictly improve that suffix.
    # Only the last 64 prefixes can start the next page. Save one parent
    # index and a choice byte per surviving state for reconstruction.
    choices = [(w, c) for w in hlod.WIDTHS for c in hlod.CODECS]
    indices = {edge: i for i, edge in enumerate(choices)}
    parents = array("I", [0])
    selected = bytearray([0])
    prefixes = deque([{0: (hlod.metadata_size(0, 0), 0)}], maxlen=max(hlod.WIDTHS))
    for end in range(1, len(rows) + 1):
        candidates = {}
        for width in hlod.WIDTHS:
            if width > end:
                break
            parts = tuple(c for _, _, c in rows[end - width:end])
            size = sum(map(len, parts))
            if size > cap:
                break
            payload, codec = price(parts)
            cost = hlod.PAGE.size + width * hlod.ENTRY.size + payload
            choice = indices[width, codec]
            for prior, (prefix, node) in prefixes[-width].items():
                peak = max(prior, size)
                if peak not in candidates or candidates[peak][0] > prefix + cost:
                    candidates[peak] = prefix + cost, node, choice
        best = float("inf")
        kept = {}
        for peak in sorted(candidates):
            cost, parent, choice = candidates[peak]
            if cost < best:
                best = cost
                kept[peak] = cost, len(parents)
                parents.append(parent)
                selected.append(choice)
        prefixes.append(kept)
    report = []
    encoder = page_encoder()
    for limit, (cost, node) in prefixes[-1].items():
        plan = []
        while node:
            plan.append(choices[selected[node]])
            node = parents[node]
        point = describe(key, rows, plan[::-1], limit, encoder)
        check(point["bytes"] == cost, "unattained byte bound")
        report.append(point)
    return report


def suffix_bounds(rows, cap):
    """Reprice legal edges independently, then tighten the cap by one byte."""
    @lru_cache(maxsize=128)
    def independent(parts):
        delta = bytearray()
        previous = b""
        for raw in parts:
            if len(previous) == len(raw):
                delta.extend(a ^ b for a, b in zip(raw, previous))
            else:
                delta.extend(raw)
            previous = raw
        lengths = [len(delta)]
        for data in (delta, b"".join(parts)):
            for level in (6, 9):
                codec = zlib.compressobj(level, wbits=-15)
                lengths.append(len(codec.compress(data)) + len(codec.flush()))
        return 15 + 6 * len(parts) + min(lengths)

    edges = []
    for start in range(len(rows)):
        choices = []
        for width in (1, 2, 4, 8, 16, 32, 64):
            end = start + width
            if end > len(rows):
                break
            parts = tuple(row[2] for row in rows[start:end])
            size = sum(map(len, parts))
            if size > cap:
                break
            choices.append((size, independent(parts), end))
        edges.append(choices)

    largest = max(len(row[2]) for row in rows)
    result = []
    while cap >= largest:
        # With equal byte cost prefer the smaller worst page. The next
        # possible improvement must fit below that attained peak.
        prices = {len(rows): (26, 0)}
        for start in reversed(range(len(rows))):
            prices[start] = min((cost + prices[end][0], max(size, prices[end][1]))
                                for size, cost, end in edges[start] if size <= cap)
        length, peak = prices[0]
        result.append((peak, length))
        cap = peak - 1
    return result[::-1]


def verify(key, rows, cap, report):
    validate(rows, cap)
    bounds = suffix_bounds(rows, cap)
    encoder = page_encoder()
    check(len(report) == len(bounds), "incomplete lookup frontier")
    for point, (peak, length) in zip(report, bounds):
        check((point["max_decoded_page"], point["bytes"]) == (peak, length), "wrong lookup bound")
        check(all(type(w) is int for w, _ in point["plan"]), "invalid width")
        actual = describe(key, rows, point["plan"], peak, encoder)
        check(json.dumps(point, sort_keys=True) == json.dumps(actual, sort_keys=True), "wrong lookup witness")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("region", nargs="?", type=Path)
    parser.add_argument("--page-bytes", type=int, default=262144)
    args = parser.parse_args()
    try:
        with args.region.open("rb") if args.region else io.BytesIO(hlod.synthetic()) as stream:
            key, rows, info = hlod.read_hlod(stream)
        report = frontier(key, rows, args.page_bytes)
        verify(key, rows, args.page_bytes, report)
    except (ValueError, OSError, struct.error, zlib.error) as exc:
        parser.error(str(exc))
    result = dict(info, chunks=len(rows), cap=args.page_bytes, zlib=zlib.ZLIB_RUNTIME_VERSION,
                  frontier=report)
    json.dump(result, sys.stdout, indent=2)
    print()


if __name__ == "__main__":
    main()
