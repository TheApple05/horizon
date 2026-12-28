"""Launch a tiny synthetic renderer in separate processes and replay its observations."""

import contextlib
import io
import json
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

from tools.horizon_proof import workload as lock


# This fixture exercises the lock and observer protocol without requiring game assets.
CLIENT = """import json
from pathlib import Path
settings = json.loads(Path("settings.json").read_text())
for step in Path("steps.txt").read_text().splitlines():
    print(json.dumps(dict(ns=int(step), actual=settings)))
"""

OBSERVER = """import hashlib, json, subprocess, sys
from pathlib import Path
run = json.loads(Path("run.json").read_text())
client = Path(run["build"]["binary"])
digest = lambda path: hashlib.sha256(path.read_bytes()).hexdigest()
print(json.dumps(dict(seq=0, ns=0, op="start", run=run["run"], role=run["role"],
                      lock_sha256=run["lock_sha256"], binary_sha256=digest(client),
                      device=run["device"])))
output = subprocess.check_output([sys.executable, "-B", str(client)], text=True)
for n, line in enumerate(output.splitlines(), 1):
    print(json.dumps(dict(seq=n, op="frame", **json.loads(line))))
print(json.dumps(dict(seq=n+1, ns=30, op="end", frames=n, losses=0,
                      inputs_sha256=digest(Path("steps.txt")))))
"""


def write(path, value):
    path.write_text(json.dumps(value))


