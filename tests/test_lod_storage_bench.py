import io
import struct
import unittest
from unittest.mock import patch
import zlib

from tools import lod_storage_bench as bench


EMPTY = bytes(768)
WET = (struct.pack("<BiIHiIH", 2, -1001, 0xffffffff, 65535, 1220, 8, 1)
       + struct.pack("<hhIHH", -32768, 32767, 15, 2, 240) + bytes(765))


def record(x, z, data):
    compressor = zlib.compressobj(wbits=-15)
    compressed = compressor.compress(data) + compressor.flush()
    return struct.pack("<iiI", x, z, len(compressed)) + compressed


def all_plans(n):
    if n == 0:
        yield []
    for width in (1, 2, 4):
        if width <= n:
            for tail in all_plans(n - width):
                for codec in bench.CODECS:
                    yield [(width, codec)] + tail


class StorageTests(unittest.TestCase):
    def test_signed_packed_slots_check_key_address_length_and_payload(self):
        old = record(-1, 32, WET)
        v1 = struct.pack("<4sIQ", b"HLOD", 1, 7) + old
        crc = zlib.crc32(struct.pack("<Q", 7) + old)
        descriptor = ((len(old) - 13) << 10) | 31
        v2 = struct.pack("<4sIQiiII", b"HLOD", 2, 7, -1, 1, descriptor, crc) + old[12:]
        key, rows, info = bench.read_hlod(io.BytesIO(v2))
        self.assertEqual(rows, [(-1, 32, WET)])
        self.assertEqual(key, 7)
        self.assertEqual(info["live_hlod_bytes"], len(v1) + 4)
        reports = [bench.benchmark(io.BytesIO(b), 4096) for b in (v1, v2)]
        self.assertEqual(reports[0]["canonical_sha256"], reports[1]["canonical_sha256"])
        for bit in range(8 * len(v2)):
            damaged = bytearray(v2)
            damaged[bit // 8] ^= 1 << (bit % 8)
            with self.subTest(bit=bit), self.assertRaises((ValueError, struct.error, zlib.error)):
                bench.read_hlod(io.BytesIO(damaged))

    def test_live_bytes_signed_order_and_metadata(self):
        header = struct.pack("<4sIQ", b"HLOD", 1, 0xffffffffffffffff)
        live = record(-1, -1, EMPTY) + record(-32, -2, WET)
        source = header + record(-1, -1, WET) + live
        key, rows, info = bench.read_hlod(io.BytesIO(source))
        self.assertEqual(key, 2**64 - 1)
        self.assertEqual(rows, [(-32, -2, WET), (-1, -1, EMPTY)])
        self.assertEqual(info["obsolete_records"], 1)
        self.assertEqual(info["live_hlod_bytes"], 16 + len(live))
        report = bench.benchmark(io.BytesIO(source), 1100)
        self.assertFalse(report["fixed"]["2/raw"]["eligible"])
        self.assertEqual(report["optimum"]["pages"], 2)
        self.assertEqual(report["fixed"]["1/raw"]["bytes"], 22 + 2 * (15 + 6) + 4 + len(WET) + 768)
        self.assertEqual(report["source_bytes"], len(source))
        with self.assertRaisesRegex(ValueError, "cap"):
            bench.optimize(rows, 767)

    def test_every_metadata_bit_flip_fails_before_inflation(self):
        rows = [(0, 0, EMPTY), (1, 0, EMPTY)]
        for plan in ([(2, "deflate6")], [(1, "deflate6")] * 2):
            original = bench.frame(0x42, rows, plan)
            end = 22 + len(plan) * 15 + 12 + 4
            self.assertEqual(original[:4], b"HLP2")
            self.assertEqual(bench.reopen(original, 4096), (0x42, rows))
            with patch.object(bench, "inflate", side_effect=AssertionError("unverified metadata")):
                for bit in range(end * 8):
                    changed = bytearray(original)
                    changed[bit // 8] ^= 1 << (bit % 8)
                    with self.subTest(pages=len(plan), bit=bit), self.assertRaises(ValueError):
                        bench.reopen(changed, 4096)

    def test_duplicate_and_descending_slots_fail_even_with_correct_crc(self):
        rows = [(0, 0, EMPTY), (1, 0, EMPTY)]
        for plan in ([(2, "deflate6")], [(1, "deflate6")] * 2):
            for a, b in ((0, 0), (1, 0)):
                with self.assertRaisesRegex(ValueError, "strictly increase"):
                    bench.frame(1, [(a, 0, EMPTY), (b, 0, EMPTY)], plan)
                changed = bytearray(bench.frame(1, rows, plan))
                changed[37] = a
                changed[43 if len(plan) == 1 else 58] = b
                crc_at = 22 + len(plan) * 15 + 12
                struct.pack_into("<I", changed, crc_at, zlib.crc32(changed[:crc_at]))
                with self.assertRaisesRegex(ValueError, "strictly increase"):
                    bench.reopen(changed, 4096)
        with self.assertRaisesRegex(ValueError, "mixed regions"):
            bench.frame(1, [(0, 0, EMPTY), (33, 0, EMPTY)], [(2, "raw")])

    def test_decode_budget_survives_valid_metadata_crc(self):
        rows = [(0, 0, EMPTY), (1, 0, EMPTY)]
        source = bytearray(bench.frame(1, rows, [(2, "deflate6")]))
        # Shrinking a declared size must stop DEFLATE at the smaller limit.
        struct.pack_into("<I", source, 39, 1)
        struct.pack_into("<I", source, 49, zlib.crc32(source[:49]))
        with self.assertRaisesRegex(ValueError, "oversized DEFLATE"):
            bench.reopen(source, 4096)
        # Oversized lengths are rejected before asking the codec to allocate.
        struct.pack_into("<I", source, 39, 0xffffffff)
        struct.pack_into("<I", source, 49, zlib.crc32(source[:49]))
        with patch.object(bench, "inflate", side_effect=AssertionError("unchecked length")):
            with self.assertRaisesRegex(ValueError, "chunk size"):
                bench.reopen(source, 2**40)
        two_pages = bench.frame(1, rows, [(1, "deflate6")] * 2)
        with patch.object(bench, "MAX_INPUT", 1100), self.assertRaisesRegex(ValueError, "region over cap"):
            bench.reopen(two_pages, 4096)
        with self.assertRaisesRegex(ValueError, "inflate limit"):
            bench.inflate(bench.deflate(EMPTY), -1)

    def test_dynamic_program_matches_every_serialized_partition_on_four_chunks(self):
        rows = [(i, 0, data) for i, data in enumerate([WET, WET, EMPTY, EMPTY])]
        sizes = []
        for plan in all_plans(4):
            file = bench.frame(7, rows, plan)
            self.assertEqual(bench.reopen(file, 4096), (7, rows))
            sizes.append(len(file))
        self.assertEqual(len(sizes), 5**4 + 3 * 5**3 + 5**2 + 5)
        cost, plan = bench.optimize(rows, 4096)
        self.assertEqual(cost, min(sizes))
        self.assertEqual(len(bench.frame(7, rows, plan)), cost)

    def test_corruption_trailing_bytes_and_cross_region_inputs_fail(self):
        header = struct.pack("<4sIQ", b"HLOD", 1, 3)
        good = record(0, 0, EMPTY)
        for broken in (good[:-1], good + b"x", good + record(32, 1, EMPTY), record(0, 0, b""),
                       record(0, 0, EMPTY + b"x"), record(0, 0, b"\3" + EMPTY[1:]),
                       record(0, 0, b"\0\1\0" + bytes(12) + bytes(765))):
            with self.assertRaises((ValueError, struct.error)):
                bench.read_hlod(io.BytesIO(header + broken))
        file = bench.frame(3, [(0, 0, EMPTY)], [(1, "raw")])
        for damaged in (file[:-1], file + b"x", file[:-1] + b"1"):
            with self.assertRaises(ValueError):
                bench.reopen(damaged, 4096)

    def test_fixture_mixed_columns_and_non_power_of_two_tail(self):
        key, rows, _ = bench.read_hlod(io.BytesIO(bench.synthetic()))
        self.assertEqual(len(rows), 64)
        sample = [rows[i] for i in (0, 8, 16, 32, 48, 63)]
        for codec in bench.CODECS:
            file = bench.frame(key, sample, [(4, codec), (2, codec)])
            self.assertEqual(bench.reopen(file, 30000), (key, sample))


if __name__ == "__main__":
    unittest.main()
