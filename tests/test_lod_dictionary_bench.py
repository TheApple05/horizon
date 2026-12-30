"""Price tiny layouts independently. Exercise valid and damaged complete files."""
import io
import struct
import unittest
from functools import lru_cache
from unittest import mock
import zlib

from tools import lod_dictionary_bench as directory
from tools import lod_storage_bench as hlod


def chunk(n):
    return struct.pack("<BiIHH", 1, n, n + 1, n % 2, 0) + bytes(765)


def zipped(data, level):
    writer = zlib.compressobj(level, wbits=-15)
    return writer.compress(data) + writer.flush()


def minimum(data, cap):
    """Independent suffix recurrence for the HLP2 body."""
    @lru_cache(None)
    def suffix(i):
        if i == len(data):
            return 0
        best = []
        for width in (1, 2, 4, 8, 16, 32, 64):
            if i + width > len(data):
                break
            pieces = data[i:i+width]
            raw = b"".join(pieces)
            if len(raw) > cap:
                break
            diff = bytearray(pieces[0])
            for a, b in zip(pieces, pieces[1:]):
                diff.extend(bytes(x ^ y for x, y in zip(a, b)) if len(a) == len(b) else b)
            prices = [len(raw)] + [len(zipped(s, level)) for s in (raw, diff) for level in (6, 9)]
            best.append(15 + 6 * width + min(prices) + suffix(i + width))
        return min(best)
    return 26 + suffix(0)


