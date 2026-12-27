"""Synthetic collector traces test the evidence checker. No game or Java run is implied."""
import gzip
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib

from tools import anvil_dump, lod_replay_audit as replay


def digest(data):
    return hashlib.sha256(data).hexdigest()


def world(folder, value):
    """Minimal compressed NBT in both level.dat and chunk (-1,0), slot 31."""
    level = gzip.compress(b"\x0a\0\0\x0a\0\x04Data\x03\0\x04Time\0\0\0\x20\0\0", mtime=0)
    chunk = (b"\x0a\0\0\x03\0\x04xPos\xff\xff\xff\xff\x03\0\x04zPos\0\0\0\0"
             b"\x03\0\x05Block" + struct.pack(">i", value) + b"\0")
    payload = zlib.compress(chunk)
    region = bytearray(3 * 4096)
    struct.pack_into(">I", region, 31 * 4, (2 << 8) | 1)
    struct.pack_into(">IB", region, 8192, len(payload) + 1, 2)
    region[8197:8197 + len(payload)] = payload
    (folder / "region").mkdir(parents=True, exist_ok=True)
    (folder / "level.dat").write_bytes(level)
    (folder / "region/r.-1.0.mca").write_bytes(region)
    # Independently encode the three expected entries in the workload tree format.
    lines = [f'["level.dat", "{digest(level)}"]', '["region", "directory"]',
             f'["region/r.-1.0.mca", "{digest(region)}"]']
    return digest(("horizon-tree-1\n" + "\n".join(lines) + "\n").encode())


