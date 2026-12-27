import io
import struct
import unittest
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
        self.assertEqual(report["fixed"]["1/raw"]["bytes"], 22 + 2 * (15 + 6) + len(WET) + 768)
        self.assertEqual(report["source_bytes"], len(source))
        with self.assertRaisesRegex(ValueError, "cap"):
            bench.optimize(rows, 767)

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
