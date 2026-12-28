"""Independent synthetic counters, including a single wrap on each meter."""

import json
import unittest

from tools.horizon_proof import compute


def fixture(workload):
    return dict(schema="horizon-compute-1", kind="capture", run="fixture", device="test",
                processes=["game", "helper"], observer_sha256="ef" * 32, workload_sha256=workload,
                start_ns=0, duration_ns=10**9, max_gap_ns=500_000_000, clock_error_ns=0,
                cores=4, max_power_uw=120_000_000,
                modulus=dict(cpu_core_ns=2**32, gpu_busy_ns=2**32, energy_uj=100_000_000))


def samples(digest):
    return [dict(seq=i, ns=i * 500_000_000, profile_sha256=digest, resets=0, lost=0,
                 cpu_core_ns=(4_000_000_000 + i * 500_000_000) % 2**32,
                 gpu_busy_ns=(4_000_000_000 + i * 250_000_000) % 2**32,
                 energy_uj=(90_000_000 + i * 15_000_000) % 100_000_000)
            for i in range(3)]


class Counters(unittest.TestCase):
    def setUp(self):
        self.profile = fixture("cd" * 32)
        self.digest = "01" * 32
        self.rows = samples(self.digest)

    def check(self):
        return compute.reduce_trace(self.profile, self.digest, (json.dumps(row) for row in self.rows))

    def test_single_rollovers_and_exact_limits(self):
        self.assertEqual(self.check(), dict(cpu_core_ns=10**9, gpu_busy_ns=500_000_000, energy_uj=30_000_000))
        for i, row in enumerate(self.rows):
            row.update(cpu_core_ns=i * 2_000_000_000, gpu_busy_ns=i * 500_000_000,
                       energy_uj=i * 60_000_000 % 100_000_000)
        self.assertEqual(self.check(), dict(cpu_core_ns=4 * 10**9, gpu_busy_ns=10**9, energy_uj=120_000_000))
        for key in compute.METRICS:
            self.rows[1][key] += 1
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "rate"):
                self.check()
            self.rows[1][key] -= 1

    def test_quantization_is_shared_across_intervals(self):
        # The frozen meter can supply half a microjoule per ns. Two
        # consecutive 1 uJ increases exceed that rate, even with idle guards.
        self.profile.update(duration_ns=4, max_gap_ns=1, max_power_uw=500_000_000)
        self.rows = [dict(self.rows[0], seq=i, ns=i, energy_uj=e, cpu_core_ns=i, gpu_busy_ns=i)
                     for i, e in enumerate([0, 0, 1, 2, 2])]
        with self.assertRaisesRegex(ValueError, "energy"):
            self.check()
        self.rows[3]["energy_uj"] = 1
        self.assertEqual(self.check()["energy_uj"], 2)

    def test_ambiguous_wrap_is_rejected_even_with_an_increasing_reading(self):
        for i, row in enumerate(self.rows):
            row["energy_uj"] = i + 1
        self.profile["modulus"]["energy_uj"] = 60_000_000
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            self.check()
        self.profile["modulus"]["energy_uj"] += 1
        self.assertEqual(self.check()["energy_uj"], 2)

    def test_rejects_gaps_clock_uncertainty_and_invalid_readings(self):
        for n, change in [(1, dict(seq=2)), (1, dict(lost=1)), (2, dict(resets=1)),
                          (0, dict(ns=1)), (1, dict(ns=0)), (1, dict(ns=500_000_001)),
                          (2, dict(ns=10**9 - 1)), (1, dict(energy_uj=100_000_000)),
                          (0, dict(cpu_core_ns=True)), (1, dict(profile_sha256="ab" * 32)),
                          (0, dict(units="milliseconds"))]:
            self.rows = samples(self.digest)
            self.rows[n].update(change)
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.check()
        for change in [dict(clock_error_ns=1), dict(max_gap_ns=True), dict(cores=0),
                       dict(observer_sha256="a" * 64), dict(kind="synthetic")]:
            self.profile = {**fixture("cd" * 32), **change}
            self.rows = samples(self.digest)
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.check()

    def test_nonzero_start_and_both_endpoints_are_required(self):
        self.profile["start_ns"] = 234
        for row in self.rows:
            row["ns"] += 234
        self.assertEqual(self.check()["energy_uj"], 30_000_000)
        for rows in (self.rows[1:], self.rows[:-1], self.rows + [self.rows[-1]], []):
            self.rows = rows
            with self.assertRaises(ValueError):
                self.check()
