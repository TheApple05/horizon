"""Lossless field and column splits on complete HLOD v1 values."""

import io
import random
import struct
import unittest

from tools import lod_column_bench as c
from tools import lod_storage_bench as baseline


def dense(n=29):
    # More than 8/32 KiB before compression. Span lights and state IDs are
    # deliberately wider than the subsets seen in many generated chunks.
    body = bytearray()
    for column in range(256):
        body.extend(struct.pack("<BiIHiIH", 2, 319, 0xFFFFFFFF, 65535, 320, 2, n))
        for i in range(n):
            low = -64 + i * 11 + column % 3
            body.extend(
                struct.pack(
                    "<hhIHH", low, low + 2, 0xFFFF0000 + i, column % 3, (column << 8) | ((i * 7) & 255)
                )
            )
    return bytes(body)


class ColumnCodec(unittest.TestCase):
    def test_whole_chunk_cannot_fit_but_columns_reopen(self):
        data = dense()
        rows = [(-33, 32, data), (-33, 34, data)]
        for cap in (8192, 32768, 131072):
            if cap < len(data):
                with self.assertRaisesRegex(ValueError, "below a single chunk"):
                    baseline.optimize(rows, cap)
            blob = c.serialize(77, rows, cap)
            for seed in (0, 17):
                key, reopened, info = c.reopen(blob, cap, seed)
                self.assertEqual((key, reopened), (77, rows))
                self.assertLessEqual(info["largest_page"], cap)
                self.assertGreater(info["pages"], 1)
                self.assertEqual(sum(info["codecs"].values()), info["pages"])
            with self.assertRaisesRegex(ValueError, "bad page"):
                c.reopen(blob, info["largest_page"] - 1)

    def test_uneven_spans_negative_gaps_all_light_bits_and_nonmonotonic_heights(self):
        rng = random.Random(12)
        page = list(c.columns(dense(3)))[:3]
        page.extend([b"\0\0\0"] * 2)
        for _ in range(28):
            n = rng.randrange(3, 16)
            column = bytearray(struct.pack("<BH", 0, n))
            for _ in range(n):
                low, high = sorted(rng.sample(range(-32768, 32768), 2))
                column.extend(
                    struct.pack("<hhIHH", low, high, rng.getrandbits(2), 65535, rng.getrandbits(16))
                )
            page.append(bytes(column))
        raw = b"".join(page)
        for mode in range(2, 5):
            encoded = c.transform(page, mode)
            self.assertIsNotNone(encoded)
            self.assertEqual(c.unpack(c.deflate(encoded), mode, len(page), len(raw)), raw)

    def test_surface_predictor_extremes_and_untrusted_counts(self):
        first = struct.pack("<BHhhIHH", 0, 1, -32768, 32767, 0xFFFFFFFF, 123, 0xFEFF)
        second = struct.pack("<BiIHHhhIHH", 1, -100, 0xABCD1234, 19, 1, -7, 0, 0xABCD1234, 1, 0)
        page = [first, second, bytes(3)] + list(c.columns(dense(29)))[:4]
        transformed = c.surface_planes(page)
        raw = b"".join(page)
        self.assertEqual(len(transformed), len(raw))
        self.assertEqual(c.restore_surface(transformed, len(page)), raw)
        for pos in (0, len(page), 2 * len(page)):
            changed = bytearray(transformed)
            changed[pos] = 255
            with self.assertRaises(ValueError):
                c.restore_surface(changed, len(page))
        for bad in (transformed[:-1], transformed + b"x", b""):
            with self.assertRaises(ValueError):
                c.restore_surface(bad, len(page))

    def test_separate_format_cannot_contaminate_five_codec_proofs(self):
        key, rows, _ = c.read_hlod(io.BytesIO(c.synthetic()))
        cap = 32768
        original = c.serialize(key, rows, cap)
        challenger = c.serialize(key, rows, cap, predictor=True)
        self.assertLess(len(challenger), len(original))
        for seed in (0, 1234, 79141):
            other, recovered, report = c.reopen(challenger, cap, seed, predictor=True)
            self.assertEqual((other, recovered), (key, rows))
            self.assertGreater(report["codecs"]["surface-xor"], 0)
        with self.assertRaisesRegex(ValueError, "bad header"):
            c.reopen(challenger, cap)
        with self.assertRaisesRegex(ValueError, "bad header"):
            c.reopen(original, cap, predictor=True)
        # Re-label the extended file and recompute its metadata CRC. HLC1
        # must still reject the undeclared predictor at a page boundary.
        bad = bytearray(challenger)
        bad[:4] = b"HLC1"
        offset = report["metadata_bytes"] - c.CRC.size
        c.CRC.pack_into(bad, offset, c.zlib.crc32(bad[:offset]))
        with self.assertRaisesRegex(ValueError, "bad page"):
            c.reopen(bad, cap)

    def test_material_table_falls_back_without_truncation(self):
        data = b"".join(struct.pack("<BHhhIHH", 0, 1, -1, 0, i, 0, 15) for i in range(256))
        page = list(c.columns(data))
        self.assertIsNone(c.transform(page, 4))
        rows = [(0, 0, data)]
        self.assertEqual(c.reopen(c.serialize(0, rows, 8192), 8192)[1], rows)

    def test_metadata_payload_and_extent_corruption(self):
        blob = c.serialize(17, [(0, 0, bytes(768))], 8192)
        for j in range(len(blob)):
            broken = bytearray(blob)
            broken[j] ^= 1
            # Unused DEFLATE padding may change without changing output.
            try:
                _, rows, _ = c.reopen(broken, 8192)
            except (ValueError, c.zlib.error):
                continue
            self.assertGreaterEqual(j, c.HEADER.size + c.SLOT.size + c.PAGE.size + c.CRC.size)
            self.assertEqual(rows, [(0, 0, bytes(768))])
        for corrupt in (blob[:-1], blob + b"\0", b""):
            with self.assertRaises(ValueError):
                c.reopen(corrupt, 8192)
        with self.assertRaisesRegex(ValueError, "column 0"):
            c.serialize(17, [(0, 0, dense())], 128)

    def test_fixture_and_hlp2_hash_the_same_coordinates_and_values(self):
        stream = baseline.synthetic()
        a = c.benchmark(io.BytesIO(stream), 8192)
        b = baseline.benchmark(io.BytesIO(stream), 8192)
        self.assertEqual(a["canonical_sha256"], b["canonical_sha256"])
        self.assertEqual(a["source_bytes"], b["source_bytes"])
        self.assertLessEqual(a["largest_page"], 8192)