class Workloads(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.spec = self.root / "fixture"
        self.spec.mkdir()
        self.lock = self.root / "review.json"
        files = dict(observer="observer.py", reference="reference.bin", scenario="scene.txt",
                     inputs="steps.txt", settings="settings.json", mods="mods", packs="packs",
                     world="world", world_manifest="world.jsonl")
        for folder in ["world", "packs", "mods", "cache"]:
            (self.spec / folder).mkdir()
        for f in ["world/state", "mods/test.mod", "mods/a.mod", "reference.bin", "world.jsonl", "scene.txt"]:
            (self.spec / f).write_text(f)
        (self.spec / "observer.py").write_text(OBSERVER)
        (self.spec / "steps.txt").write_text("10\n20\n")
        settings = dict(framebuffer=[1920, 1080], near_chunks=16, far_chunks=1024,
                        detail="full", render_scale_permille=1000, vsync=False,
                        fps_cap=0, frame_generation=False)
        write(self.spec / "settings.json", settings)
        builds = {}
        for role, commit in [("base", "ab" * 20), ("candidate", "cd" * 20)]:
            binary = role + ".py"
            source = role + ".src"
            (self.spec / binary).write_text(CLIENT + "#" + role)
            (self.spec / source).write_text(role)
            builds[role] = dict(commit=commit, binary=binary, source=source)
        device = {k: k for k in lock.DEVICE.split()}
        device["ram_bytes"] = 4000000000
        self.data = dict(schema="horizon-workload-1", cell="test", scenario="W08", duration_ns=30,
                         device=device, files=files, builds=builds, cache=dict(state="cold", snapshot="cache"),
                         settings=dict(settings, requested_near_chunks=16, requested_far_chunks=1024))
        write(self.spec / "spec.json", self.data)
        self.digest = lock.freeze(self.spec / "spec.json", self.lock)

    def launch(self, name, role="base"):
        root = self.root / name
        shutil.copytree(self.spec, root)
        run = self.data.copy()
        build = run.pop("builds")[role]
        run.update(schema="horizon-replay-1", run=name, role=role, build=build,
                   lock_sha256=self.digest, observations="frames.jsonl")
        write(root / "run.json", run)
        raw = subprocess.check_output([sys.executable, "-B", "observer.py"], cwd=root)
        (root / "frames.jsonl").write_bytes(raw)
        return root / "run.json"

    def test_independent_repeat_then_predeclared_contrast(self):
        first, second = self.launch("trial1"), self.launch("trial2")
        with contextlib.redirect_stdout(io.StringIO()) as output:
            self.assertEqual(lock.main(["compare", str(self.lock), str(first), str(second)]), 0)
        result = json.loads(output.getvalue())
        self.assertEqual(result["mode"], "repeat")
        self.assertEqual([r["frames"] for r in result["runs"]], [2, 2])
        self.assertNotEqual(*[r["observation_sha256"] for r in result["runs"]])
        other = self.launch("trial3", "candidate")
        self.assertEqual(lock.compare(self.lock, first, other, True)["mode"], "contrast")
        for a, b, contrast in [(first, first, False), (first, second, True), (first, other, False)]:
            with self.assertRaises(ValueError):
                lock.compare(self.lock, a, b, contrast)

    def test_one_changed_frame_and_dropped_measurements_are_rejected(self):
        run = self.launch("trial")
        raw = run.parent / "frames.jsonl"
        original = raw.read_text().splitlines()
        for field, value in [("framebuffer", [1280, 720]), ("far_chunks", 128), ("near_chunks", 8),
                             ("detail", "reduced"), ("render_scale_permille", 500),
                             ("frame_generation", True), ("vsync", 0), ("fps_cap", 60)]:
            rows = list(map(json.loads, original))
            rows[2]["actual"][field] = value
            raw.write_text("\n".join(map(json.dumps, rows)))
            with self.subTest(field=field), self.assertRaises(ValueError):
                lock.verify(self.lock, run)
        for index, changes in [(0, dict(binary_sha256="0" * 64)), (0, dict(device={})),
                               (1, dict(seq=0)), (2, dict(ns=9)), (3, dict(losses=1)),
                               (3, dict(inputs_sha256="0" * 64)), (3, dict(ns=29))]:
            rows = list(map(json.loads, original))
            rows[index].update(changes)
            raw.write_text("\n".join(map(json.dumps, rows)))
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                lock.verify(self.lock, run)
        raw.write_text("\n".join(original[:-1]))
        with self.assertRaisesRegex(ValueError, "missing end"):
            lock.verify(self.lock, run)

    def test_file_content_and_prelaunch_cache_drift(self):
        run = self.launch("trial")
        for item in ["world/state", "world.jsonl", "mods/test.mod", "observer.py", "scene.txt",
                     "steps.txt", "base.py", "base.src", "reference.bin", "settings.json"]:
            path = run.parent / item
            before = path.read_bytes()
            path.write_bytes(before + b"!")
            with self.subTest(item=item), self.assertRaises(ValueError):
                lock.verify(self.lock, run)
            path.write_bytes(before)
        for item in ["cache/hidden", "packs/new", "world/new", "mods/disabled"]:
            path = run.parent / item
            path.write_bytes(b"x")
            with self.subTest(item=item), self.assertRaises(ValueError):
                lock.verify(self.lock, run)
            path.unlink()
        self.assertEqual(lock.verify(self.lock, run)["frames"], 2)

    def test_declaration_drift_and_untrusted_paths(self):
        run = self.launch("trial")
        original = run.read_text()
        for field, change in [("settings", dict(requested_far_chunks=64)), ("cache", dict(state="warm")),
                              ("build", dict(commit="ef" * 20)), ("device", dict(driver="new")),
                              ("files", dict(inputs="../fixture/steps.txt"))]:
            row = json.loads(original)
            row[field].update(change)
            write(run, row)
            with self.subTest(change=change), self.assertRaises(ValueError):
                lock.verify(self.lock, run)
        for field, value in [("scenario", "W09"), ("cell", "different"), ("duration_ns", 31),
                             ("role", "candidate"), ("lock_sha256", "ab" * 32)]:
            write(run, dict(json.loads(original), **{field: value}))
            with self.subTest(field=field), self.assertRaises(ValueError):
                lock.verify(self.lock, run)
        with self.assertRaises(FileExistsError):
            lock.freeze(self.spec / "spec.json", self.lock)
        with self.assertRaisesRegex(ValueError, "duplicate"):
            lock.parse('{"cell":"a","cell":"b"}')

    def test_warm_cache_snapshot_is_immutable_between_repeat_runs(self):
        self.data["cache"]["state"] = "warm"
        (self.spec / "cache" / "resident").write_bytes(b"known")
        write(self.spec / "spec.json", self.data)
        self.lock = self.root / "warm.json"
        self.digest = lock.freeze(self.spec / "spec.json", self.lock)
        a, b = self.launch("a"), self.launch("b")
        self.assertEqual(lock.compare(self.lock, a, b)["mode"], "repeat")
        (b.parent / "cache" / "resident").write_bytes(b"other")
        with self.assertRaisesRegex(ValueError, "drift in cache"):
            lock.compare(self.lock, a, b)


if __name__ == "__main__":
    unittest.main()
