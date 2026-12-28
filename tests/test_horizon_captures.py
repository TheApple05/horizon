"""Exercise the actual CI replay path, including independent raw reducers."""

import json
import unittest

from tools.horizon_proof import captures, frames, residency
from tools.horizon_proof.proof_check import digest

if __package__:
    from . import test_horizon_frames, test_horizon_mapping
else:
    import test_horizon_frames, test_horizon_mapping


class Replay(unittest.TestCase):
    def setUp(self):
        clock = self.clock = test_horizon_mapping.Clock()
        clock.setUp()
        self.addCleanup(clock.doCleanups)
        root = self.root = clock.plan.parent.resolve()
        clock.plan = root / "mapping-plan.jsonl"
        workload = test_horizon_mapping.bind(clock)
        test_horizon_frames.fixture(root)
        # Keep the frame and memory traces fixed while varying the mapping plan.
        spec = root / "profile.json"
        capture = root / "capture.json"
        spec.write_text(json.dumps(dict(json.loads(spec.read_text()), workload_sha256=workload)))
        capture.write_text(json.dumps(dict(json.loads(capture.read_text()), profile_sha256=digest(spec))))
        native = root / "native.csv"
        native.write_text("".join(f"{i},{i * 50000}\n" for i in range(20002)))
        # Synthetic capture-format data local to the test. No fixture is ever
        # registered as hardware evidence.
        result = frames.reduce_frames(root / "profile.json", root)
        profile, events = residency.demo()
        profile.update(kind="capture", run="fixture", duration_ns=10**9)
        profile["gameplay"] = dict(start_ns=0, duration_ns=10**9, host="game", device="game",
                                   workload_sha256=result["workload_sha256"])
        events[0]["profile_sha256"] = residency.profile_hash(profile)
        events[5].update(bytes=190000000, platform_bytes=490000000)
        # Hold both aliases through gameplay, with an overlapping helper copy.
        events = [events[i] for i in (0, 1, 2, 5, 6, 4, 3, 7, 8)]
        for seq, event in enumerate(events):
            event["seq"] = seq
            if seq <= 2:
                event["ns"] = 0
            if seq >= 5:
                event["ns"] = 10**9
        (root / "residency-profile.json").write_text(json.dumps(profile))
        memory = root / "memory.jsonl"
        memory.write_text("".join(json.dumps(event) + "\n" for event in events))
        self.plan = dict(
            workload="W08",
            captures=dict(
                frames=digest(root / "profile.json"),
                mapping=digest(clock.plan),
                residency=digest(root / "residency-profile.json"),
                workload=result["workload_sha256"],
            ),
        )
        self.row = dict(
            host_peak_bytes=490000000,
            device_peak_bytes=300000000,
            combined_peak_bytes_upper=490000000,
            unexplained_bytes=0,
            observed_ns=10**9,
            map_ns_upper=19,
            native_frames=20000,
            missed_ticks=0,
            max_gap_ns_upper=50000,
            min_rolling_native_frames_lower=20000,
            input_to_photon_max_ns=9000001,
            frame_streams_sha256=result["stream_sha256"],
        )
        roles = dict(
            native_frames=native,
            residency=memory,
            mapping=clock.events,
            presentation=root / "capture.json",
            input=root / "inputs.csv",
        )
        self.row["evidence"] = {
            name: dict(file=path.name, sha256=digest(path)) for name, path in roles.items()
        }

    def replay(self):
        captures.replay(self.root, "fixture", self.plan, self.row)

    def test_matched_traces(self):
        self.replay()

    def test_mapping_requires_the_same_world_even_in_the_same_scenario(self):
        clock = self.clock
        for field, value in [("cache", "warm"), ("workload_sha256", "bc" * 32), ("revision", "earlier")]:
            original = clock.scope[field]
            clock.scope[field] = value
            if field == "revision":
                for event in [clock.first, *clock.trace]:
                    event[field] = value
            clock.save()
            self.plan["captures"]["mapping"] = digest(clock.plan)
            self.row["evidence"]["mapping"]["sha256"] = digest(clock.events)
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "mapping"):
                self.replay()
            clock.scope[field] = original

    def test_timing_only_mapping_cannot_support_a_registered_packet(self):
        clock = self.clock
        clock.scope.pop("workload_sha256")
        clock.scope["schema"] = "mapping-1"
        for event in clock.trace:
            event.pop("spans", None)
        self.assertTrue(clock.check()["under_ten_seconds"])
        self.plan["captures"]["mapping"] = digest(clock.plan)
        self.row["evidence"]["mapping"]["sha256"] = digest(clock.events)
        with self.assertRaisesRegex(ValueError, "mapping"):
            self.replay()

    def test_rehashed_present_stream_cannot_hide_a_missed_scanout_period(self):
        test_horizon_frames.bunch_scans(self.root)
        self.row["frame_streams_sha256"]["present"] = digest(self.root / "present.csv")
        with self.assertRaisesRegex(ValueError, "incomplete or missed"):
            self.replay()

    def test_empty_gameplay_after_complete_startup_is_not_coverage(self):
        memory = self.root / "memory.jsonl"
        events = [json.loads(line) for line in memory.read_text().splitlines()]
        for event in events[:-1]:
            event["ns"] = 0
        memory.write_text("".join(json.dumps(event) + "\n" for event in events))
        self.row["evidence"]["residency"]["sha256"] = digest(memory)
        with self.assertRaisesRegex(ValueError, "incomplete gameplay residency"):
            self.replay()

    def test_gameplay_needs_the_frozen_duration_and_lock(self):
        path = self.root / "residency-profile.json"
        profile = json.loads(path.read_text())
        for replacement in ({"duration_ns": 10**9 - 1}, {"workload_sha256": "cd" * 32}):
            modified = dict(profile, gameplay={**profile["gameplay"], **replacement})
            path.write_text(json.dumps(modified))
            self.plan["captures"]["residency"] = digest(path)
            with self.assertRaisesRegex(ValueError, "wrong gameplay"):
                self.replay()

    def test_individually_valid_summaries_must_agree_with_events(self):
        for key in ("map_ns_upper", "combined_peak_bytes_upper", "input_to_photon_max_ns"):
            with self.subTest(key=key):
                self.row[key] -= 1
                with self.assertRaisesRegex(ValueError, key):
                    self.replay()
                self.row[key] += 1

    def test_renumbered_native_trace_cannot_be_paired_with_another_gpu(self):
        path = self.root / "native.csv"
        path.write_text("".join(f"{i + 2},{i * 50000}\n" for i in range(20002)))
        self.row["evidence"]["native_frames"]["sha256"] = digest(path)
        with self.assertRaisesRegex(ValueError, "foreign native"):
            self.replay()

    def test_profiles_cannot_be_chosen_after_measurement(self):
        self.plan["captures"]["frames"] = "bc" * 32
        with self.assertRaisesRegex(ValueError, "changed capture profile"):
            self.replay()

    def test_rewritten_gpu_stream_with_same_retirement_times(self):
        path = self.root / "gpu.csv"
        path.write_text(path.read_text().replace("35000,45000,50000,0", "35001,45000,50000,0", 1))
        with self.assertRaisesRegex(ValueError, "frame streams changed"):
            self.replay()
