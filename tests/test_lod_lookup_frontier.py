"""Independent enumeration and mutations for the HLP2 lookup comparison."""
import copy
import io
import struct
import unittest
import zlib

from tools import lod_lookup_frontier as lookup
from tools import lod_storage_bench as hlod


def chunk(n):
    return struct.pack("<BiIHH", 1, n, n + 4, n % 3, 0) + bytes(765)


def exhaustive(rows, limit):
    """Price every width and codec independently, without either optimizer."""
    sizes = {}

    def visit(at, cost, peak):
        if at == len(rows):
            sizes[peak] = min(cost, sizes.get(peak, cost))
            return
        for width in (1, 2, 4):
            if at + width > len(rows):
                break
            pieces = [r[2] for r in rows[at:at + width]]
            raw = b"".join(pieces)
            if len(raw) > limit:
                break
            delta = [pieces[0]]
            for a, b in zip(pieces, pieces[1:]):
                delta.append(bytes(x ^ y for x, y in zip(a, b)) if len(a) == len(b) else b)
            lengths = [len(raw)]
            for source in (raw, b"".join(delta)):
                for level in (6, 9):
                    encoder = zlib.compressobj(level, wbits=-15)
                    lengths.append(len(encoder.compress(source)) + len(encoder.flush()))
            for length in lengths:
                visit(at + width, cost + 15 + 6 * width + length, max(peak, len(raw)))

    visit(0, 26, 0)
    best = float("inf")
    curve = []
    for peak, size in sorted(sizes.items()):
        if size < best:
            best = size
            curve.append((peak, size))
    return curve


class Frontier(unittest.TestCase):
    def test_all_small_partitions_and_codecs(self):
        for values in ([bytes(768)] * 4, [chunk(3), chunk(4), bytes(768), chunk(3)],
                       [chunk(6)], [chunk(2), bytes(768), bytes(768)]):
            rows = [(-32 + 3 * i, 32, data) for i, data in enumerate(values)]
            for cap in sorted({max(map(len, values)), 1555, 1556, sum(map(len, values))}):
                with self.subTest(n=len(rows), cap=cap):
                    report = lookup.frontier(17, rows, cap)
                    self.assertEqual([(p["max_decoded_page"], p["bytes"]) for p in report],
                                     exhaustive(rows, cap))
                    lookup.verify(17, rows, cap, report)

    def test_missing_interior_point_does_not_certify(self):
        rows = [(i, -1, bytes(768)) for i in range(8)]
        good = lookup.frontier(9, rows, 8192)
        self.assertGreaterEqual(len(good), 3)
        lookup.verify(9, rows, 8192, good)
        for bad in ([], good[1:], good[:-1], good[:1] + good[2:], good[::-1], good + good[-1:]):
            with self.assertRaises(ValueError):
                lookup.verify(9, rows, 8192, bad)
        for key in ("bytes", "max_decoded_page", "max_payload", "directory_bytes", "lookup_total"):
            for delta in (-1, 1):
                bad = copy.deepcopy(good)
                bad[1][key] += delta
                with self.subTest(key=key, delta=delta), self.assertRaises(ValueError):
                    lookup.verify(9, rows, 8192, bad)
        bad = copy.deepcopy(good)
        bad[1]["plan"] = bad[0]["plan"]
        with self.assertRaises(ValueError):
            lookup.verify(9, rows, 8192, bad)

    def test_witnesses_match_the_existing_optimizer_at_each_transition(self):
        key, rows, _ = hlod.read_hlod(io.BytesIO(hlod.synthetic()))
        rows = rows[6:16]
        report = lookup.frontier(key, rows, 64 << 10)
        self.assertGreater(len(report), 1)
        for point in report:
            peak = point["max_decoded_page"]
            self.assertEqual(hlod.optimize(rows, peak)[0], point["bytes"])
            if peak > max(len(r[2]) for r in rows):
                self.assertGreater(hlod.optimize(rows, peak - 1)[0], point["bytes"])
            self.assertEqual(hlod.reopen(hlod.frame(key, rows, point["plan"]), peak), (key, rows))

    def test_rejects_out_of_scope_regions_and_limits(self):
        row = (0, 0, bytes(768))
        for rows, limit in (([], 800), ([row], 767), ([row], 1 << 27),
                            ([row, row], 2048), ([row, (32, 0, row[2])], 2048),
                            ([(0, 0, bytes(767))], 2048)):
            with self.assertRaises(ValueError):
                lookup.frontier(1, rows, limit)

    def test_large_width_can_follow_an_evicted_prefix(self):
        # The winning plan can need several 64-wide pages and a tail.
        rows = [(i % 32 - 32, i // 32 - 32, bytes(768)) for i in range(129)]
        report = lookup.frontier(0, rows, 64 * 768)
        lookup.verify(0, rows, 64 * 768, report)
        self.assertIn(64, [w for w, _ in report[-1]["plan"]])
        for item in report:
            self.assertEqual(sum(w for w, _ in item["plan"]), 129)
            self.assertEqual(hlod.optimize(rows, item["max_decoded_page"])[0], item["bytes"])

    def test_payload_reuse_depends_on_every_byte_and_boundary(self):
        from unittest.mock import patch
        raw, changed = chunk(9), chunk(8)

        def page(*data):
            return [(i, 0, value) for i, value in enumerate(data)]

        first = page(raw, changed)
        # The concatenations match. XOR must still see the original boundaries.
        second = page(raw + changed[:10], changed[10:])
        self.assertEqual(b"".join(x[2] for x in first), b"".join(x[2] for x in second))
        self.assertNotEqual(hlod.encode(first, "xor-deflate6"), hlod.encode(second, "xor-deflate6"))
        encode = lookup.page_encoder()
        with patch.object(hlod, "encode", wraps=hlod.encode) as called:
            encode(first, "xor-deflate6")
            encode(list(first), "xor-deflate6")
            self.assertEqual(called.call_count, 1)
            encode(second, "xor-deflate6")
            encode(first, "xor-deflate9")
            encode(page(raw, changed[:-1] + b"\x01"), "xor-deflate6")
            self.assertEqual(called.call_count, 4)
        with patch.object(hlod, "encode", wraps=hlod.encode) as called:
            encode = lookup.page_encoder(len(raw))
            for data in (raw, raw, changed, raw):
                encode(page(data), "raw")
            self.assertEqual(called.call_count, 3)
        for limit in (0, 767, 768, 1556):
            encode = lookup.page_encoder(limit)
            for rows in (first, second, first):
                for codec in hlod.CODECS:
                    self.assertEqual(encode(rows, codec), hlod.encode(rows, codec))

    def test_reused_pages_still_check_coordinates_and_framing(self):
        import json
        raw = bytes(768)
        encode = lookup.page_encoder()
        for key, x in ((0, -1), (0, 0), (42, 0)):
            rows = [(x, -2, raw)]
            plan = [[1, "deflate9"]]
            self.assertEqual(hlod.frame(key, rows, plan, encode_page=encode),
                             hlod.frame(key, rows, plan))
        report = json.loads(json.dumps(lookup.frontier(key, rows, 768)))
        lookup.verify(key, rows, 768, report)
        for badkey, location in ((1, x), (key, x + 1)):
            with self.assertRaises(ValueError):
                lookup.verify(badkey, [(location, -2, raw)], 768, report)
        with self.assertRaises(ValueError):
            lookup.describe(key, rows, plan, 768, lambda *_: b"bad")
