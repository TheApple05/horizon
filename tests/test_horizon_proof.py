"""Synthetic mutation checks. No Horizon performance data is generated here."""

import copy
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from tools.horizon_proof import proof_check as pc


class Preflight(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.plan = root / "plan.json"
        self.report = root / "report.json"
        self.identity = dict(device="test-igpu", workload="W08", settings="full", reference="fixture-1")
        h = dict(
            schema="horizon-review-1",
            base="ac" * 20,
            candidate="ca" * 20,
            binary_sha256="be" * 32,
            verifier_sha256=pc.digest(Path(pc.__file__)),
        )
        self.plan.write_text(json.dumps(dict(h, cells={"A": dict(self.identity, duration_ns=10**9)})))
        refs = {}
        for name in pc.EVIDENCE:
            p = root / (name + ".trace")
            p.write_text("SYNTHETIC " + name)
            if name == "native_frames":
                p.write_text("".join(f"{i},{i * 50000}\n" for i in range(20002)))
            refs[name] = dict(file=p.name, sha256=pc.digest(p))
        r = {k: 0 for k in pc.ZERO}
        r.update({k: True for k in pc.TRUE})
        r.update({k: 1 for k in pc.POSITIVE})
        r.update(pc.UPPER)
        r.update(pc.LOWER)
        r.update(self.identity)
        r.update(
            ceiling="OPEN",
            next_test="opposite camera",
            native_frames=20000,
            host_peak_bytes=450000000,
            device_peak_bytes=61999999,
            evidence=refs,
        )
        self.doc = dict(h, plan_sha256=pc.digest(self.plan), cells={"A": r})

    def check(self, doc):
        self.report.write_text(json.dumps(doc))
        return pc.check(self.plan, self.report)

    def test_synthetic_boundary(self):
        self.assertEqual(self.check(self.doc), 1)

    def test_mutations(self):
        bad = dict(
            map_ns_upper=10**10,
            combined_peak_bytes_upper=512000000,
            max_gap_ns_upper=50001,
            min_rolling_native_frames_lower=19999,
            native_frames=19999,
            observed_ns=999999999,
            ceiling="PROVEN",
            next_test="",
            device="other",
            host_peak_bytes=512000001,
            cpu_core_ns=True,
            update_actions=2,
            undo_actions=2,
        )
        bad.update({k: 1 for k in pc.ZERO})
        bad.update({k: False for k in pc.TRUE})
        for k, v in bad.items():
            with self.subTest(field=k):
                d = copy.deepcopy(self.doc)
                d["cells"]["A"][k] = v
                with self.assertRaises(ValueError):
                    self.check(d)

    def test_no_omissions(self):
        for key in list(self.doc["cells"]["A"]):
            with self.subTest(field=key):
                d = copy.deepcopy(self.doc)
                del d["cells"]["A"][key]
                with self.assertRaises(ValueError):
                    self.check(d)

    def test_missing_hardware(self):
        self.doc["cells"] = {}
        with self.assertRaises(ValueError):
            self.check(self.doc)

    def test_renamed_trace_cannot_cover_two_roles(self):
        refs = self.doc["cells"]["A"]["evidence"]
        other = self.report.parent / "renamed.csv"
        other.write_bytes((self.report.parent / refs["native_frames"]["file"]).read_bytes())
        refs["authority"] = dict(file=other.name, sha256=pc.digest(other))
        with self.assertRaisesRegex(ValueError, "multiple roles"):
            self.check(self.doc)

    def test_distinct_devices_need_independent_runs(self):
        plan = pc.load(self.plan)
        plan["cells"]["B"] = dict(plan["cells"]["A"], device="test-dgpu")
        self.plan.write_text(json.dumps(plan))
        self.doc["plan_sha256"] = pc.digest(self.plan)
        b = copy.deepcopy(self.doc["cells"]["A"])
        b["device"] = "test-dgpu"
        self.doc["cells"]["B"] = b
        with self.assertRaisesRegex(ValueError, "reused native"):
            self.check(self.doc)
        # Renumbering IDs and changing CSV line endings leaves the timeline unchanged.
        path = self.report.parent / "second.csv"
        path.write_bytes("".join(f"{i+9},{i*50000}\r\n" for i in range(20002)).encode())
        b["evidence"]["native_frames"] = dict(file=path.name, sha256=pc.digest(path))
        with self.assertRaisesRegex(ValueError, "reused native"):
            self.check(self.doc)
        path.write_text("".join(f"{i},{i*49999}\n" for i in range(20002)))
        b["evidence"]["native_frames"]["sha256"] = pc.digest(path)
        self.assertEqual(self.check(self.doc), 2)

    def test_wrong_binary(self):
        self.doc["binary_sha256"] = "12" * 32
        with self.assertRaises(ValueError):
            self.check(self.doc)

    def test_raw_spike_and_truncation(self):
        for fault in ["spike", "short", "duplicate", "no_start"]:
            with self.subTest(fault=fault):
                d = copy.deepcopy(self.doc)
                lines = [f"{i},{i * 50000}\n" for i in range(20002)]
                if fault == "spike":
                    lines[1] = "1,50001\n"
                elif fault == "short":
                    lines.pop()
                elif fault == "duplicate":
                    lines[120] = lines[119]
                else:
                    lines = lines[1:]
                p = self.report.parent / "native_frames.trace"
                p.write_text("".join(lines))
                d["cells"]["A"]["evidence"]["native_frames"]["sha256"] = pc.digest(p)
                with self.assertRaises(ValueError):
                    self.check(d)

    def test_all_small_rolling_windows(self):
        # Independent exhaustive reference on all 1,024 time patterns.
        for mask in range(1024):
            times = [t for t in range(1, 11) if mask & (1 << (t - 1))]
            timeline = [-1] + times + [12]
            for w in (1, 3, 7, 10):
                slow = min(sum(r - w < t <= r for t in times) for r in range(w, 11))
                worst = max(b - a for a, b in zip(timeline, timeline[1:]))
                raw = (f"{n},{v}" for n, v in enumerate(timeline))
                self.assertEqual(pc.frame_trace(raw, 10, w), (len(times), slow, worst))

    def test_tamper(self):
        (self.report.parent / "mapping.trace").write_text("changed")
        with self.assertRaises(ValueError):
            self.check(self.doc)

    def test_duplicate_json(self):
        self.report.write_text('{"cells":{}, "cells":{}}')
        with self.assertRaises(ValueError):
            pc.load(self.report)


if __name__ == "__main__":
    unittest.main()
