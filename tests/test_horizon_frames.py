import contextlib
import hashlib
import io
from itertools import combinations
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tools.horizon_proof import frames


def csv(rows):
    return "".join(",".join(map(str, row)) + "\n" for row in rows)


def fixture(root):
    """A synthetic 20 kHz renderer, 100 Hz scanout and 20 Hz simulation."""
    schedule = csv([(1, 2000000, 1, 1, 10100000)])
    (root / "intents.csv").write_bytes(schedule.encode())
    profile = dict(schema="horizon-frames-1", duration_ns=10**9, present_period_ns=10000000,
                   inputs=1, intents_sha256=hashlib.sha256(schedule.encode()).hexdigest(),
                   workload_sha256=hashlib.sha256(b"fixture").hexdigest())
    (root / "profile.json").write_bytes(json.dumps(profile).encode())
    (root / "capture.json").write_text(json.dumps(dict(
        profile_sha256=hashlib.sha256(json.dumps(profile).encode()).hexdigest(), frames=20000,
        lost_events=0, observer_overhead_ns=1200, clock_error_ns=0)))
    with (root / "render.csv").open("w") as render, (root / "gpu.csv").open("w") as gpu:
        for i in range(20002):
            t = i * 50000
            snapshot = (t - 40000 + 45000000) // 50000000
            render.write(f"{i},{i+8},{i+3},{snapshot},{t-40000},{t-30000},{t-20000},1,1\n")
            gpu.write(f"{i},{i+8},{t-15000},{t-5000},{t},0\n")
    (root / "present.csv").write_text(csv(
        (i, i*200-1, i*200+7, i*10000000-60000, i*10000000-49000, i*10000000)
        for i in range(1, 101)))
    (root / "ticks.csv").write_text(csv(
        (i+1, i*50000000+5000000, i*5+1) for i in range(20)))
    (root / "inputs.csv").write_text(csv([(1, 1000000, 2000000, 1, 101, 1, 10000001)]))


def bunch_scans(root, fourth_ns=30_000_000):
    """Two valid GPU images scan in period 3. Period 4 ends without a scan."""
    path = root / "present.csv"
    rows = path.read_text().splitlines()
    rows[2] = "3,579,587,28940000,28951000,29000000"
    rows[3] = f"4,599,607,29940000,29951000,{fourth_ns}"
    path.write_text("\n".join(rows) + "\n")


class FrameTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.profile = self.root / "profile.json"
        fixture(self.root)

    def result(self):
        return frames.reduce_frames(self.profile, self.root)

    def edit(self, file, index, updates):
        path = self.root / (file + ".csv")
        rows = path.read_text().splitlines()
        if updates is None:
            del rows[index]
        else:
            row = rows[index].split(",")
            for field, value in updates.items():
                row[field] = str(value)
            rows[index] = ",".join(row)
        path.write_text("\n".join(rows) + "\n")

    def test_two_guards_native_present_and_latency_independently(self):
        with contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(frames.main([str(self.profile), str(self.root)]), 0)
        r = json.loads(out.getvalue())
        self.assertEqual(r["status"], "WITHIN_TRACE")
        self.assertEqual(r["min_rolling_native_frames_lower"], 20000)
        self.assertEqual(r["max_gap_ns_upper"], 50000)
        self.assertEqual(r["presents"], 100)
        self.assertEqual(r["dropped_required_presents"], 0)
        self.assertEqual(r["max_scanout_gap_ns"], 10_000_000)
        self.assertEqual(r["ticks"], 20)
        self.assertEqual(r["input_to_photon_max_ns"], 9000001)
        self.assertEqual(r["tick_to_view_max_ns"], 5000000)
        self.assertEqual(r["queries"], {"successful": 20002})
        self.assertEqual(r["fps_lows_lower"]["slowest_1_in_1000"], 20000)

    def test_two_one_ns_misses_survive_high_average(self):
        self.edit("gpu", 2, {4: 100001})
        self.edit("gpu", 3, {4: 150002})
        r = self.result()
        self.assertEqual(r["status"], "MISSED")
        self.assertEqual(r["first_miss"]["frame"], 2)
        self.assertEqual(r["max_gap_ns_upper"], 50001)
        self.assertEqual(r["longest_miss_streak"], 2)
        self.assertEqual(r["rolling_observed"], 20000)

    def test_missing_or_failed_queries_never_become_gpu_time(self):
        for i in range(1, 5):
            self.edit("gpu", i, {2: 0, 3: 0, 5: i})
        r = self.result()
        self.assertEqual(r["status"], "OPEN")
        self.assertIsNone(r["worst"]["gpu_span_ns"])
        self.assertEqual(r["queries"]["successful"], 19998)
        self.assertEqual(r["queries"]["failed"], 1)
        self.assertEqual(r["native_frames"], 20000)

    def test_missing_ids_duplicate_generations_and_incorrect_buffers(self):
        for file, index, changes in [
            ("render", 1, {7: 0}), ("render", 1, {8: 0}), ("render", 1, {2: 3}),
            ("render", 1, {3: 1}), ("gpu", 1, {1: 8}), ("gpu", 1, None),
            ("gpu", 1, {2: 50000}), ("present", 0, {2: 999}), ("present", 0, None),
            ("inputs", 0, {0: 2}), ("inputs", 0, {4: 102}), ("inputs", 0, {6: 3000000}),
            ("ticks", 0, None), ("render", 0, None),
        ]:
            path = self.root / (file + ".csv")
            original = path.read_bytes()
            self.edit(file, index, changes)
            with self.subTest(file=file, changes=changes), self.assertRaises(ValueError):
                self.result()
            path.write_bytes(original)
        self.edit("gpu", 1, {1: 8})
        self.edit("render", 1, {1: 8})
        with self.assertRaisesRegex(ValueError, "duplicate buffer"):
            self.result()

    def test_response_order_includes_photons_within_and_across_scanouts(self):
        for tick, frame, pid in [(1, 101, 1), (2, 1101, 6)]:
            sample = (tick - 1) * 50_000_000 + 3_000_000
            first = pid * 10_000_000 + 2
            schedule = csv([(1, 2_000_000, 1, 1, first + 1),
                            (2, sample, tick, pid, first + 1)]).encode()
            (self.root / "intents.csv").write_bytes(schedule)
            plan = json.loads(self.profile.read_bytes())
            plan.update(inputs=2, intents_sha256=hashlib.sha256(schedule).hexdigest())
            self.profile.write_bytes(json.dumps(plan).encode())
            header = self.root / "capture.json"
            capture = json.loads(header.read_bytes())
            capture.update(profile_sha256=hashlib.sha256(self.profile.read_bytes()).hexdigest())
            header.write_bytes(json.dumps(capture).encode())
            # Both markers follow their scans, meet their deadlines and keep
            # the same worst latency. Only the last case reverses the actions.
            for delta in (1, 0, -1):
                with self.subTest(tick=tick, delta=delta):
                    (self.root / "inputs.csv").write_text(csv([
                        (1, 1_000_000, 2_000_000, 1, 101, 1, first),
                        (2, sample - 1_000_000, sample, tick, frame, pid, first + delta),
                    ]))
                    if delta < 0:
                        with self.assertRaisesRegex(ValueError, "reordered photon"):
                            self.result()
                    else:
                        result = self.result()
                        self.assertEqual(result["status"], "WITHIN_TRACE")
                        self.assertEqual(result["input_to_photon_max_ns"], first - 1_000_000)

    def test_late_sample_and_scanout(self):
        self.edit("inputs", 0, {2: 2000001})
        self.edit("present", 1, {5: 20000001})
        r = self.result()
        self.assertEqual(r["status"], "MISSED")
        self.assertEqual((r["late_inputs"], r["avoidable_delay_ns"], r["late_presents"]), (1, 1, 1))
        self.assertEqual(r["dropped_required_presents"], 1)

    def test_two_scans_in_one_period_cannot_cover_an_empty_period(self):
        bunch_scans(self.root)
        result = self.result()
        self.assertEqual(result["status"], "MISSED")
        self.assertEqual((result["presents"], result["late_presents"]), (100, 0))
        self.assertEqual(result["max_scanout_gap_ns"], 20_000_000)
        self.assertEqual(result["dropped_required_presents"], 1)
        self.assertEqual(result["min_rolling_native_frames_lower"], 20_000)
        # A single ns after the previous deadline belongs to the next period.
        bunch_scans(self.root, 30_000_001)
        result = self.result()
        self.assertEqual(result["status"], "WITHIN_TRACE")
        self.assertEqual(result["dropped_required_presents"], 0)

    def test_final_empty_period_is_counted_without_a_following_scan(self):
        self.edit("present", 98, {1: 19779, 2: 19787, 3: 988940000, 4: 988951000, 5: 989000000})
        self.edit("present", 99, {1: 19799, 2: 19807, 3: 989940000, 4: 989951000, 5: 990000000})
        result = self.result()
        self.assertEqual(result["status"], "MISSED")
        self.assertEqual(result["dropped_required_presents"], 1)

    def test_every_three_scan_schedule_with_a_partial_tail(self):
        # Compare the streaming count to a direct search of all three complete
        # periods. A scan in the final two ns cannot cover any of them.
        for times in combinations(range(1, 12), 3):
            files = {key: iter(()) for key in ("ticks", "inputs", "intents")}
            files["present"] = ((i, i, i, t, t, t) for i, t in enumerate(times, 1))
            response = frames.Response(files, period=3)
            for i, t in enumerate(times, 1):
                response.display(i, i, t - 1, t, duration=11)
            response.finish(duration=11, inputs=0)
            empty = sum(not any(start < t <= start + 3 for t in times) for start in (0, 3, 6))
            self.assertEqual(response.counters["dropped_required_presents"], empty, times)

    def test_skipped_tick_cannot_redefine_its_own_deadline(self):
        # Show only old images on scans 6..10. Tick 2's first physical
        # view at 110 ms would follow the publication of tick 3 at 105 ms.
        for pid in range(6, 11):
            self.edit("present", pid - 1, {1: 1000 + pid, 2: 1008 + pid})
        self.edit("present", 10, {1: 2099, 2: 2107})
        with self.assertRaisesRegex(ValueError, "after replacement"):
            self.result()
        self.edit("ticks", 1, {2: 11})
        self.edit("ticks", 2, {2: 12})
        with self.assertRaisesRegex(ValueError, "invalid tick opportunity"):
            self.result()

    def test_late_tick_visible_before_replacement_counts_as_a_miss(self):
        self.edit("present", 5, {1: 1100, 2: 1108})
        result = self.result()
        self.assertEqual(result["status"], "MISSED")
        self.assertEqual(result["late_tick_views"], 1)
        self.assertEqual(result["avoidable_delay_ns"], 10_000_000)
        self.edit("ticks", 1, {2: 7})
        with self.assertRaisesRegex(ValueError, "invalid tick opportunity"):
            self.result()

    def test_missing_events_and_untrusted_timing(self):
        path = self.root / "capture.json"
        state = json.loads(path.read_text())
        path.write_text(json.dumps(dict(state, lost_events=1)))
        with self.assertRaisesRegex(ValueError, "trace losses"):
            self.result()
        path.write_text(json.dumps(dict(state, clock_error_ns=2)))
        r = self.result()
        self.assertEqual(r["status"], "OPEN")
        self.assertIsNone(r["min_rolling_native_frames_lower"])
        self.assertEqual(r["max_gap_ns_upper"], 50004)
        path.write_text(json.dumps(state))
        self.edit("inputs", 0, None)
        with self.assertRaises(ValueError):
            self.result()

    def test_truncated_tick_and_missing_last_guard(self):
        self.edit("ticks", -1, None)
        with self.assertRaises(ValueError):
            self.result()
        fixture(self.root)
        self.edit("render", -1, None)
        self.edit("gpu", -1, None)
        with self.assertRaisesRegex(ValueError, "final guard"):
            self.result()

    def test_retiring_old_samples_cannot_move_the_tick_deadline(self):
        # Drain old camera samples into a 20 kHz stream. GPU completion and
        # scanout remain punctual but the 55 ms tick is hidden until 100 ms.
        path = self.root / "render.csv"
        rows = path.read_text().splitlines()
        for offset in range(800):
            frame = rows[1101 + offset].split(",")
            frame[3:5] = ["1", str(54_960_020 + offset * 20)]
            rows[1101 + offset] = ",".join(frame)
        path.write_text("\n".join(rows) + "\n")
        self.edit("ticks", 1, {2: 10})
        result = self.result()
        self.assertEqual(result["rolling_observed"], 20000)
        self.assertEqual(result["tick_to_view_max_ns"], 45_000_000)
        self.assertEqual(result["status"], "MISSED")
        self.assertEqual(result["late_tick_views"], 1)
        self.assertEqual(result["avoidable_delay_ns"], 40_000_000)
        self.assertEqual(result["camera_to_retire_max_ns"], 40_024_000)

    def test_published_tick_budget_on_display_boundary(self):
        period = 1_000_000
        for delta, late in [(-1, 1), (0, 1), (1, 0)]:
            ready = period - frames.BUDGET + delta
            files = dict(ticks=iter([(1, ready, 2)]), inputs=iter(()),
                         present=iter([(1, 1, 1, 5, 6, period),
                                       (2, 2, 2, period, period, 2 * period)]))
            state = frames.Response(files, period)
            state.display(1, 1, 4, 8, 2 * period)
            state.sample(2, ready, 1, period + 1)
            state.display(2, 2, period, period + 1, 2 * period)
            self.assertEqual(state.counters["late_tick_views"], late, delta)
            self.assertEqual(state.counters["avoidable_delay_ns"], late * period, delta)

    def test_guard_frames_must_use_the_snapshot_at_sample_time(self):
        self.edit("render", 0, {3: 20})
        with self.assertRaisesRegex(ValueError, "snapshot"):
            self.result()
        self.edit("render", 0, {3: 0})
        self.edit("render", -1, {3: 0, 4: 999_999_999})
        with self.assertRaisesRegex(ValueError, "snapshot"):
            self.result()


if __name__ == "__main__":
    unittest.main()
