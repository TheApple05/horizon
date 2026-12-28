"""Freeze actual synthetic Anvil files and challenge their mapping inventory."""
from contextlib import closing
import json
import sqlite3
import unittest

from tools.horizon_proof import mapping, workload

if __package__:
    from . import test_horizon_workload, test_world_lod_audit
else:
    import test_horizon_workload
    import test_world_lod_audit


class SavedCoverage(unittest.TestCase):
    def setUp(self):
        base = self.base = test_horizon_workload.Workloads()
        base.setUp()
        self.addCleanup(base.doCleanups)
        self.spec = base.spec
        self.lock = base.root / "bound.json"
        self.world = self.spec / "world"
        self.inventory = self.spec / "world.jsonl"
        self.dim = "minecraft:overworld"
        self.bounds = {self.dim: [0, 0, 1, 1]}
        self.region = self.world / "region/r.-1.-1.mca"
        self.write_region()
        self.rows = [dict(dimension=self.dim, z=z, x0=x, x1=x + 1, revision="rev", expected="ab" * 32)
                     for x, z in [(-32, -32), (-31, -32), (-1, -1), (0, 0)]]

    def write_region(self, x=-32):
        full = test_world_lod_audit.chunk(x, -32, b"minecraft:full")
        proto = test_world_lod_audit.chunk(-1, -1, b"minecraft:terrain")
        test_world_lod_audit.fixture(
            self.region,
            [(0, 2, 1, 3, full), (1, 0, 0, 0, b""), (1023, 3, 1, 3, proto)], sectors=4,
        )

    def freeze(self):
        self.header = dict(schema="mapping-world-1", epoch=1, revision="rev",
                           world_sha256=workload.fingerprint(self.spec, "world"),
                           registry_sha256="bc" * 32, bounds=self.bounds)
        self.inventory.write_text("".join(json.dumps(row) + "\n" for row in [self.header, *self.rows]))
        return workload.freeze(self.spec / "spec.json", self.lock)

    def test_outside_records_cannot_disappear_from_both_plan_and_trace(self):
        for index in range(3):
            with self.subTest(index=index):
                omitted = self.rows.pop(index)
                with self.assertRaisesRegex(ValueError, "uncovered saved"):
                    self.freeze()
                self.assertFalse(self.lock.exists())
                self.rows.insert(index, omitted)

    def test_unreadable_or_foreign_records_cannot_supply_the_inventory(self):
        self.write_region(-31)
        with self.assertRaisesRegex(ValueError, "invalid saved"):
            self.freeze()
        self.region.write_bytes(b"truncated")
        with self.assertRaisesRegex(ValueError, "invalid saved"):
            self.freeze()

    def test_hidden_dimension_and_duplicate_saved_ownership(self):
        other = self.world / "dimensions/custom/far/region/r.0.0.mca"
        full = test_world_lod_audit.chunk(0, 0, b"full")
        test_world_lod_audit.fixture(other, [(0, 2, 1, 3, full)])
        with self.assertRaisesRegex(ValueError, "uncovered saved"):
            self.freeze()
        self.bounds["custom:far"] = [0, 0, 1, 1]
        self.rows.append(dict(self.rows[-1], dimension="custom:far"))
        self.rows.append(self.rows[0])
        with self.assertRaisesRegex(ValueError, "uncovered saved"):
            self.freeze()

    def test_region_inside_a_dimension_path_cannot_hide_another_world(self):
        # The region folder for ridge is also part of the path to the
        # other two dimensions.
        for path in ("ridge", "ridge/region", "ridge/region/valley"):
            region = self.world / "dimensions/custom" / path / "region/r.0.0.mca"
            body = test_world_lod_audit.chunk(0, 0, b"terrain")
            test_world_lod_audit.fixture(region, [(0, 2, 1, 3, body)])
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, "uncovered saved dimension"):
                self.freeze()
            self.assertFalse(self.lock.exists())
            self.bounds["custom:" + path] = [0, 0, 1, 1]
            self.rows.append(dict(self.rows[-1], dimension="custom:" + path))
        self.freeze()
        anvil = json.loads(self.lock.read_text())["anvil"]
        self.assertEqual((anvil["regions"], anvil["checked"], anvil["unfinished"]), (4, 6, 4))

    def test_legacy_files_are_shadowed_when_the_migration_target_exists(self):
        modern = self.world / "dimensions/minecraft/overworld/region"
        modern.mkdir(parents=True)
        with self.assertRaisesRegex(ValueError, "invalid saved"):
            self.freeze()
        full = test_world_lod_audit.chunk(0, 0, b"full")
        test_world_lod_audit.fixture(modern / "r.0.0.mca", [(0, 2, 1, 3, full)])
        with self.assertRaisesRegex(ValueError, "invalid saved"):
            self.freeze()

    def test_only_deletions_still_need_owners(self):
        test_world_lod_audit.fixture(self.region, [(1, 0, 0, 0, b"")])
        self.rows = self.rows[-1:]
        with self.assertRaisesRegex(ValueError, "uncovered saved"):
            self.freeze()
        self.rows.insert(0, dict(self.rows[-1], x0=-31, x1=-30, z=-32))
        self.freeze()
        self.assertEqual(json.loads(self.lock.read_text())["anvil"]["checked"], 1)

    def test_private_replay_recomputes_the_allocation_digest(self):
        self.base.digest = self.freeze()
        run = self.base.launch("first")
        self.assertEqual(workload.verify(self.lock, run)["frames"], 2)
        forged = json.loads(self.lock.read_text())
        forged["anvil"]["allocation_sha256"] = "cd" * 32
        self.lock.write_text(json.dumps(forged))
        self.base.digest = workload.file_hash(self.lock)
        with self.assertRaisesRegex(ValueError, "drift in anvil"):
            workload.verify(self.lock, self.base.launch("second"))

    def test_bound_receipt_rejects_a_changed_inventory_or_saved_totals(self):
        sha = self.freeze()
        spec = json.loads(self.lock.read_text())
        self.assertEqual(spec["anvil"]["full"], 1)
        self.assertEqual(spec["anvil"]["unfinished"], 1)
        self.assertEqual(spec["anvil"]["possible_deletions"], 1)
        scope = dict(self.header, workload="W08", cache="cold", dimensions=[self.dim], workload_sha256=sha)
        with closing(sqlite3.connect("")) as db:
            checked = mapping.source_inventory(db, scope, self.lock, self.inventory)
        self.assertEqual(checked["chunks"], 4)
        # The original scan could omit children below a region folder.
        for key, value in (("inventory_sha256", "ac" * 32), ("checked", 0), ("full", True),
                           ("schema", "mapping-anvil-1")):
            changed = dict(spec, anvil=dict(spec["anvil"], **{key: value}))
            self.lock.write_text(json.dumps(changed))
            scope["workload_sha256"] = workload.file_hash(self.lock)
            with closing(sqlite3.connect("")) as db, self.assertRaisesRegex(ValueError, "Anvil"):
                mapping.source_inventory(db, scope, self.lock, self.inventory)
