"""Contradictions, incomplete hardware coverage and transferred costs stay visible."""

import copy
import unittest
from tools.horizon_proof import frontier as f
from tools.horizon_proof import registry as reg


class Frontier(unittest.TestCase):
    def setUp(self):
        self.cells = dict(test={"scene": "W08", "device": "A"}, held={"scene": "W09", "device": "B"})
        self.builds = dict(baseline="ba" * 32, candidate="ab" * 32, no_cache="cd" * 32)
        self.plan = dict(
            builds=self.builds,
            cells=self.cells,
            bounds={cell: {k: 0 for k in f.COSTS} for cell in self.cells},
        )
        self.rows = [
            dict(
                cell=cell,
                identity=copy.deepcopy(identity),
                design=kind,
                binary=sha,
                correct=True,
                costs={k: [cost, cost + 1] for k in f.COSTS},
            )
            for cell, identity in self.cells.items()
            for (kind, sha), cost in zip(self.builds.items(), (12, 6, 20))
        ]

    def test_cost_transfer_survives_fast_candidate(self):
        faster = f.compare(self.plan, self.rows)
        self.assertEqual(faster["undominated"], ["candidate"])
        self.rows[4]["costs"]["energy_uj"] = [80, 90]
        other = f.compare(self.plan, self.rows)
        self.assertEqual(set(other["undominated"]), {"baseline", "candidate"})
        self.assertEqual(other["candidate_minus_other"]["held"]["baseline"]["energy_uj"], [67, 78])

    def test_interval_overlap_is_unresolved(self):
        self.rows[1]["costs"]["latency_ns"] = [10, 14]
        result = f.compare(self.plan, self.rows)
        self.assertIn("baseline", result["undominated"])
        self.assertEqual(result["ceiling"], "OPEN")

    def test_missing_held_out_run_and_inconsistent_bound(self):
        report = f.compare(self.plan, self.rows[:-1])
        self.assertEqual(report["missing"], [("held", "no_cache")])
        self.assertIsNone(report["undominated"])
        self.plan["bounds"]["held"]["cpu_ns"] = 8
        self.plan["bounds"]["held"]["lod_bytes"] = None
        report = f.compare(self.plan, self.rows)
        self.assertEqual(report["invalid_bounds"], [["held", "candidate", "cpu_ns"]])
        self.assertIsNone(report["undominated"])
        self.assertIsNone(report["candidate_upper_minus_bound"]["held"]["lod_bytes"])

    def test_drift_missing_cost_and_duplicate_runs(self):
        for row in [dict(correct=False), dict(identity={}), dict(binary="ac" * 32), dict(costs={})]:
            changed = copy.deepcopy(self.rows)
            changed[0].update(row)
            with self.assertRaises(ValueError):
                f.compare(self.plan, changed)
        with self.assertRaises(ValueError):
            f.compare(self.plan, self.rows + self.rows[:1])

    def test_regression_reopens_transitive_dependents(self):
        tasks = reg.load(reg.PLAN / "tasks.json")
        changed = f.affected(tasks, ["F03"])
        self.assertIn("L02", changed)
        self.assertIn("X01", changed)
        self.assertIn("X06", changed)
        self.assertNotIn("E01", changed)

    def test_paired_release_runs_and_independent_replay(self):
        base = reg.PLAN / "experiments" / "density"
        paths = [base / f"lod-density-{seed}.csv" for seed in (7, 0, -17)]
        result = f.density(paths)
        self.assertEqual((result["pairs"], result["samples"], result["slower"]), (144, 1367688, 23))
        self.assertEqual(f.density([base / "lod-density-7-replay.csv"])["slower"], 6)
        with self.assertRaisesRegex(ValueError, "duplicate pair"):
            f.density(paths + paths)
