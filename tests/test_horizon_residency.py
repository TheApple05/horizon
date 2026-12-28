import contextlib
import io
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tools.horizon_proof import residency


def reduce(profile, events):
    return residency.reduce_trace(profile, (json.dumps(row) + "\n" for row in events))


def below():
    profile, events = residency.demo()
    events[5]["bytes"] -= 1
    events[5]["platform_bytes"] -= 1
    return profile, events


def seal(profile, events):
    events[0]["profile_sha256"] = residency.profile_hash(profile)
    for i, event in enumerate(events):
        event["seq"] = i


class ResidencyTests(unittest.TestCase):
    def test_gameplay_window_is_process_specific_and_half_open(self):
        profile, rows = below()
        profile["gameplay"] = dict(start_ns=2, duration_ns=1, host="game", device="game",
                                   workload_sha256="ab" * 32)
        seal(profile, rows)
        report = reduce(profile, rows)
        self.assertEqual(report["gameplay_gaps_ns"], {"host": 0, "device": 0})
        self.assertEqual(report["status"], "BELOW_LIMIT")
        # The helper's live host copy during [5,6) cannot cover the game's gap.
        profile["gameplay"].update(start_ns=1, duration_ns=6)
        seal(profile, rows)
        report = reduce(profile, rows)
        self.assertEqual(report["gameplay_gaps_ns"], {"host": 4, "device": 1})
        self.assertEqual(report["status"], "OPEN")
        profile["gameplay"].update(start_ns=2, duration_ns=1)
        profile["clock_error_ns"] = 1
        seal(profile, rows)
        self.assertIn("uncertain or missing gameplay residency", reduce(profile, rows)["issues"])

    def test_gameplay_window_rejects_out_of_bounds_or_foreign_processes(self):
        for change in (dict(start_ns=10), dict(duration_ns=0), dict(host="alien"),
                       dict(device="helper"), dict(workload_sha256="identical")):
            profile, rows = below()
            profile["gameplay"] = dict(start_ns=2, duration_ns=1, host="game", device="game",
                                       workload_sha256="ab" * 32)
            profile["gameplay"].update(change)
            seal(profile, rows)
            with self.subTest(change=change), self.assertRaises(ValueError):
                reduce(profile, rows)

    def test_transient_between_polls_and_exact_decimal_limit(self):
        report = reduce(*residency.demo())
        self.assertEqual(report["status"], "EXCEEDED")
        self.assertEqual(report["recorded_peak"],
                         dict(seq=5, ns=5, bytes=512000000, device=300000000,
                              host=212000000, unknown=0))
        self.assertEqual(report["combined_peak_bytes_upper"], 512000000)
        self.assertEqual(report["max_release_delay_ns"], 3)
        report = reduce(*below())
        self.assertEqual(report["status"], "BELOW_LIMIT")
        self.assertEqual(report["host_peak_bytes"], 300000000)
        self.assertEqual(report["device_peak_bytes"], 300000000)
        self.assertEqual(report["combined_peak_bytes_upper"], 511999999)
        self.assertEqual(report["process_peak_bytes"]["helper"], 211999999)

    def test_unified_alias_is_charged_once_across_process_transfer(self):
        profile, rows = residency.demo()
        rows[5].update(backing=1, bytes=300000000, platform_bytes=300000000)
        rows[6]["id"], rows[7]["id"] = 2, 3
        report = reduce(profile, rows)
        self.assertEqual(report["process_peak_bytes"], {"game": 300000000, "helper": 300000000})
        self.assertEqual(report["owner_peak_bytes"]["game"]["terrain"], 300000000)
        self.assertEqual(report["combined_peak_bytes_upper"], 300000000)
        self.assertEqual(report["status"], "BELOW_LIMIT")
        rows[5]["bytes"] += 1
        with self.assertRaisesRegex(ValueError, "inconsistent"):
            reduce(profile, rows)

    def test_coincident_order_and_clock_uncertainty(self):
        profile, rows = residency.demo()
        # The old allocation disappears before a new admission on the same tick.
        rows.insert(5, rows.pop(7))
        rows[5]["ns"] = 5
        rows[6]["platform_bytes"] = 212000000
        rows[7]["platform_bytes"] = 0
        seal(profile, rows)
        self.assertEqual(reduce(profile, rows)["combined_peak_bytes_upper"], 300000000)
        profile["clock_error_ns"] = 1
        seal(profile, rows)
        report = reduce(profile, rows)
        self.assertEqual(report["status"], "OPEN")
        self.assertEqual(report["combined_peak_bytes_lower"], 300000000)
        self.assertEqual(report["combined_peak_bytes_upper"], 512000000)
        # Leave a gap exceeding both clock uncertainties.
        rows[6]["ns"], rows[7]["ns"] = 8, 9
        self.assertEqual(reduce(profile, rows)["combined_peak_bytes_upper"], 300000000)

    def test_unknown_alias_owner_and_counter_uncertainty(self):
        profile, rows = below()
        rows[2]["backing"] = None
        report = reduce(profile, rows)
        self.assertEqual(report["status"], "OPEN")
        self.assertEqual(report["combined_peak_bytes_upper"], 600000000)
        self.assertEqual(report["unexplained_bytes"], 300000000)
        profile, rows = below()
        profile["processes"]["helper"] = {"unknown": ["host"]}
        rows[5]["owner"] = "unknown"
        seal(profile, rows)
        self.assertEqual(reduce(profile, rows)["unexplained_bytes"], 211999999)
        profile, rows = below()
        profile["counter_error_bytes"] = 1
        seal(profile, rows)
        report = reduce(profile, rows)
        self.assertEqual(report["status"], "OPEN")
        self.assertEqual(report["combined_peak_bytes_upper"], 512000000)

    def test_independent_residual_and_missing_meter_never_silently_pass(self):
        profile, rows = below()
        rows[1]["platform_bytes"] += 10
        rows[3]["platform_bytes"] -= 11
        report = reduce(profile, rows)
        self.assertEqual(report["unexplained_bytes"], 11)
        self.assertEqual(report["status"], "OPEN")
        rows[5]["platform_bytes"] = None
        self.assertIsNone(reduce(profile, rows)["combined_peak_bytes_upper"])
        rows[5]["platform_bytes"] = 512000001
        self.assertEqual(reduce(profile, rows)["status"], "EXCEEDED")

    def test_swap_and_steady_growth_are_independent_guards(self):
        profile, rows = below()
        rows.insert(2, dict(op="steady", ns=1, platform_bytes=300000000))
        rows.insert(7, dict(op="steady", ns=5, platform_bytes=511999999))
        rows.insert(8, dict(op="swap", ns=5, platform_bytes=511999999, bytes=4096))
        seal(profile, rows)
        with self.assertRaisesRegex(ValueError, "swap mismatch"):
            reduce(profile, rows)
        rows[-1]["swap_out_bytes"] = 4096
        report = reduce(profile, rows)
        self.assertEqual(report["status"], "OPEN")
        self.assertEqual(report["steady_growth_bytes"], 211999999)
        self.assertEqual(report["swap_out_bytes"], 4096)

    def test_initial_high_water_cannot_hide_subsequent_steady_growth(self):
        profile, rows = below()
        rows[5].update(bytes=100_000_000, platform_bytes=400_000_000)
        # Repeat the same quiescent workload four times with a shared base
        # and helper copies. All changes occur in committed sequence order.
        rows[6:8] = [
            dict(op="steady", ns=5, platform_bytes=400_000_000),
            dict(rows[6], ns=5),
            dict(op="steady", ns=5, platform_bytes=300_000_000),
            dict(rows[5], id=4, backing=3, bytes=50_000_000, platform_bytes=350_000_000),
            dict(op="steady", ns=5, platform_bytes=350_000_000),
            dict(rows[5], id=5, backing=4, bytes=40_000_000, platform_bytes=390_000_000),
            dict(op="steady", ns=5, platform_bytes=390_000_000),
            dict(rows[6], id=5, platform_bytes=350_000_000),
            dict(rows[6], id=4), rows[7],
        ]
        seal(profile, rows)
        report = reduce(profile, rows)
        self.assertEqual(report["status"], "OPEN")
        self.assertEqual(report["steady_growth_bytes"], 0)  # above the first checkpoint
        self.assertEqual(report["steady_checkpoints"], 4)
        self.assertEqual(report["steady_max_increase_bytes"], 90_000_000)
        self.assertEqual(report["steady_growth_witness"], dict(
            earlier=dict(seq=8, ns=5, bytes=300_000_000),
            later=dict(seq=12, ns=5, bytes=390_000_000)))
        # Transient changes between decreasing checkpoints are peak charges only.
        del rows[12], rows[10]
        seal(profile, rows)
        report = reduce(profile, rows)
        self.assertEqual(report["status"], "BELOW_LIMIT")
        self.assertEqual(report["steady_checkpoints"], 2)
        self.assertEqual(report["steady_max_increase_bytes"], 0)
        self.assertIsNone(report["steady_growth_witness"])

    def test_binding_schema_balance_and_lost_observations(self):
        for index, changes in [
            (0, dict(profile_sha256="0" * 64)), (1, dict(bytes=True)), (1, dict(space="gpu")),
            (2, dict(id=1)), (2, dict(seq=3)), (3, dict(ns=1)), (3, dict(id=33)),
            (4, dict(op="unmap")), (5, dict(process="worker")), (5, dict(owner="terrain")),
            (5, dict(platform_bytes=0.0)), (6, dict(id=1)), (7, dict(op="retire")),
            (-1, dict(ns=9)), (-1, dict(lost_events=1)), (-1, dict(extra=None)),
        ]:
            profile, rows = below()
            rows[index].update(changes)
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                reduce(profile, rows)
        profile, rows = below()
        with self.assertRaisesRegex(ValueError, "missing end"):
            reduce(profile, rows[:-1])
        with self.assertRaisesRegex(ValueError, "data after"):
            reduce(profile, rows + [rows[-1]])
        profile["processes"]["hidden"] = {"runtime": ["host"]}
        seal(profile, rows)
        with self.assertRaisesRegex(ValueError, "missing process"):
            reduce(profile, rows)
        with self.assertRaisesRegex(ValueError, "duplicate"):
            residency.reduce_trace(profile, ['{"seq":0,"seq":1}'])

    def test_cli_uses_binary_jsonl_and_fails_at_threshold(self):
        profile, rows = residency.demo()
        with TemporaryDirectory() as tmp:
            plan, trace = Path(tmp) / "profile.json", Path(tmp) / "events.jsonl"
            plan.write_text(json.dumps(profile))
            trace.write_text("".join(json.dumps(event) + "\n" for event in rows))
            with contextlib.redirect_stdout(io.StringIO()) as output:
                self.assertEqual(residency.main([str(plan), str(trace)]), 1)
            self.assertEqual(json.loads(output.getvalue())["status"], "EXCEEDED")
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(residency.main(["--demo"]), 0)


if __name__ == "__main__":
    unittest.main()
