"""Generated review files only. Check the packet boundary before replay."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from tools.horizon_proof import packet_files, proof_check, registry
from tools.horizon_proof.proof_check import digest

if __package__:
    from . import test_horizon_captures, test_horizon_review_receipts
else:
    import test_horizon_captures, test_horizon_review_receipts


class Packet(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.packet = self.root / packet_files.ROOT / "example"
        self.packet.mkdir(parents=True)
        review = self.review = test_horizon_review_receipts.ReviewReceipts()
        capture = test_horizon_captures.Replay()
        for test, name in ((review, "review"), (capture, "run")):
            test.setUp()
            self.addCleanup(test.doCleanups)
            shutil.copytree(test.root, self.packet / name)
        self.refs = {}
        for refs, prefix in ((review.summary["evidence"], "review"), (capture.row["evidence"], "run")):
            for key, ref in refs.items():
                self.refs[key] = dict(ref, file=prefix + "/" + ref["file"])
        self.header = dict(schema="horizon-review-1", base="ab" * 20, candidate="bc" * 20,
                           binary_sha256="cd" * 32, verifier_sha256=digest(Path(proof_check.__file__)))
        self.plan = dict(capture.plan, frontier_review=review.planned["frontier_review"],
                         duration_ns=10**9, reference="fixture", settings="full")
        self.summary = {key: 0 for key in proof_check.ZERO}
        self.summary.update({key: True for key in proof_check.TRUE})
        self.summary.update({k: self.plan[k] for k in proof_check.IDENTITY})
        self.summary.update(capture.row)
        self.summary.update(ceiling="OPEN", next_test="repeat", evidence=self.refs)
        self.attach("authority", "authority.json")
        self.attach("parity", "parity.jsonl")
        self.write()

    def attach(self, role, name):
        target = self.packet / name
        target.write_text(json.dumps(dict(synthetic=role)) + "\n")
        self.refs[role] = dict(file=name, sha256=digest(target))

    def write(self):
        plan = self.packet / "plan.json"
        plan.write_text(json.dumps(dict(self.header, cells=dict(case=self.plan))))
        report = dict(self.header, plan_sha256=digest(plan), cells=dict(case=self.summary))
        (self.packet / "report.json").write_text(json.dumps(report))

    def test_registered_case_with_valid_review_and_stray_raw_file(self):
        self.review.root = self.packet / "review"
        self.assertEqual(self.review.replay()["ceiling"], "OPEN")
        packet_files.directory(self.packet)
        self.assertEqual(proof_check.check(self.packet / "plan.json", self.packet / "report.json"), 1)
        base = self.packet.parent.parent
        claims = {key: dict(status="OPEN", packets=[]) for key in registry.TARGETS}
        claims["Q1"] = dict(status="REVIEW", packets=["example"])
        (base / "claims.json").write_text(json.dumps(claims))
        (base / "tasks.json").write_text("[]")
        (self.packet / "review/visual-4.rgba").write_bytes(b"generated")
        # The valid review is unchanged. The registry must independently reject the tree.
        self.assertEqual(self.review.replay()["ceiling"], "OPEN")
        self.assertEqual(proof_check.check(self.packet / "plan.json", self.packet / "report.json"), 1)
        with patch.object(registry, "PLAN", base), patch.object(registry, "validate_tasks", return_value=[]):
            with self.assertRaisesRegex(ValueError, "private capture"):
                registry.verify()

    def test_recursive_no_extras_or_links(self):
        for name in ("registry.bin", "inputs.bin", "observations.jsonl", "columns.jsonl",
                     "level.dat", "r.1.2.mca", "c.1.2.mcc", "chunk.NBT", "copy.json", "index"):
            target = self.packet / "run/storage-image/0" / name
            target.write_text("fixture")
            with self.subTest(name=name), self.assertRaises(ValueError):
                packet_files.directory(self.packet)
            target.unlink()
        target = self.packet / "linked"
        for link in (self.packet / "run", self.packet / "plan.json", self.root / "missing"):
            target.symlink_to(link, target_is_directory=link.is_dir())
            with self.assertRaisesRegex(ValueError, "linked"):
                packet_files.directory(self.packet)
            target.unlink()
        target.mkdir()
        with self.assertRaisesRegex(ValueError, "empty"):
            packet_files.directory(self.packet)

    def test_respect_roles_and_exact_companions(self):
        self.plan.update(reference_reviewer="generated")
        self.attach("parity_approval", "review.sig")
        self.write()
        packet_files.directory(self.packet)
        other = self.packet / "run/storage-image/rollback.2"
        other.write_bytes(b"generated generation")
        with self.assertRaisesRegex(ValueError, "unlisted"):
            packet_files.directory(self.packet)
        self.plan["public_storage"] = {"rollback.2": digest(other)}
        self.write()
        with self.assertRaisesRegex(ValueError, "unlisted"):
            packet_files.directory(self.packet)
        ledger = self.packet / self.refs["storage"]["file"]
        rows = list(map(json.loads, ledger.read_text().splitlines()))
        rows.insert(-1, dict(seq=7, ns=7, path="rollback.2", size=other.stat().st_size,
                             allocated=4096, platform_bytes=24576, sha256=digest(other)))
        rows[-1].update(seq=8, platform_bytes=24576)
        ledger.write_text("".join(json.dumps(r) + "\n" for r in rows))
        self.refs["storage"]["sha256"] = digest(ledger)
        self.write()
        packet_files.directory(self.packet)
        other.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "companion"):
            packet_files.directory(self.packet)
        other.write_bytes(b"generated generation")
        self.attach("debug", "extra.jsonl")
        self.write()
        with self.assertRaisesRegex(ValueError, "packet role"):
            packet_files.directory(self.packet)

    def test_index_is_ledger_bound(self):
        (self.packet / "run/storage-image/index").write_bytes(b"unreviewed copy")
        with self.assertRaisesRegex(ValueError, "changed storage companion"):
            packet_files.directory(self.packet)

    def test_staged_packet_and_prior_tree(self):
        environment = patch.dict(os.environ)
        environment.start()
        self.addCleanup(environment.stop)
        for key in ("GIT_DIR", "GIT_INDEX_FILE", "GIT_WORK_TREE"):
            os.environ.pop(key, None)
        os.environ.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")

        def git(*args):
            return subprocess.check_output(["git", *args], cwd=self.root)
        def tree():
            script = Path(__file__).resolve().parents[1] / "tools/check_public_tree.py"
            return subprocess.run([sys.executable, "-B", script], cwd=self.root, capture_output=True)
        git("init", "-q")
        git("add", packet_files.ROOT)
        ok = tree()
        self.assertEqual(ok.returncode, 0, ok.stderr)
        clean = git("write-tree").strip().decode()
        private = self.packet / "run/unlisted.json"
        private.write_text("{}")
        git("add", packet_files.ROOT)
        private.unlink()  # Worktree now looks clean. The index is still unsafe.
        self.assertIn(b"Unsafe", tree().stderr)
        dirty = git("write-tree").strip().decode()
        # Simulate history without creating commits. Read both actual Git trees.
        def command(argv):
            if "log" in argv:
                return (clean + "\n" + dirty + "\n" + clean + "\n").encode()
            return original(argv, cwd=self.root)
        original = subprocess.check_output
        self.addCleanup(os.chdir, Path.cwd())
        os.chdir(self.root)
        with patch.object(subprocess, "check_output", side_effect=command):
            with self.assertRaisesRegex(ValueError, "unlisted"):
                packet_files.git_packets(True, ["base..head"])
