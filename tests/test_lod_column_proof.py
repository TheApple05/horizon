"""Challenge the finite HLC1 optimization with an independent tiny exhaustive oracle."""
import copy
import io
import itertools
import json
import unittest
from unittest.mock import patch

from tools import lod_column_bench as codec, lod_column_proof as proof


class Minimum(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.certificate = proof.search(8192, 64, 32)

    def test_all_tiny_partitions_and_codec_combinations(self):
        key, rows, _ = codec.read_hlod(io.BytesIO(codec.synthetic()))
        rows = [rows[32]]
        columns = list(codec.columns(rows[0][2]))
        self.assertEqual(self.certificate["cuts"], [0, 64, 128, 192, 256])
        # Enumerate the eight partitions directly. Compute codec choices
        # separately and minimize full-file cost with no shortest-path code.
        sizes = []
        for flags in itertools.product((False, True), repeat=3):
            cuts = [0] + [64 * (i + 1) for i, use in enumerate(flags) if use] + [256]
            choices = []
            for a, b in itertools.pairwise(cuts):
                page = columns[a:b]
                raw = b"".join(page)
                lengths = [len(raw), len(codec.deflate(raw))]
                for mode in (2, 3, 4):
                    transformed = codec.transform(page, mode)
                    if transformed is not None:
                        lengths.append(len(codec.deflate(transformed)))
                choices.append(lengths)
            fixed = codec.HEADER.size + codec.SLOT.size + codec.CRC.size
            for allocation in itertools.product(*choices):
                sizes.append(fixed + codec.PAGE.size * len(allocation) + sum(allocation))
        verdict = proof.verify(self.certificate)
        self.assertEqual(verdict["minimum_bytes"], min(sizes))
        self.assertEqual(verdict["product_ceiling"], "OPEN")
        self.assertEqual(verdict["edges"], 10)
        self.assertEqual(key, 17)

    def test_palette_equal_to_raw_before_deflate(self):
        # A strict pre-compression filter discarded the smallest representation
        # at this exact boundary. Check the independent decoder as well.
        _, _, units, cuts, _, _ = proof.domain(277, 16384, None)
        self.assertEqual(cuts[807:809], [12285, 12296])
        page = units[12285:12296]
        raw = b"".join(page)
        self.assertEqual(len(raw), 275)
        packed = codec.transform(page, 4)
        self.assertIsNotNone(packed)
        self.assertEqual(len(packed), len(raw))
        body = codec.deflate(packed)
        self.assertEqual(codec.unpack(body, 4, len(page), len(raw)), raw)
        self.assertEqual(proof.costs(page)[4], len(body))
        report = proof.search(277, 16384)
        proof.verify(report)
        edge = next(e for e in report["edges"] if e[:2] == [807, 808])
        self.assertEqual(edge[2][4], len(body))
        edge[2][4] = None
        with self.assertRaisesRegex(ValueError, "altered codec cost"):
            proof.verify(report)

    def test_compressor_drift_cannot_change_the_search_domain(self):
        original = codec.deflate
        with patch.object(codec, "deflate", lambda buf: original(buf, 0)):
            wrong = proof.search(8192, 64, 32)
            with self.assertRaisesRegex(ValueError, "altered codec cost"):
                proof.verify(wrong)

    def test_bound_and_path_mutations(self):
        def corrupt(proof):
            proof["edges"][0][2][1] = None
        for mutate in [
            lambda p: p.pop("schema"),
            lambda p: p.update(product_ceiling="PROVEN"),
            lambda p: p.update(chunk=True),
            lambda p: p.update(cap=True),
            lambda p: p.update(stride=True),
            lambda p: p.update(greedy=0),
            lambda p: p.update(bytes=p["bytes"] - 1),
            lambda p: p.update(source_sha256="0" * 64),
            lambda p: p.update(winner_sha256="0" * 64),
            lambda p: p["edges"].pop(),
            lambda p: p["edges"].append(p["edges"][0]),
            lambda p: p["edges"][0].__setitem__(0, False),
            lambda p: p["edges"][0][2].pop(),
            lambda p: p["edges"][0][2].__setitem__(0, 1),
            corrupt,
            lambda p: p["cuts"].pop(1),
            lambda p: p["cuts"].__setitem__(0, False),
            lambda p: p["prefix_bytes"].__setitem__(-1, 0),
            lambda p: p["prefix_bytes"].__setitem__(1, 10**9),
            lambda p: p["winner"].insert(0, 0),
            lambda p: p["winner"].pop(),
        ]:
            bad = copy.deepcopy(self.certificate)
            mutate(bad)
            with self.subTest(line=mutate.__code__.co_firstlineno), self.assertRaises(ValueError):
                proof.verify(bad)

    def test_off_grid_greedy_endpoints_and_actual_reopen(self):
        report = proof.search(1024, 64, 63)
        self.assertTrue(any(x % 64 for x in report["cuts"]))
        answer = proof.verify(report)
        self.assertLessEqual(answer["minimum_bytes"], answer["greedy"])
        self.assertGreater(answer["pages"], 1)
        with patch.object(codec, "reopen", return_value=(17, [], {})):
            with self.assertRaisesRegex(ValueError, "content mismatch"):
                proof.verify(report)

    def test_input_limit_and_duplicate_keys(self):
        for args in [(0, 1, 3), (8192, 0, None), (4096, 16, 64), (1, 64, 0), (32768, 1, None)]:
            with self.subTest(args=args), self.assertRaises(ValueError):
                proof.search(*args)
        with self.assertRaisesRegex(ValueError, "duplicate"):
            json.loads('{"cap":4,"cap":5}', object_pairs_hook=proof.unique)