def compare(rows, cap):
    cells = {(z % 32) * 32 + x % 32: raw for x, z, raw in rows}
    costs = [minimum(list(cells.values()), cap)]
    for pick in (min, max):
        first = {i: pick(j for j, value in cells.items() if value == raw)
                 for i, raw in cells.items()}
        entries = [cells[i] for i, j in first.items() if i == j]
        aliases = [(i, j) for i, j in first.items() if i != j]
        if not aliases:
            break
        exact = b"".join(struct.pack("<HH", i, j) for i, j in aliases)
        prior = [-1] + [i for i, _ in aliases]
        deltas = b"".join(struct.pack("<HH", i - p, abs(j - i)) for (i, j), p in zip(aliases, prior))
        by_slot = dict(aliases)
        dense = b"".join(struct.pack("<H", by_slot.get(i, -1) + 1) for i in range(1024))
        alternatives = [exact, deltas, dense]
        if max(abs(i - j) for i, j in aliases) < 256:
            nearby = bytes(abs(i - by_slot.get(i, i)) for i in range(1024))
            alternatives.append(nearby.rstrip(bytes(1)))
        for data in alternatives:
            size = min(len(data), len(zipped(data, 6)), len(zipped(data, 9)))
            costs.append(15 + size + minimum(entries, cap))
    values = sorted(set(cells.values()))
    if len(values) < len(cells):
        width = len(values).bit_length()
        data = bytearray(128 * width)
        for address, raw in cells.items():
            code = values.index(raw) + 1
            for bit in range(width):
                if code & (1 << bit):
                    offset = address * width + bit
                    data[offset // 8] |= 1 << (offset % 8)
        data = data.rstrip(bytes(1))
        size = min(len(data), len(zipped(data, 6)), len(zipped(data, 9)))
        costs.append(15 + size + minimum(values, cap))
    return min(costs)


def wrap(body, data, last=0, layout=0, codec=0, count=1):
    header = struct.pack("<4sBBBHH", b"HLD1", last, layout, codec, count, len(data))
    stream = header + data + body
    return stream + struct.pack("<I", zlib.crc32(stream))


class DictionaryTests(unittest.TestCase):
    def test_minimum_and_full_reopen(self):
        for keys in ("0", "012345", "001200111", "00102010201", "012020012011"):
            rows = [(-64 + 2*i, 31, chunk(int(ch))) for i, ch in enumerate(keys)]
            for cap in (800, 1600, 3200):
                with self.subTest(keys=keys, cap=cap):
                    frame, result = directory.encode(123, rows, cap)
                    self.assertEqual(len(frame), compare(rows, cap))
                    self.assertEqual(result["bytes"], len(frame))
                    self.assertEqual(directory.reopen(frame, cap), (123, rows))
                    self.assertLessEqual(len(frame), result["prices"]["plain"]["bytes"])
                    for price in result["prices"].values():
                        self.assertLessEqual(price["page_peak"], cap)

    def test_every_directory_and_order(self):
        rows = [(-(2**31) + i % 32, 2**31 - 32 + i // 32, chunk(i % 3)) for i in range(1024)]
        for order in (0, 1):
            direct, refs = directory.partition(rows, order)
            body = hlod.frame(17, direct, [(1, "raw")] * 3)
            seen = set()
            for _, layout, codec, data in directory.directories(refs):
                frame = wrap(body, data, order, layout, codec, len(refs))
                self.assertEqual(directory.reopen(frame, 900), (17, rows))
                seen.add((layout, codec))
            self.assertEqual(len(seen), 9)
        frame, result = directory.encode(17, rows, 900)
        self.assertEqual(result["repeats"], 1021)
        self.assertEqual(frame[:4], b"HLD1")
        self.assertLess(len(frame), result["prices"]["plain"]["bytes"] // 10)
        self.assertEqual(directory.reopen(frame, 900), (17, rows))

    def test_no_duplicates_and_last_write(self):
        data = bytearray(hlod.SOURCE.pack(b"HLOD", 1, 6))
        for x, n in ((0, 1), (3, 1), (0, 2)):
            packed = zipped(chunk(n), 6)
            data.extend(hlod.RECORD.pack(x, -1, len(packed)))
            data.extend(packed)
        result = directory.benchmark(io.BytesIO(data), 800)
        self.assertEqual(result["selected"], "plain")
        self.assertEqual(result["chunks"], 2)
        self.assertEqual(result["obsolete_records"], 1)
        self.assertEqual(result["repeats"], 0)

    def test_bad_references_even_with_recomputed_checksums(self):
        body = hlod.frame(1, [(1, 0, chunk(0))], [(1, "raw")])
        two = hlod.frame(1, [(1, 0, chunk(0)), (2, 0, chunk(0))], [(2, "raw")])
        one = struct.pack("<HH", 2, 1)
        good = wrap(body, one)
        broken = [good[:n] for n in (0, 3, 11, 15, 33, len(good)-1)]
        for at in (0, 4, 7, 10, 12, 22, -1):
            data = bytearray(good)
            data[at] ^= 1
            broken.append(bytes(data))
        for i, owner in ((0, 1), (1, 1), (2, 3), (1024, 1), (3, 2)):
            broken.append(wrap(body, struct.pack("<HH", i, owner)))
        for i, owner in ((2, 1), (3, 2), (4, 5)):
            broken.append(wrap(body, one + struct.pack("<HH", i, owner), count=2))
        broken.extend([
            wrap(body, one, last=1), wrap(body, one, last=2), wrap(body, one, count=2),
            wrap(body, one, layout=3), wrap(body, one, codec=3), wrap(body, one, count=0),
            wrap(two, struct.pack("<HH", 3, 1)), wrap(body, bytes(2048), layout=2),
            wrap(body, zipped(one + b"x", 6), codec=1),
            wrap(body, zipped(one, 6) + b"x", codec=1),
            wrap(good, one), wrap(body + b"x", one),
        ])
        for i, blob in enumerate(broken):
            with self.subTest(i=i), self.assertRaises((ValueError, zlib.error)):
                directory.reopen(blob, 1600)
        self.assertEqual(len(directory.reopen(good, 800)[1]), 2)
        with self.assertRaises(ValueError):
            directory.reopen(good, 767)
        with mock.patch.object(hlod, "MAX_INPUT", 900), self.assertRaisesRegex(ValueError, "expanded"):
            directory.reopen(good, 800)

    def test_nearby_range_uses_the_full_byte(self):
        for side, owner, index in [(0, 512, 767), (1, 767, 512)]:
            direct = [(owner % 32, owner // 32, chunk(2))]
            body = hlod.frame(9, direct, [(1, "raw")])
            methods = list(directory.directories([(index, owner)]))
            self.assertEqual(len(methods), 12)
            for _, layout, codec, data in methods:
                entries = directory.reopen(wrap(body, data, side, layout, codec), 800)[1]
                self.assertEqual(entries, [(0, 16, chunk(2)), (31, 23, chunk(2))])
            for raw in (bytes(index) + b"\xff\0", bytes(1025), bytes(index) + b"\xfe"):
                with self.assertRaises(ValueError):
                    directory.reopen(wrap(body, raw, side, 4), 800)
        self.assertEqual(len(list(directory.directories([(300, 44)]))), 9)

    def test_sparse_ranks_across_byte_boundaries(self):
        for n in (1, 3, 16, 255, 256, 511, 512):
            raw = [chunk(i) for i in range(n)]
            rows = [(-32 + i % 32, 2**31 - 32 + i // 32, raw[(n-i-1) % n])
                    for i in [*range(n), 900, 1023]]
            direct, data = directory.ranked(rows)
            self.assertEqual([r[2] for r in direct], sorted(raw))
            body = hlod.frame(33, direct, [(1, "raw")] * n)
            for _, layout, codec, stored in directory.methods(3, data):
                with self.subTest(n=n, codec=codec):
                    blob = wrap(body, stored, 2, layout, codec, 2)
                    self.assertEqual(directory.reopen(blob, 1024), (33, rows))

    def test_invalid_ranks_even_with_recomputed_checksums(self):
        a, b = (0, 0, chunk(1)), (1, 0, chunk(2))
        body = hlod.frame(7, [a, b], [(2, "raw")])
        # Three addresses with ranks 1, 2, 1. Zero denotes an absent address.
        good = bytes([1 + (2 << 2) + (1 << 4)])
        self.assertEqual(len(directory.reopen(wrap(body, good, 2, 3), 1600)[1]), 3)
        for raw in (bytes([31]), bytes([21]), bytes([9]), good + b"\0", good + bytes(255) + b"\1"):
            with self.subTest(raw=raw[:4]), self.assertRaises(ValueError):
                directory.reopen(wrap(body, raw, 2, 3), 1600)
        for group in ([a, (2, 0, b[2])], [(0, 0, b[2]), (1, 0, a[2])], [a, (1, 0, a[2])]):
            with self.assertRaises(ValueError):
                directory.reopen(wrap(hlod.frame(7, group, [(2, "raw")]), good, 2, 3), 1600)
        with mock.patch.object(hlod, "MAX_INPUT", 1800), self.assertRaisesRegex(ValueError, "expanded"):
            directory.reopen(wrap(body, good, 2, 3), 1600)

    def test_skipping_identity_predictions_keeps_each_encoded_byte(self):
        encode = directory.reuse_payloads()
        for sizes in ((4,), (1, 2, 1, 2), (1, 2, 2, 3), (7, 7, 7, 7)):
            rows = [(i, 0, bytes([i + 1]) * n) for i, n in enumerate(sizes)]
            for codec in reversed(hlod.CODECS):
                self.assertEqual(encode(rows, codec), hlod.encode(rows, codec))

    def test_invalid_sources(self):
        a = (-1, -1, chunk(0))
        for rows in ([], [a, a], [a, (0, -1, chunk(1))], [(-1, -1, chunk(1)[:-1])]):
            with self.subTest(count=len(rows)), self.assertRaises(ValueError):
                directory.encode(1, rows, 800)
        for cap in (False, 0, hlod.MAX_INPUT + 1):
            with self.assertRaises(ValueError):
                directory.encode(1, [a], cap)
