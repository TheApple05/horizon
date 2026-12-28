"""Independent synthetic inventories for the mapping clock, never performance results."""

import copy
import hashlib
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tools.horizon_proof import mapping, workload

if __package__:
    from . import test_horizon_workload
else:
    import test_horizon_workload


def bind(clock, spans=None, bounds=None):
    """Freeze a real workload lock around a tiny synthetic world and source oracle."""
    fixture = test_horizon_workload.Workloads()
    fixture.setUp()
    clock.addCleanup(fixture.doCleanups)
    root = clock.plan.parent
    if spans is None:
        spans = [
            dict(dimension="world", z=z, x0=x0, x1=x1, revision="saved-" + str(i),
                 expected=hashlib.sha256(bytes([i])).hexdigest())
            for i, (z, x0, x1) in enumerate([(-1, -2, 0), (-1, 0, 2), (0, -2, 2), (8, 9, 10)])
        ]
    header = dict(schema="mapping-world-1", epoch=22, revision="edit-17",
                  world_sha256=workload.fingerprint(fixture.spec, "world"), registry_sha256="ab" * 32,
                  bounds=bounds or {"world": [-2, -1, 2, 1]})
    world = root / "world-inventory.jsonl"
    clock.write(world, header, spans)
    (fixture.spec / "world.jsonl").write_bytes(world.read_bytes())
    fixture.data.update(cell="fixture", duration_ns=10**9)
    spec = fixture.spec / "spec.json"
    spec.write_text(json.dumps(fixture.data))
    sha = workload.freeze(spec, root / "workload-lock.json")
    clock.scope.update(schema="mapping-2", workload_sha256=sha)
    for job, event in zip(clock.jobs, clock.trace):
        if job["stage"] in {"T1", "T2", "T6"}:
            event["spans"] = []
            for span in spans:
                if span["dimension"] == job["dimension"]:
                    row = {k: span[k] for k in ("z", "x0", "x1", "revision")}
                    if job["stage"] != "T1":
                        row["actual"] = span["expected"]
                    event["spans"].append(row)
    clock.save()
    return sha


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

    def save(self, trace=None):
        self.write(self.plan, self.scope, self.jobs)
        self.first["plan_sha256"] = hashlib.sha256(self.plan.read_bytes()).hexdigest()
        self.write(self.events, self.first, self.trace if trace is None else trace)

    def check(self, trace=None):
        self.save(trace)
        if self.scope["schema"] == "mapping-2":
            return mapping.reduce(self.plan, self.events, lock=self.plan.with_name("workload-lock.json"),
                                  world=self.plan.with_name("world-inventory.jsonl"))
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

    def test_private_world_lock_and_outside_save(self):
        bind(self)
        self.assertEqual(self.check()["coverage"]["chunks"], 9)
        path = self.plan.with_name("world-inventory.jsonl")
        path.write_bytes(path.read_bytes().replace(b"saved-1", b"saved-9"))
        with self.assertRaisesRegex(ValueError, "inventory digest"):
            self.check()

    def test_equal_area_gap_and_overlap_are_not_exact_coverage(self):
        for second in (-1, 1):
            spans = [dict(dimension="world", z=0, x0=x0, x1=x0 + 2, revision="a", expected="ac" * 32)
                     for x0 in (-2, second)]
            with self.subTest(start=second), TemporaryDirectory() as temp:
                self.plan = Path(temp) / "plan.jsonl"
                self.events = self.plan.with_name("events.jsonl")
                bind(self, spans, {"world": [-2, 0, 2, 1]})
                with self.assertRaisesRegex(ValueError, "overlap|gap"):
                    self.check()

    def test_every_span_must_survive_sampling_and_direct_reopen(self):
        bind(self)
        for index in (0, 1, 4):
            for fault in ("outside", "repeated", "revision", "shift", "boolean", "actual"):
                trace = copy.deepcopy(self.trace)
                spans = trace[index]["spans"]
                if fault == "outside":
                    spans.pop()
                elif fault == "repeated":
                    spans[1] = spans[0]
                elif fault == "revision":
                    spans[0]["revision"] = "older-save"
                elif fault == "shift":
                    spans[2]["x0"] = -1
                elif fault == "boolean":
                    spans[2]["z"] = False
                elif index:
                    spans[0]["actual"] = spans[1]["actual"]
                else:
                    continue
                with self.subTest(index=index, fault=fault), self.assertRaisesRegex(ValueError, "span"):
                    self.check(trace)

    def test_parallel_branches_cannot_reopen_one_anothers_sources(self):
        bind(self)
        first = {}
        other = {}
        events = []
        for job, event in zip(self.jobs[:], self.trace):
            side = "other-" + job["id"]
            first[job["id"]] = event
            self.jobs.append(dict(job, id=side, after=["other-" + key for key in job["after"]]))
            second = other[job["id"]] = dict(event, id=side)
            if "spans" in event:
                second["spans"] = [event["spans"].pop()]
            events.extend((event, second))
        self.trace = events
        for i, event in enumerate(events, 1):
            event["seq"] = i
        self.assertTrue(self.check()["under_ten_seconds"])
        for stage in ("T1", "T2", "T6"):
            a, b = first[stage], other[stage]
            a["spans"], b["spans"] = b["spans"], a["spans"]
            with self.subTest(stage=stage), self.assertRaisesRegex(ValueError, "disconnected span"):
                self.check()
            a["spans"], b["spans"] = b["spans"], a["spans"]
        # Even an explicit link from T2 straight to T6 skips reductions and storage.
        other["T6"]["spans"].extend(first["T6"]["spans"])
        first["T6"]["spans"] = []
        self.jobs[-2]["after"].append("T2")
        with self.assertRaisesRegex(ValueError, "disconnected span"):
            self.check()
        self.jobs[-2]["after"].append("T4")
        self.assertTrue(self.check()["under_ten_seconds"])

    def test_identical_coordinates_in_distinct_dimensions(self):
        self.scope["dimensions"].append("end")
        for job, event in zip(self.jobs[:], self.trace[:]):
            key = "end-" + job["id"]
            self.jobs.append(dict(job, id=key, dimension="end", after=["end-" + d for d in job["after"]]))
            self.trace.append(dict(event, id=key, seq=len(self.trace) + 1, begin_ns=event["begin_ns"] + 20,
                                   end_ns=event["end_ns"] + 20))
        spans = [dict(dimension=dim, z=-1, x0=-1, x1=1, revision=dim, expected=mark * 32)
                 for dim, mark in [("world", "ab"), ("end", "cd")]]
        bind(self, spans, {dim: [-1, -1, 1, 0] for dim in self.scope["dimensions"]})
        self.assertEqual(self.check()["coverage"]["chunks"], 4)
        self.trace[-2]["spans"] = self.trace[4]["spans"]
        with self.assertRaisesRegex(ValueError, "stale span"):
            self.check()
