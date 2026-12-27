"""Recompute the published sample counts, including the adverse trials."""
import csv
import itertools
from pathlib import Path
import unittest


class EntityTrials(unittest.TestCase):
    def test_recorded_pairs(self):
        folder = Path(__file__).resolve().parents[1] / "roadmap/1to1/experiments/entities"
        patterns = ("mixed", "single", "runs", "varied", "late")
        sizes = (512, 4095, 4096, 4097, 32768, 65536, 262144)
        for name, losses in [("quad-cutoff", 150), ("runs", 138), ("pinned", 155)]:
            with self.subTest(name=name), (folder / f"{name}.csv").open(encoding="ascii", newline="") as source:
                expected = set(itertools.product(patterns, sizes, range(20)))
                slower = 0
                for row in csv.DictReader(source):
                    n, pair = int(row["quads"]), int(row["pair"])
                    expected.remove((row["pattern"], n, pair))
                    self.assertEqual(int(row["first"]), pair % 2)
                    self.assertEqual(int(row["repeats"]), max(256000 // n, 2))
                    before, after = int(row["before_ns"]), int(row["after_ns"])
                    self.assertGreater(min(before, after), 0)
                    slower += after > before
                    if name != "quad-cutoff" and n == 262144 and row["pattern"] == "varied":
                        self.assertEqual(int(row["before_bytes"]) - int(row["after_bytes"]), 5677056)
                self.assertFalse(expected)
                self.assertEqual(slower, losses)
