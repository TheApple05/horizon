import copy
import hashlib
import json
import random
import unittest

from tools.horizon_proof.worker_timeline import replay


def encoded(data):
    return json.dumps(data).encode()


def job(key, ready=0, units=1):
    return dict(id=key, ready_ns=ready, units=units)


def interval(key, worker, start, end):
    return dict(id=key, worker=worker, begin_ns=start, end_ns=end)


def trace(plan, events, units, drain):
    return dict(
        schema="worker-trace-1",
        plan_sha256=hashlib.sha256(encoded(plan)).hexdigest(),
        drain_ns=drain,
        events=events,
        units_by_worker=units,
    )


class WorkerTimeline(unittest.TestCase):
    def setUp(self):
        self.plan = dict(
            schema="worker-plan-1",
            stage="cold read",
            workers=3,
            jobs=[job("a", 0, 4), job("b", 0, 7), job("c", 5, 9)],
        )
        self.trace = trace(
            self.plan,
            [interval("c", 0, 8, 10), interval("b", 1, 4, 10), interval("a", 0, 1, 8)],
            [13, 7, 0],
            12,
        )

    def test_distinguishes_service_dispatch_finish_and_drain(self):
        result = replay(encoded(self.plan), encoded(self.trace))
        self.assertEqual(result["longest_service"], dict(ns=7, jobs=["a"]))
        self.assertEqual(result["longest_dispatch_delay"], dict(ns=4, jobs=["b"]))
        self.assertEqual(result["last_finish"], dict(ns=10, jobs=["b", "c"]))
        self.assertEqual(result["after_last_ns"], 2)
        self.assertEqual(result["occupied_ns"], [9, 6, 0])
        self.assertEqual(result["idle_workers"], 1)
        self.assertEqual(result["units"], 20)
        self.assertEqual(result["peak_active"], 2)
        self.assertEqual(result["peak_waiting"], 2)
        self.assertEqual(result["queued_job_ns"], 8)
        self.assertEqual(result["ready_with_free_worker_ns"], 8)

    def test_rejects_broken_bindings_totals_and_clocks(self):
        for key, value in [
            ("schema", "worker-trace-2"),
            ("plan_sha256", "0" * 64),
            ("units_by_worker", [7, 13, 0]),
            ("units_by_worker", [13, 7]),
            ("units_by_worker", [13, 7, False]),
            ("drain_ns", 9),
            ("drain_ns", 1 << 63),
            ("ignored", {}),
            ("events", self.trace["events"][:-1]),
        ]:
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                replay(encoded(self.plan), encoded({**self.trace, key: value}))
        for key, value in [
            ("begin_ns", 7),  # Same worker overlaps despite enough total capacity.
            ("begin_ns", 10),
            ("end_ns", 13),
            ("id", "b"),
            ("id", "unknown"),
            ("worker", 3),
            ("worker", False),
            ("worker", -1),
            ("begin_ns", 8.0),
            ("end_ns", float("nan")),
        ]:
            case = copy.deepcopy(self.trace)
            case["events"][0][key] = value
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                replay(encoded(self.plan), encoded(case))
        with self.assertRaisesRegex(ValueError, "changed plan"):
            replay(encoded(self.plan) + b" ", encoded(self.trace))
        with self.assertRaisesRegex(ValueError, "duplicate JSON key"):
            replay(encoded(self.plan), b'{"drain_ns": 100,' + encoded(self.trace)[1:])

    def test_cannot_finish_before_readiness_or_reuse_a_plan_id(self):
        for key, value in [("id", "a"), ("units", 0), ("ready_ns", 9), ("ready_ns", -1)]:
            plan = copy.deepcopy(self.plan)
            plan["jobs"][2][key] = value
            run = trace(plan, self.trace["events"], [13, 7, 0], 12)
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                replay(encoded(plan), encoded(run))

    def test_matches_discrete_oracle_with_ties_and_queue_pressure(self):
        rng = random.Random(2603)
        for _ in range(250):
            n = rng.randint(1, 7)
            used = [0] * n
            totals = [0] * n
            jobs, events = [], []
            for key in range(rng.randint(1, 30)):
                worker = rng.randrange(n)
                start = used[worker] + rng.randrange(4)
                end = start + rng.randint(1, 8)
                jobs.append(job(str(key), rng.randint(0, start), rng.randint(1, 10)))
                events.append(interval(str(key), worker, start, end))
                used[worker] = end
                totals[worker] += jobs[-1]["units"]
            drain = max(used) + rng.randrange(4)
            active, waiting = [0] * drain, [0] * drain
            for spec, run in zip(jobs, events, strict=True):
                for t in range(spec["ready_ns"], run["begin_ns"]):
                    waiting[t] += 1
                for t in range(run["begin_ns"], run["end_ns"]):
                    active[t] += 1
            rng.shuffle(events)
            plan = dict(schema="worker-plan-1", stage="read", workers=n, jobs=jobs)
            result = replay(encoded(plan), encoded(trace(plan, events, totals, drain)))
            self.assertEqual(max(active), result["peak_active"])
            self.assertEqual(max(waiting), result["peak_waiting"])
            self.assertEqual(sum(waiting), result["queued_job_ns"])
            self.assertEqual(sum(active), sum(result["occupied_ns"]))
            overlap = sum(min(q, n - a) for q, a in zip(waiting, active, strict=True))
            self.assertEqual(overlap, result["ready_with_free_worker_ns"])
