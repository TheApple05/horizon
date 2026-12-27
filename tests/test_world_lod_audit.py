import contextlib
import hashlib
import io
import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest

from tools import world_lod_audit as audit


def fixture(path, entries, sectors=3):
    data = bytearray(sectors * 4096)
    for slot, sector, count, codec, payload in entries:
        struct.pack_into(">I", data, 4096 + 4 * slot, 123)
        struct.pack_into(">I", data, 4 * slot, sector * 256 + count)
        if 2 <= sector < sectors:
            struct.pack_into(">IB", data, 4096 * sector, len(payload) + 1, codec)
            offset = 4096 * sector + 5
            data[offset:offset + len(payload)] = payload
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return path


class AuditTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name) / "world"
        self.region = self.root / "region" / "r.-1.-1.mca"

    def inventory(self, bounds=None):
        out = io.BytesIO()
        result = audit.audit(self.root, out, bounds)
        self.assertEqual(result["manifest_sha256"], hashlib.sha256(out.getvalue()).hexdigest())
        self.assertEqual(result["manifest_bytes"], len(out.getvalue()))
        return result, [json.loads(line) for line in out.getvalue().splitlines()]

    def test_dimensions_slot_order_and_sparse_domain(self):
        fixture(self.region, [(1023, 2, 1, 3, b"a"), (0, 0, 0, 0, b"")])
        fixture(self.root / "dimensions/mod/sky/top/region/r.-1.-1.mca", [(31, 2, 1, 3, b"bb")])
        fixture(self.root / "DIM-1/region/r.1.0.mca", [(32, 2, 1, 3, b"ccc")])
        fixture(self.root / "DIM1/entities/r.0.0.mca", [(0, 2, 1, 3, b"ignore")])
        result, rows = self.inventory(("minecraft:overworld", -1, -1, 1_000_000, 0))
        self.assertFalse(result["ok"])
        self.assertEqual(result["gaps"], 1_000_000)
        self.assertEqual(result["possible_deletions"], 1)
        self.assertEqual(result["absent"], 3 * 1024 - 4)
        self.assertEqual(result["region_bytes"], 3 * 12288)
        self.assertEqual(result["peak_payload_bytes"], 3)
        self.assertEqual(result["payload_bytes"], 6)
        self.assertEqual([(r["dim"], r["x"], r["z"]) for r in rows if "sha256" in r],
                         [("minecraft:overworld", -1, -1), ("minecraft:the_nether", 32, 1),
                          ("mod:sky/top", -1, -32)])
        full, _ = self.inventory(("minecraft:overworld", -1, -1, 0, 0))
        self.assertTrue(full["ok"])
        self.assertEqual(result["manifest_sha256"], full["manifest_sha256"])

    def test_corrupt_slots_and_nested_overlaps_are_never_owners(self):
        fixture(self.region, [(0, 2, 3, 1, b"a"), (1, 2, 1, 1, b"b"), (2, 4, 1, 1, b"c"),
                              (3, 1, 1, 1, b""), (4, 9, 1, 1, b""), (5, 5, 0, 1, b""),
                              (6, 6, 1, 0, b"bad"), (7, 7, 1, 3, b""), (8, 8, 1, 3, b"x")], 9)
        result, _ = self.inventory(("minecraft:overworld", -32, -32, -23, -31))
        self.assertEqual(result["errors"], {"overlap": 3, "invalid_extent": 3,
                                           "unknown_codec": 1, "invalid_length": 1})
        self.assertEqual((result["allocated"], result["corrupt"], result["covered"]), (9, 8, 1))
        self.assertEqual(result["gaps"], 8)
        self.assertFalse(result["ok"])

    def test_external_missing_then_mutated_without_timestamp_change(self):
        fixture(self.region, [(1, 2, 1, 131, b"")])
        missing, _ = self.inventory()
        self.assertEqual(missing["errors"]["missing_external"], 1)
        external = self.region.with_name("c.-31.-32.mcc")
        external.write_bytes(b"z" * 70000)
        first, rows = self.inventory()
        self.assertTrue(first["ok"])
        self.assertEqual(first["external_bytes"], 70000)
        self.assertEqual(rows[-1]["sha256"], hashlib.sha256(external.read_bytes()).hexdigest())
        external.write_bytes(b"z" * 69999 + b"x")
        self.assertNotEqual(first["manifest_sha256"], audit.audit(self.root)["manifest_sha256"])

    def test_truncation_no_overwrite_and_duplicate_dimensions(self):
        fixture(self.region, [])
        self.region.write_bytes(b"short")
        result, _ = self.inventory()
        self.assertFalse(result["ok"])
        self.assertEqual(result["unknown_slots"], 1024)
        target = self.root.parent / "inventory"
        args = [str(self.root), "--manifest", str(target)]
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(audit.main(args), 1)
        before = target.read_bytes()
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit):
                audit.main(args)
            with self.assertRaises(SystemExit):
                audit.main([str(self.root), "--manifest", str(self.root / "new")])
        self.assertFalse((self.root / "new").exists())
        self.assertEqual(target.read_bytes(), before)
        self.assertEqual(self.region.read_bytes(), b"short")
        fixture(self.root / "dimensions/minecraft/overworld/region/r.-1.-1.mca", [])
        with self.assertRaisesRegex(ValueError, "duplicate region"):
            audit.audit(self.root)


if __name__ == "__main__":
    unittest.main()
