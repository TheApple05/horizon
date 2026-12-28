"""Independent synthetic inventories for the mapping clock, never performance results."""

import copy
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tools.horizon_proof import mapping


class Clock(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.plan = Path(tmp.name) / "plan.jsonl"
        self.events = self.plan.with_name("trace.jsonl")
        self.scope = dict(
            epoch=22,
            revision="edit-17",
            cache="cold",
            workload="W08",
            dimensions=["world"],
            schema="mapping-1",
        )
        self.jobs = []
        self.trace = []
        self.first = dict(request_ns=500, uncertainty_ns=3, epoch=22, revision="edit-17")
        for key, deps, begin, end in [
            ("T1", [], 0, 1),
            ("T2", ["T1"], 1, 3),
            ("T3", ["T2"], 4, 5),
            ("T4", ["T3"], 5, 10),
            ("T6", ["T4"], 10, 11),
            ("T5", ["T3"], 6, 13),
        ]:
            output = hashlib.sha256(key.encode()).hexdigest()
            self.jobs.append(dict(id=key, dimension="world", stage=key, after=deps, expected=output))
            self.trace.append(
                dict(
                    id=key,
                    revision="edit-17",
                    epoch=22,
                    seq=len(self.trace) + 1,
                    begin_ns=500 + begin,
                    end_ns=500 + end,
                    actual=output,
                    pending={k: 0 for k in mapping.ZERO[key]},
                )
            )

    @staticmethod
    def write(path, header, jobs):
        path.write_bytes("".join(json.dumps(obj) + "\n" for obj in [header] + jobs).encode())

    def check(self, trace=None):
        self.write(self.plan, self.scope, self.jobs)
        self.first["plan_sha256"] = hashlib.sha256(self.plan.read_bytes()).hexdigest()
        self.write(self.events, self.first, self.trace if trace is None else trace)
        return mapping.reduce(self.plan, self.events)

    def test_visible_handoff_last_after_reopen(self):
        r = self.check()
        self.assertEqual(r["map_ns_upper"], 19)
        self.assertEqual(r["elapsed_ns"], 13)
        self.assertEqual(r["final_job"], "T5")
        self.assertEqual(r["slowest_job"], "T5")
        self.assertEqual(r["longest_dependency_chain"], ["T1", "T2", "T3", "T5"])
        self.assertEqual(r["dependency_work_ns"], 11)
        self.assertEqual(r["stages"]["T6"], {"jobs": 1, "last_ns": 11})

    def test_strict_boundary_including_uncertainty(self):
        for delta in [-1, 0, 1]:
            self.trace[-1]["end_ns"] = 500 + 10**10 - 6 + delta
            self.assertEqual(self.check()["under_ten_seconds"], delta < 0)

    def test_unfinished_work_is_not_a_duration(self):
        for i, job in enumerate(self.trace):
            for counter in job["pending"]:
                for value in [False, 1, -1, None]:
                    trace = copy.deepcopy(self.trace)
                    trace[i]["pending"][counter] = value
                    with self.subTest(counter=counter, value=value), self.assertRaises(ValueError):
                        self.check(trace)
        with self.assertRaisesRegex(ValueError, "missing job"):
            self.check(self.trace[:-1])

    def test_stale_spliced_or_malformed(self):
        for name, value in dict(
            id="T1", epoch=23, revision="old", begin_ns=501, seq=5, end_ns=505, actual="a" * 64, pending={}
        ).items():
            trace = copy.deepcopy(self.trace)
            trace[-1][name] = value
            with self.subTest(fault=name), self.assertRaises(ValueError):
                self.check(trace)
        self.check()
        self.plan.write_bytes(self.plan.read_bytes().replace(b"cold", b"warm"))
        with self.assertRaisesRegex(ValueError, "plan"):
            mapping.reduce(self.plan, self.events)

    def test_missing_stage_or_dimension(self):
        self.scope["dimensions"].append("end")
        with self.assertRaisesRegex(ValueError, "incomplete"):
            self.check()
        self.scope["dimensions"].pop()
        self.jobs.pop()
        with self.assertRaisesRegex(ValueError, "incomplete"):
            self.check()

    def test_unlinked_publication(self):
        self.jobs[4]["after"] = ["T2"]
        with self.assertRaisesRegex(ValueError, "missing predecessor"):
            self.check()

    def test_reopen_can_finish_last(self):
        self.trace[-1], self.trace[-2] = self.trace[-2], self.trace[-1]
        self.trace[-1].update(seq=6, end_ns=530)
        self.trace[-2]["seq"] = 5
        self.assertEqual(self.check()["final_job"], "T6")

    def test_late_unpublished_output_is_not_a_complete_map(self):
        for i in range(4):
            job, trace = copy.deepcopy(self.jobs[i]), copy.deepcopy(self.trace[i])
            job["id"] = trace["id"] = "omitted-" + job["stage"]
            trace.update(seq=7, begin_ns=514, end_ns=515)
            self.jobs.append(job)
            with self.subTest(stage=job["stage"]), self.assertRaisesRegex(ValueError, job["id"]):
                self.check([*self.trace, trace])
            self.jobs.pop()

    def test_visibility_and_shortcuts_cannot_substitute_for_publication(self):
        # Reduction is independently presented and linked directly to the
        # verifier, but the durable root never depended on its output.
        self.jobs.insert(3, dict(self.jobs[2], id="peak"))
        self.jobs[5]["after"].append("peak")
        self.jobs[6]["after"].append("peak")
        self.trace.insert(3, dict(self.trace[2], id="peak"))
        for i, event in enumerate(self.trace, 1):
            event["seq"] = i
        with self.assertRaisesRegex(ValueError, "peak"):
            self.check()
        self.jobs[4]["after"].append("peak")
        self.assertTrue(self.check()["under_ten_seconds"])

    def test_same_stage_merge_feeds_reopen_without_forcing_visible_work(self):
        self.jobs.insert(3, dict(self.jobs[2], id="join", after=["T2", "T3"]))
        self.jobs[4]["after"] = ["join"]
        self.trace.insert(3, dict(self.trace[2], id="join", begin_ns=505))
        for i, event in enumerate(self.trace, 1):
            event["seq"] = i
        self.assertEqual(self.check()["stages"]["T3"]["jobs"], 2)
