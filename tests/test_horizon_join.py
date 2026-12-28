"""Check the clocks, costs and identities that connect registered evidence."""

import json
import unittest

from tools.horizon_proof import captures, residency
from tools.horizon_proof.proof_check import digest

if __package__:
    from . import test_horizon_captures, test_horizon_mods
else:
    import test_horizon_captures, test_horizon_mods


def rows(path):
    return [json.loads(s) for s in path.read_text().splitlines()]


def write(path, events):
    path.write_text("".join(json.dumps(e) + "\n" for e in events))


class Joined(unittest.TestCase):
    def setUp(self):
        case = test_horizon_captures.Replay()
        case.setUp()
        self.addCleanup(case.doCleanups)
        self.root, self.plan, self.row = case.root, case.plan, case.row
        self.refs = case.row["evidence"]
        self.client = json.loads((self.root / "workload-lock.json").read_text())["builds"]["candidate"]

    def log(self, role, events):
        path = self.root / self.refs[role]["file"]
        write(path, events)
        self.refs[role]["sha256"] = digest(path)

    def replay(self, **kwargs):
        captures.replay(self.root, "fixture", self.plan, self.row, **kwargs)

    def extend(self, finish):
        trace = rows(self.root / self.refs["mapping"]["file"])
        trace[-1]["end_ns"] = finish
        self.log("mapping", trace)
        self.row["map_ns_upper"] = finish - 500 + 6
        storage = rows(self.root / "storage.jsonl")
        storage[-1]["ns"] = max(finish + 3, 10**9)
        self.log("storage", storage)

    def test_true_mapping_end_includes_offset_and_last_clock_error(self):
        self.extend(10**9 - 3)
        self.replay()
        for end in [10**9 - 2, 8 * 10**9]:
            self.extend(end)
            with self.subTest(end=end), self.assertRaisesRegex(ValueError, "mapping interval"):
                self.replay()

    def test_earliest_request_cannot_precede_coverage(self):
        trace = rows(self.root / self.refs["mapping"]["file"])
        trace[0]["request_ns"] = 3
        self.row["map_ns_upper"] = 516
        self.log("mapping", trace)
        self.replay()
        trace[0]["request_ns"] = 2
        self.row["map_ns_upper"] += 1
        self.log("mapping", trace)
        with self.assertRaisesRegex(ValueError, "mapping interval"):
            self.replay()

    def test_preserve_non_primary_world_even_in_resealed_profile(self):
        spec = self.root / "mods-profile.json"
        profile = json.loads(spec.read_text())
        profile["edited"]["cave"] = profile["edited"]["island"]
        spec.write_text(json.dumps(profile))
        self.plan["captures"]["mods"] = digest(spec)
        self.log("mods", test_horizon_mods.events(profile, self.client["binary"], digest(spec)))
        with self.assertRaisesRegex(ValueError, "unrelated save"):
            self.replay()

    def test_matching_binary_does_not_authorize_a_different_candidate(self):
        self.replay(client=self.client["binary"], candidate=self.client["commit"])
        with self.assertRaisesRegex(ValueError, "candidate commit"):
            self.replay(client=self.client["binary"], candidate="ef" * 20)

    def second_run(self):
        self.extend(2 * 10**9 - 3)
        folder = self.root / "mapping-run"
        folder.mkdir()
        for role, name in [("residency", "memory.jsonl"), ("compute", "counters.jsonl")]:
            key = "mapping_" + role
            profile = folder / (role + "-profile.json")
            spec = json.loads((self.root / profile.name).read_text())
            spec.update(run="fixture.mapping", duration_ns=2 * 10**9)
            trace = rows(self.root / name)
            if role == "residency":
                spec["gameplay"]["duration_ns"] *= 2
                trace[0]["profile_sha256"] = residency.profile_hash(spec)
                trace[3].update(bytes=200000000, platform_bytes=500000000)
                for row in trace[5:]:
                    row["ns"] *= 2
            else:
                spec.update(max_gap_ns=10**9, max_power_uw=60000000)
                for row in trace:
                    row["ns"] *= 2
                trace[-1]["energy_uj"] += 1
            profile.write_text(json.dumps(spec))
            self.plan["captures"][key] = digest(profile)
            if role == "compute":
                for row in trace:
                    row["profile_sha256"] = digest(profile)
            self.refs[key] = dict(file="mapping-run/" + name)
            self.log(key, trace)
        for role in ("mapping", "storage"):
            trace = rows(self.root / self.refs[role]["file"])
            trace[0]["meter_sha256"] = self.plan["captures"]["mapping_residency"]
            self.log(role, trace)
        self.row.update(host_peak_bytes=500000000, combined_peak_bytes_upper=500000000,
                        mapping_costs=dict(cpu_core_ns=10**9, gpu_busy_ns=500000000, energy_uj=30000001))

    def test_second_run_charges_the_worst_peak_and_its_own_compute(self):
        self.second_run()
        self.replay()
        self.row["combined_peak_bytes_upper"] -= 1
        with self.assertRaisesRegex(ValueError, "underreported combined"):
            self.replay()
        self.row["combined_peak_bytes_upper"] += 1
        self.row["mapping_costs"]["energy_uj"] -= 1
        with self.assertRaisesRegex(ValueError, "energy_uj"):
            self.replay()

    def test_second_run_rejects_missing_or_unplanned_evidence(self):
        self.second_run()
        self.refs.pop("mapping_compute")
        with self.assertRaisesRegex(ValueError, "mapping meters"):
            self.replay()

    def test_mapping_and_storage_must_share_the_second_clock(self):
        self.second_run()
        for role in ("mapping", "storage"):
            trace = rows(self.root / self.refs[role]["file"])
            original = trace[0].pop("meter_sha256")
            self.log(role, trace)
            with self.subTest(role=role), self.assertRaisesRegex(ValueError, "meter"):
                self.replay()
            trace[0]["meter_sha256"] = original
            self.log(role, trace)

    def test_foreign_subrun_cannot_supply_memory_coverage(self):
        self.second_run()
        spec = self.root / "mapping-run/residency-profile.json"
        profile = json.loads(spec.read_text())
        profile["run"] = "fixture"
        spec.write_text(json.dumps(profile))
        self.plan["captures"]["mapping_residency"] = digest(spec)
        trace = rows(self.root / self.refs["mapping"]["file"])
        trace[0]["meter_sha256"] = digest(spec)
        self.log("mapping", trace)
        with self.assertRaisesRegex(ValueError, "foreign or synthetic residency"):
            self.replay()
