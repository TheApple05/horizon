"""Cross-host parity evidence. All harnesses and state live in a temporary tree."""
import contextlib
import io
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest import mock
import uuid
import zipfile

from tools import parity_inventory as audit

parity = audit.parity
REAL_TOOLS = parity.ROOT / "tools"


class ParityInventoryTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.tools = self.root / "tools"
        self.tools.mkdir()
        local = self.root / ".local"
        state = local / "parity-runner"
        patch = mock.patch.multiple(parity, ROOT=self.root, LOCAL=local, STATE_DIR=state, STATE=state / "state.json",
                                    SHARDS={}, SHARED=local / "parity-shared")
        patch.start()
        self.addCleanup(patch.stop)
        (self.root / "research-lock.json").write_text('{"minecraft": {"version": "fixture"}}')
        (self.root / "Cargo.lock").write_text("")
        (self.tools / "test_alpha_parity.py").write_text(
            'PARITY_SHARDS = 2\nimport os\nassert os.environ["PARITY_SHARD"] in ("1/2", "2/2")\n')
        (self.tools / "test_manual_parity.py").write_text("pass\n")
        (self.tools / "parity_hosts.json").write_text(json.dumps({
            "default": [], "hosts": {"small": {"exclude": {"alpha": "too large"}}},
            "linux_only": {"manual": "Linux only"}, "named_only": {"manual": "nightly"},
        }))
        self.batch = audit.plan()

    def fake_references(self):
        game = parity.LOCAL / "minecraft" / "fixture"
        jars = game / "jars"
        jars.mkdir(parents=True)
        (jars / "client.jar").write_bytes(b"fixture client")
        server = jars / "server-game.jar"
        server.write_bytes(b"fixture server")
        with zipfile.ZipFile(jars / "server.jar", "w") as archive:
            archive.writestr("META-INF/versions.list", audit.lab.digest(server, "sha256") + "\tfixture\tgame.jar\n")
            archive.writestr("META-INF/versions/game.jar", server.read_bytes())
        (game / "manifest.json").write_text('{"id":"fixture"}')
        paths = {"client": jars / "client.jar", "server": server}
        (game / "prepared.json").write_text(json.dumps({
            "version": "fixture", "jars": {k: str(p.relative_to(self.root)) for k, p in paths.items()}}))
        (self.root / "research-lock.json").write_text(json.dumps({"minecraft": {
            "version": "fixture", "manifest_sha1": audit.lab.digest(game / "manifest.json", "sha1"),
            "client_sha1": audit.lab.digest(jars / "client.jar", "sha1"),
            "server_sha1": audit.lab.digest(jars / "server.jar", "sha1")}}))
        return server

    def report(self, host="full", platform="linux", only=None):
        run = uuid.uuid4().hex
        selected, skipped = audit.selection(self.batch, host, platform, only or [])
        timestamp = self.batch["created"]
        rows = {n: {"host": host, "status": "pass", "key": "a" * 64, "current_key": "a" * 64,
                    "finished": timestamp, "log_sha256": "f" * 64, "skipped_run": False} for n in selected}
        return {"plan": audit.digest(self.batch), "run": run, "host": host, "platform": platform,
                "start": timestamp, "end": timestamp, "only": only or [], "fresh": True, "returncode": 0,
                "marker": {"run": run, "failed": []}, "records": rows, "environment": "b" * 64,
                "selected": selected, "skipped": skipped, "passes": list(selected), "failures": []}

    def test_required_shards_include_manual_and_excluded(self):
        self.assertEqual(self.batch["scripts"], 2)
        self.assertEqual(self.batch["shards"], {"alpha#1": "1/2", "alpha#2": "2/2"})
        self.assertEqual(self.batch["named_only"], ["manual"])
        self.assertEqual(audit.reconcile(self.batch, [])["missing"], ["alpha#1", "alpha#2", "manual"])
        small = self.report("small")
        mac = self.report("large", "darwin")
        self.assertEqual(small["skipped"], {"alpha#1": "too large", "alpha#2": "too large"})
        self.assertEqual(mac["skipped"], {"manual": "Linux only"})
        self.assertEqual(audit.reconcile(self.batch, [mac])["missing"], ["manual"])
        self.assertTrue(audit.reconcile(self.batch, [small, mac])["complete"])
        small["skipped"] = {}
        with self.assertRaisesRegex(ValueError, "exclusions"):
            audit.reconcile(self.batch, [small, mac])

    def test_base_expands_and_duplicate_pass_cannot_cover_another_shard(self):
        self.assertEqual(self.report(only=["alpha"])["selected"], ["alpha#1", "alpha#2"])
        runs = [self.report(only=["alpha#1", "manual"]), self.report(only=["alpha#1"])]
        self.assertEqual(audit.reconcile(self.batch, runs)["missing"], ["alpha#2"])
        with self.assertRaisesRegex(ValueError, "duplicate run"):
            audit.reconcile(self.batch, [runs[0], runs[0]])
        with self.assertRaisesRegex(ValueError, "unknown harness"):
            self.report(only=["alpha#3"])

    def test_runner_missing_shard_parser_cannot_shrink_the_inventory(self):
        with mock.patch.object(parity, "harness_settings", return_value={}):
            with self.assertRaisesRegex(ValueError, "discovery disagrees"):
                audit.plan()

    def test_prepared_server_must_match_pinned_bundle_before_any_harness_starts(self):
        server = self.fake_references()
        server.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "wrong prepared server"):
            audit.collect(audit.plan(), ["alpha"])
        self.assertFalse(parity.STATE_DIR.exists())

    def test_fresh_pass_cannot_hide_a_previous_failure_or_reuse(self):
        for patch in ({"fresh": False}, {"marker": None}, {"returncode": 1}, {"failures": ["alpha#1"]},
                      {"passes": ["alpha#1", "alpha#1", "alpha#2", "manual"]}, {"passes": ["alpha#1"]},
                      {"passes": ["alpha#1", "alpha#2", "manual", "extra"]}, {"records": {}}):
            with self.subTest(patch=patch):
                bad = dict(self.report(), **patch)
                result = audit.reconcile(self.batch, [bad, self.report()])
                self.assertFalse(result["complete"])
                self.assertTrue(result["issues"])

    def test_reject_stale_and_foreign_results(self):
        for patch in ({"status": "fail"}, {"host": "other"}, {"key": None}, {"current_key": "c" * 64},
                      {"finished": self.batch["created"] - 1}, {"flaky": True}, {"shared": True},
                      {"retried": "known flaky"}, {"log_sha256": ""}, {"skipped_run": True}):
            with self.subTest(patch=patch):
                run = self.report()
                run["records"]["manual"].update(patch)
                self.assertFalse(audit.reconcile(self.batch, [run])["complete"])
        with self.assertRaisesRegex(ValueError, "unrelated"):
            audit.reconcile(audit.plan(), [self.report()])

    def test_snapshot_detects_unkeyed_same_size_and_mtime_change(self):
        path = self.tools / "test_manual_parity.py"
        stat = path.stat()
        path.write_text("True\n")
        os.utime(path, ns=(stat.st_atime_ns, stat.st_mtime_ns))
        with self.assertRaisesRegex(ValueError, "stale"):
            audit.reconcile(self.batch, [self.report()])

    def test_cli_distinguishes_missing_coverage_duplicate_fields_and_success(self):
        plan, report = self.root / "plan.json", self.root / "host.json"
        plan.write_text(json.dumps(self.batch))
        output = io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(audit.main(["check", str(plan)]), 1)
            self.assertEqual(len(json.loads(output.getvalue())["missing"]), 3)
            report.write_text('{"run":"a","run":"b"}')
            self.assertEqual(audit.main(["check", str(plan), str(report)]), 2)
            report.write_text(json.dumps(self.report()))
            self.assertEqual(audit.main(["check", str(plan), str(report)]), 0)

    @unittest.skipUnless(os.name == "posix", "fixture uses a shell stub for cargo metadata")
    def test_real_runner_traces_keys_and_passes_for_both_synthetic_shards(self):
        for source in ("parity.py", "parity_reach.py", "file_lock.py"):
            shutil.copy(REAL_TOOLS / source, self.tools)
        self.fake_references()
        (self.tools / "test_silent_parity.py").write_text("print('SKIP: no mod oracles')\n")
        for name in ("cargo", "rustc", "java", "javac"):
            stub = self.root / name
            stub.write_text('#!/bin/sh\necho \'{"packages": []}\'\n')
            stub.chmod(0o755)
        batch = audit.plan()
        with mock.patch.dict(os.environ, {"PATH": str(self.root), "PARITY_SHARED": str(parity.SHARED)}), \
                contextlib.redirect_stderr(io.StringIO()):
            report = audit.collect(batch, ["alpha"], jobs=1)
            silent = audit.collect(batch, ["silent"], jobs=1)
        self.assertEqual(audit.review(batch, report), ([], ["alpha#1", "alpha#2"]))
        self.assertEqual(silent["passes"], ["silent"])
        self.assertEqual(silent["returncode"], 0)
        result = audit.reconcile(batch, [report, silent])
        self.assertEqual(result["missing"], ["manual", "silent"])
        self.assertIn("harness skipped", result["issues"][0])