class Replay(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.plan = self.root / "plan.json"
        common = dict(schema="lod-replay-1", reference_sha256=digest((replay.ROOT / "research-lock.json").read_bytes()),
                      workload_sha256=digest(b"generated inputs"))
        candidate = digest(b"synthetic candidate")
        pins = {}
        lod = {}
        for route in ("integrated", "lan", "dedicated"):
            lod[route] = dict(distance=32, effective_distance=32 if route == "integrated" else 16,
                              source="integrated" if route == "integrated" else "server")
            for mode in ("vanilla", "off", "on"):
                folder = self.root / route / mode
                header = dict(common, mode=mode, route=route, run=f"synthetic-{route}-{mode}")
                if mode != "vanilla":
                    header.update(candidate_sha256=candidate, vanilla_sha256=pins[route])
                rows = [header]
                for tick, kinds in [(32, "tick input rng collision interaction light chunk network save visual"),
                                    (33, "tick reopen visual")]:
                    for kind in kinds.split():
                        seq = len(rows) - 1
                        value = digest(f"generated {route} {tick} {kind}".encode())
                        if kind == "save":
                            value = world(folder / f"save-{seq}", 42)
                        elif kind == "visual":
                            rgba = bytes([tick, 2, 3, 255]) * 2
                            (folder / f"visual-{seq}.rgba").write_bytes(rgba)
                            value = digest(rgba)
                        rows.append(dict(seq=seq, tick=tick, kind=kind, sha256=value))
                        if kind == "tick" and mode != "vanilla":
                            rows[-1]["lod"] = (dict(lod[route], active_tiles=8, resident_quads=32) if mode == "on"
                                               else dict(distance=0, effective_distance=0, source="none",
                                                         active_tiles=0, resident_quads=0))
                self.write(folder, rows)
                if mode == "vanilla":
                    pins[route] = digest((folder / "events.jsonl").read_bytes())
        self.settings = dict(common, first_tick=32, ticks=2, framebuffer=[2, 1],
                             candidate_sha256=candidate, vanilla_sha256=pins, lod=lod)
        self.plan.write_text(json.dumps(self.settings))
        self.on = self.root / "dedicated/on"

    def write(self, folder, rows):
        (folder / "events.jsonl").write_bytes(b"".join((json.dumps(row) + "\n").encode() for row in rows))

    def read(self, folder):
        return [json.loads(line) for line in (folder / "events.jsonl").read_bytes().splitlines()]

    def check(self):
        return replay.audit(self.plan, self.root)

    def cli(self, status, *args):
        result = subprocess.run([sys.executable, "-B", replay.__file__, *args], text=True, capture_output=True)
        self.assertEqual(result.returncode, status, result)
        return json.loads(result.stdout) if status != 2 else result.stderr

    def test_complete_matrix_and_actual_save_payload(self):
        report = self.cli(0, "check", self.plan, self.root)
        self.assertEqual(report["pairs_checked"], 9)
        self.assertTrue(report["matched"])
        self.assertEqual(report["routes"]["lan"]["off"]["events"], 13)
        self.assertEqual(report["routes"]["integrated"]["vanilla"]["counts"]["visual"], 2)
        save = self.on / "save-8"
        snapshot = self.cli(0, "save", save)
        self.assertEqual(snapshot["sha256"], self.read(self.on)[9]["sha256"])
        self.assertEqual(snapshot["chunks"], 1)
        self.assertEqual(snapshot["full_chunks"], 0)
        self.assertEqual(snapshot["unknown_status_chunks"], 1)
        self.assertEqual(snapshot["status_errors"], {"missing_or_invalid_status": 1})
        self.assertEqual(anvil_dump.read_named(gzip.decompress((save / "level.dat").read_bytes()))["Data"]["Time"], 32)
        region = (save / "region/r.-1.0.mca").read_bytes()
        loaded = anvil_dump.read_named(zlib.decompress(region[8197:]))
        self.assertEqual(loaded, {"xPos": -1, "zPos": 0, "Block": 42})

    def test_earliest_divergence_across_routes_and_candidate_pair(self):
        for folder, seq in [(self.root / "integrated/off", 11), (self.root / "lan/on", 7), (self.on, 2)]:
            rows = self.read(folder)
            rows[seq + 1]["sha256"] = digest(b"drift")
            self.write(folder, rows)
        result = self.cli(1, "check", self.plan, self.root)
        first = result["first_mismatch"]
        self.assertEqual((first["tick"], first["seq"], first["route"], first["expected"]["kind"]),
                         (32, 2, "dedicated", "rng"))
        self.assertEqual(len(result["first_per_failed_pair"]), 6)

    def test_agreeing_horizon_runs_cannot_override_java(self):
        for folder in [self.on, self.on.parent / "off"]:
            rows = self.read(folder)
            rows[4]["sha256"] = digest(b"shared collision error")
            self.write(folder, rows)
        report = self.check()
        self.assertEqual({p["right"] for p in report["first_per_failed_pair"]}, {"off", "on"})
        self.assertEqual(report["first_mismatch"]["expected"]["kind"], "collision")

    def test_same_tick_reordering_is_a_mismatch(self):
        rows = self.read(self.on)
        rows[5], rows[6] = rows[6], rows[5]
        rows[5]["seq"], rows[6]["seq"] = 4, 5
        self.write(self.on, rows)
        first = self.check()["first_mismatch"]
        self.assertEqual(first["expected"]["kind"], "interaction")
        self.assertEqual(first["observed"]["kind"], "light")

    def test_changed_frame_and_save_require_real_bytes_and_still_disagree(self):
        rows = self.read(self.on)
        image = self.on / "visual-9.rgba"
        image.write_bytes(b"changed!")
        with self.assertRaisesRegex(ValueError, "visual digest"):
            self.check()
        rows[10]["sha256"] = digest(image.read_bytes())
        self.write(self.on, rows)
        self.assertEqual(self.check()["first_mismatch"]["expected"]["kind"], "visual")
        changed = world(self.on / "save-8", 43)
        with self.assertRaisesRegex(ValueError, "save digest"):
            self.check()
        rows[9]["sha256"] = changed
        self.write(self.on, rows)
        self.assertEqual(self.check()["first_mismatch"]["expected"]["kind"], "save")
        (self.on / "save-8/region/r.-1.0.mca").write_bytes(b"short")
        with self.assertRaisesRegex(ValueError, "invalid Anvil"):
            self.check()

    def test_sparse_or_malformed_evidence_never_matches(self):
        original = self.read(self.on)
        for index, key, value in [(0, "mode", "off"), (0, "run", "synthetic-lan-on"),
                                  (0, "workload_sha256", digest(b"changed inputs")),
                                  (0, "candidate_sha256", digest(b"different binary")),
                                  (0, "reference_sha256", digest(b"wrong version")),
                                  (0, "vanilla_sha256", self.settings["vanilla_sha256"]["lan"]),
                                  (1, "tick", 31), (2, "seq", True), (4, "kind", "input"),
                                  (10, "kind", "rng"), (12, "kind", "chunk"), (3, "sha256", "0" * 64)]:
            rows = [dict(row) for row in original]
            rows[index][key] = value
            self.write(self.on, rows)
            with self.subTest(index=index, key=key), self.assertRaises(ValueError):
                self.check()
        self.write(self.on, original[:-3])
        self.assertIn("truncated", self.cli(2, "check", self.plan, self.root))

    def test_toggling_a_label_cannot_substitute_for_measured_lod(self):
        rows = self.read(self.on)
        for event in rows[1:]:
            if event["kind"] == "tick":
                event["lod"]["active_tiles"] = 0
        self.write(self.on, rows)
        with self.assertRaisesRegex(ValueError, "no active LOD"):
            self.check()
        rows[1]["lod"].update(active_tiles=8, effective_distance=1)
        self.write(self.on, rows)
        with self.assertRaisesRegex(ValueError, "wrong LOD"):
            self.check()
        folder = self.root / "integrated/off"
        rows = self.read(folder)
        rows[1]["lod"]["resident_quads"] = 1
        self.write(folder, rows)
        with self.assertRaisesRegex(ValueError, "wrong LOD"):
            self.check()

    def test_pinned_oracle_and_frozen_tick_range(self):
        folder = self.root / "lan/vanilla"
        rows = self.read(folder)
        rows[8]["sha256"] = digest(b"rewritten packet")
        self.write(folder, rows)
        with self.assertRaisesRegex(ValueError, "unpinned vanilla"):
            self.check()
        self.plan.write_text(json.dumps(dict(self.settings, ticks=3)))
        with self.assertRaisesRegex(ValueError, "truncated"):
            self.check()
        self.plan.write_text(json.dumps(dict(self.settings, reference_sha256=digest(b"old lock"))))
        with self.assertRaisesRegex(ValueError, "stale research"):
            self.check()

    def test_missing_lane_duplicate_fields_and_linked_artifact_fail_closed(self):
        path = self.on / "events.jsonl"
        data = path.read_bytes()
        path.unlink()
        with self.assertRaises(OSError):
            self.check()
        path.write_bytes(data.replace(b'"tick": 32', b'"tick": 32, "tick": 32', 1))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            self.check()
        path.write_bytes(data)
        frame = self.on / "visual-9.rgba"
        frame.unlink()
        try:
            frame.symlink_to(self.on.parent / "off/visual-9.rgba")
        except OSError:
            self.skipTest("symlinks unavailable")
        with self.assertRaisesRegex(ValueError, "linked"):
            self.check()
