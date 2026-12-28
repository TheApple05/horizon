import tempfile
from pathlib import Path
import unittest
import zipfile

from tools import mod_save_probe as probe


class WorldContinuityTests(unittest.TestCase):
    def test_same_timestamp_rollback_and_missing_or_changed_data(self):
        old = probe.snapshot(0, True)
        current = probe.snapshot(1, True)
        with tempfile.TemporaryDirectory() as folder:
            world = Path(folder)
            for name, data in current.items():
                target = world / name
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(data)
            inventory = probe.audit(world)
            self.assertTrue(inventory["ok"])
            self.assertEqual(inventory["full_chunks"], 2)
            self.assertEqual(inventory["possible_deletions"], 1)
            probe.verify(world, current)
            for name, data in current.items():
                with self.subTest(file=name):
                    target = world / name
                    target.unlink()
                    with self.assertRaisesRegex(ValueError, "changed save"):
                        probe.verify(world, current)
                    target.write_bytes(old[name] if old[name] != data else data + b"x")
                    with self.assertRaisesRegex(ValueError, "changed save"):
                        probe.verify(world, current)
                    target.write_bytes(data)
            (world / "extra").write_bytes(b"x")
            with self.assertRaisesRegex(ValueError, "changed save"):
                probe.verify(world, current)

    def test_backups_cannot_be_interchanged(self):
        with tempfile.TemporaryDirectory() as folder:
            archive = Path(folder, "backup.zip")
            expected = probe.snapshot(0, False)
            with zipfile.ZipFile(archive, "w") as z:
                for name, data in expected.items():
                    if name != "session.lock":
                        z.writestr("fixture/" + name, data)
            probe.verify_backup(archive, expected)
            with self.assertRaisesRegex(ValueError, "wrong world backup"):
                probe.verify_backup(archive, probe.snapshot(1, False))
            with zipfile.ZipFile(archive, "a") as z:
                z.writestr("extra", b"x")
            with self.assertRaisesRegex(ValueError, "wrong world backup"):
                probe.verify_backup(archive, expected)
