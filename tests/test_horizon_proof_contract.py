"""A proposal must satisfy the requirements from before its own changes."""

import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from tools.horizon_proof import contract, proof_check as pc, registry


class FrozenContract(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        self.base = "ae" * 20
        self.frozen = {}
        for name in ("tasks.json", "README.md"):
            source = (registry.PLAN / name).read_bytes()
            self.frozen[f"{self.base}:roadmap/1to1/{name}"] = source
            (self.folder / name).write_bytes(source)

    def check(self):
        def show(command, cwd):
            self.assertEqual(command[:2], ["git", "show"])
            self.assertEqual(cwd, registry.ROOT)
            return self.frozen[command[2]]

        with patch.object(registry, "PLAN", self.folder), patch.object(subprocess, "check_output", show):
            contract.check_contract(self.base)

    def test_the_limit_is_independent_of_the_proposal(self):
        self.check()
        path = self.folder / "README.md"
        original = path.read_text(encoding="utf-8")
        for old, new in [
            ("10,000,000,000 ns", "90,000,000,000 ns"),
            ("20,000+ FPS", "200+ FPS"),
            ("512,000,000 bytes", "1,024,000,000 bytes"),
        ]:
            with self.subTest(limit=old):
                edited = original.replace(old, new)
                self.assertNotEqual(original, edited)
                path.write_text(edited, encoding="utf-8")
                with self.assertRaisesRegex(ValueError, "target definitions"):
                    self.check()

    def test_editing_both_copies_cannot_weaken_acceptance(self):
        task_file = self.folder / "tasks.json"
        table = self.folder / "README.md"
        rows = pc.load(task_file)
        task = next(row for row in rows if row["id"] == "L08")
        original = task["acceptance"]
        task["acceptance"] = "Report only the fastest available job."
        markdown = table.read_text(encoding="utf-8")
        self.assertIn(original, markdown)
        table.write_text(markdown.replace(original, task["acceptance"]), encoding="utf-8")
        task_file.write_text(json.dumps(rows), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "L08 acceptance"):
            self.check()

    def test_progress_can_change_but_the_dependency_graph_stays_fixed(self):
        path = self.folder / "tasks.json"
        tasks = pc.load(path)
        tasks.reverse()
        last = next(row for row in tasks if row["id"] == "L08")
        last.update(status="BLOCKED", record="implementation.md")
        path.write_text(json.dumps(tasks), encoding="utf-8")
        self.check()
        last["requires"].pop()
        path.write_text(json.dumps(tasks), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "L08 requires"):
            self.check()

    def test_a_hidden_target_cannot_serve_as_a_contract(self):
        path = self.folder / "README.md"
        src = path.read_text(encoding="utf-8")
        target = next(s for s in src.splitlines() if s.startswith("| Q4 |"))
        for line in ["", target + "\n" + target, "<!--\n" + target + "\n-->", "```\n" + target + "\n```"]:
            path.write_text(src.replace(target, line), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "target"):
                self.check()

    def test_zero_registered_packets_do_not_excuse_weaker_limits(self):
        for limits in [pc.LOWER, pc.UPPER]:
            for key in list(limits):
                with self.subTest(key=key), patch.dict(limits, {key: limits[key] + 1}):
                    with self.assertRaisesRegex(ValueError, "changed limit " + key):
                        contract.check_limits()
        with patch.dict(pc.UPPER, {"undo_actions": True}):
            with self.assertRaisesRegex(ValueError, "changed limit"):
                contract.check_limits()

    def test_the_base_must_be_a_specific_available_commit(self):
        for ref in ["", "0" * 40, "main", "--help", self.base + "~1"]:
            with self.subTest(ref=ref), patch.object(subprocess, "check_output") as show:
                with self.assertRaisesRegex(ValueError, "proof base"):
                    contract.check_contract(ref)
                show.assert_not_called()
        with patch.object(subprocess, "check_output", side_effect=subprocess.CalledProcessError(1, "git")):
            with self.assertRaises(subprocess.CalledProcessError):
                contract.check_contract(self.base)

    def test_replay_failure_propagates_to_the_job(self):
        with patch.object(contract, "check_contract") as lock, patch.object(
            registry, "verify", side_effect=ValueError("missing cell")
        ):
            with self.assertRaisesRegex(ValueError, "missing cell"):
                contract.main(self.base)
            lock.assert_called_once_with(self.base)

