import unittest
from tools.horizon_proof import worker_sweep as sweep


def job(name, arrival=0, size=4, priority=0):
    return dict(
        id=name,
        arrival_ns=arrival,
        priority=priority,
        reserve_bytes=size,
        sample_ns=2,
        mesh_ns=3,
        store_ns=5,
    )


class WorkerSweep(unittest.TestCase):
    def test_true_last_completion_under_backpressure(self):
        rows = [job("far", priority=1), job("near")]

        def run(budget):
            return sweep.simulate(rows, budget, 4, 1, (3, 3, 3), 3)

        self.assertEqual(run(8)["model_elapsed_ns"], 10)
        self.assertEqual(run(7)["model_elapsed_ns"], 20)
        self.assertEqual(run(7)["final_job"], "far")
        self.assertEqual(run(8)["peak_reserved_bytes"], 8)

    def test_aging_admits_large_waiting_job(self):
        jobs = [job("old", 1, 8, 200)] + [job(str(i), i, 4) for i in range(25)]
        fair = sweep.simulate(jobs, 8, 4, 1, (3, 3, 3), 2)
        starved = sweep.simulate(jobs, 8, 4, 1, (3, 3, 3), 1000)
        self.assertEqual(starved["final_job"], "old")
        self.assertNotEqual(fair["final_job"], "old")
        self.assertEqual(fair["completed"], 26)

    def test_all_cpu_tiers_and_storage_limits(self):
        rows = [job(str(i), i) for i in range(42)]
        runs = list(sweep.sweep(dict(jobs=rows, budget_bytes=20, age_ns=10)))
        self.assertEqual({r["cores"] for r in runs}, {2, 4, 8, 12, 16})
        self.assertTrue(all(r["completed"] == 42 and r["peak_reserved_bytes"] <= 20 for r in runs))
        self.assertEqual(runs[0]["model_elapsed_ns"], 420)

    def test_impossible_reservation_and_repeat_do_not_disappear(self):
        for jobs in ([job("big", size=9)], [job("a"), job("a")]):
            with self.assertRaises(ValueError):
                sweep.simulate(jobs, 8, 4, 1, (3, 3, 3), 3)
