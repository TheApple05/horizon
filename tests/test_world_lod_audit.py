import contextlib
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import struct
import subprocess
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import zlib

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


def chunk(x, z, status, extra=b""):
    coords = b"\x03\0\x04xPos" + struct.pack(">i", x) + b"\x03\0\x04zPos" + struct.pack(">i", z)
    field = b"\x08\0\x06Status" + struct.pack(">H", len(status)) + status
    return b"\x0a\0\0" + coords + field + extra + b"\0"


# LZ4Block records generated independently with liblz4 and libxxhash.
LZ4_END = b"LZ4Block\x16" + bytes(12)
LZ4_REPEAT = bytes.fromhex(
    "4c5a34426c6f636b263900000031020000d8b6e103"
    "f3030a000003000478506f73ffffffe00300047a0b00ff08080006537461747573"
    "000466756c6c07000178000002000100ffea500000000000"
)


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

    def test_a_missing_header_with_an_unresolved_marker_is_not_an_empty_world(self):
        self.region.parent.mkdir(parents=True)
        pending = self.region.with_suffix(".mca.horizon-pending")
        for content in (b"", b"unpublished"):
            pending.write_bytes(content)
            with self.assertRaisesRegex(ValueError, "unresolved region write"):
                self.inventory()
            self.assertFalse(self.region.exists())
            self.assertEqual(pending.read_bytes(), content)

    def test_each_requested_dimension_contributes_to_cli_coverage(self):
        fixture(self.region, [(0, 2, 1, 3, chunk(-32, -32, b"full"))])
        absent = ["--bounds", "lab:missing", "0", "0", "2", "3"]
        present = ["--bounds", "minecraft:overworld", "-32", "-32", "-31", "-31"]

        def check(*rectangles):
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = audit.main([str(self.root), *(arg for rect in rectangles for arg in rect)])
            return code, json.loads(out.getvalue())

        single, baseline = check(present)
        self.assertEqual(single, 0)
        self.assertEqual(baseline["bounds"], ["minecraft:overworld", -32, -32, -31, -31])
        for pair in [(absent, present), (present, absent)]:
            code, result = check(*pair)
            self.assertEqual(code, 1)
            self.assertFalse(result["ok"])
            self.assertEqual((result["required"], result["covered"], result["gaps"]), (7, 1, 6))
            self.assertEqual(result["coverage"]["lab:missing"], dict(required=6, covered=0, gaps=6))
            self.assertEqual(result["manifest_sha256"], baseline["manifest_sha256"])

    def test_multiple_complete_dimensions_share_one_scan(self):
        fixture(self.region, [(0, 2, 1, 3, chunk(-32, -32, b"full"))])
        for d in ("ridge", "ridge/region/cave"):
            other = self.root / "dimensions/lab" / d / "region/r.-1.-1.mca"
            fixture(other, [(0, 2, 1, 3, chunk(-32, -32, b"full"))])
        dims = ("minecraft:overworld", "lab:ridge", "lab:ridge/region/cave")
        args = [str(self.root)]
        for d in dims:
            args.extend(["--bounds", d, "-32", "-32", "-31", "-31"])
        out = io.StringIO()
        with patch.object(audit, "catalog", wraps=audit.catalog) as scan, contextlib.redirect_stdout(out):
            self.assertEqual(audit.main(args), 0)
            scan.assert_called_once()
        result = json.loads(out.getvalue())
        self.assertEqual((result["required"], result["covered"], result["gaps"]), (3, 3, 0))
        self.assertEqual(set(result["coverage"]), set(dims))

    def test_repeated_and_invalid_earlier_bounds_do_not_disappear(self):
        fixture(self.region, [(0, 2, 1, 3, chunk(-32, -32, b"full"))])
        valid = ["--bounds", "minecraft:overworld", "-32", "-32", "-31", "-31"]
        bad = [
            valid, ["--bounds", "lab:other", "5", "1", "2", "2"],
            ["--bounds", "lab:other", "x", "1", "2", "2"],
        ]
        for prefix in bad:
            with self.subTest(prefix=prefix), contextlib.redirect_stderr(io.StringIO()), \
                    contextlib.redirect_stdout(io.StringIO()):
                with self.assertRaises(SystemExit) as error:
                    audit.main([str(self.root), *prefix, *valid])
                self.assertEqual(error.exception.code, 2)


    def test_pending_update_disqualifies_even_a_readable_region(self):
        raw = chunk(-32, -32, b"full")
        fixture(self.region, [(0, 2, 1, 3, raw)])
        pending = self.region.with_suffix(".mca.horizon-pending")
        for content in (b"", b"unpublished"):
            pending.write_bytes(content)
            with self.assertRaisesRegex(ValueError, "unresolved region write"):
                self.inventory()
            self.assertEqual(pending.read_bytes(), content)
        pending.unlink()
        self.assertEqual(self.inventory()[0]["full_chunks"], 1)

    def test_a_second_region_name_cannot_hide_the_pending_owner(self):
        raw = chunk(-32, -32, b"full")
        fixture(self.region, [(0, 2, 1, 3, raw)])
        other = self.root.parent / self.region.name
        other.hardlink_to(self.region)
        other.with_suffix(".mca.horizon-pending").write_bytes(b"unresolved")
        with self.assertRaisesRegex(ValueError, "region.*link"):
            self.inventory()
        other.unlink()
        self.assertEqual(self.inventory()[0]["full_chunks"], 1)

    def test_generation_status_is_separate_from_structural_coverage(self):
        records = []
        # The 5x5 status distribution observed on 26.3, with synthetic NBT.
        for i, stage in enumerate([b"full"] + [b"terrain"] * 16 + [b"features"] * 8):
            x, z = i % 5, i // 5
            section = b"\x09\0\x08sections\x0a\0\0\0\1\x0c\0\x04data\0\0\0\1" + bytes(8) + b"\0"
            raw = chunk(x - 32, z - 32, b"minecraft:" + stage, section)
            codec = i % 3 + 1
            encoded = (gzip.compress, zlib.compress, bytes)[codec - 1](raw)
            records.append((z * 32 + x, i + 2, 1, codec, encoded))
        fixture(self.region, records, 27)
        result, rows = self.inventory(("minecraft:overworld", -32, -32, -27, -27))
        self.assertTrue(result["ok"])
        self.assertEqual((result["structural"], result["covered"]), (25, 25))
        self.assertEqual(result["generation_statuses"], {
            "minecraft:full": 1, "minecraft:terrain": 16, "minecraft:features": 8})
        self.assertEqual((result["full_chunks"], result["proto_chunks"], result["unknown_status_chunks"]),
                         (1, 24, 0))
        self.assertEqual(rows[2]["generation_status"], "minecraft:full")
        self.assertEqual(rows[-1]["generation_status"], "minecraft:features")

    def test_malformed_or_unsupported_status_never_earns_full_credit(self):
        raw = chunk(-32, -32, b"minecraft:full")
        for codec, payload, reason in [
            (3, raw[:-1], "invalid_nbt"),
            (3, raw + b"extra", "invalid_nbt"),
            (3, raw[:-1] + b"\x08\0\x06Status\0\x04full\0", "invalid_nbt"),
            (3, raw[:-1] + b"\x0b\0\0\xff\xff\xff\xff\0", "invalid_nbt"),
            (3, raw[:-1] + b"\x09\0\0\x0a\x7f\xff\xff\xff\0", "invalid_nbt"),
            (3, raw[:-1] + b"\x0a\0\0" * 65 + bytes(66), "invalid_nbt"),
            (3, chunk(0, 0, b"full"), "missing_or_wrong_position"),
            (3, chunk(-32, -32, b"example:full"), "unknown_status"),
            (2, zlib.compress(raw)[:-1], "invalid_compression"),
            (1, gzip.compress(raw) + gzip.compress(raw), "invalid_compression"),
            (4, raw, "invalid_compression"),
        ]:
            with self.subTest(codec=codec, reason=reason):
                fixture(self.region, [(0, 2, 1, codec, payload)])
                result, rows = self.inventory()
                self.assertTrue(result["ok"])
                self.assertEqual(result["unknown_status_chunks"], 1)
                self.assertEqual(result["full_chunks"], 0)
                self.assertEqual(result["status_errors"], {reason: 1})
                self.assertIsNone(rows[-1]["generation_status"])
                self.assertEqual(rows[-1]["sha256"], hashlib.sha256(payload).hexdigest())

    def test_lz4_checksum_seed_mask_and_portable_fallback(self):
        raw = chunk(-32, -32, b"full")
        for data, expected in [(b"", 0x0d3b42d8), (bytes(16), 0x0286ceea),
                               (raw, 0x079c2248)]:
            self.assertEqual(audit._lz4_checksum(data), expected)
            with patch.object(audit, "_xxh32", None):
                self.assertEqual(audit._lz4_checksum(data), expected)
        with patch.object(audit, "_xxh32", return_value=0xf79c2248) as accelerated:
            self.assertEqual(audit._lz4_checksum(raw), 0x079c2248)
            accelerated.assert_called_once_with(raw, seed=0x9747b28c)

    def test_lz4_stored_and_compressed_validate_the_actual_coordinates(self):
        raw = chunk(-32, -32, b"full")
        stored = b"LZ4Block\x16" + struct.pack("<III", 41, 41, 0x079c2248) + raw
        for frame in (stored, LZ4_REPEAT):
            fixture(self.region, [(0, 2, 1, 4, frame + LZ4_END),
                                  (1, 3, 1, 4, frame + LZ4_END)], 4)
            result, rows = self.inventory()
            self.assertEqual(result["full_chunks"], 1)
            self.assertEqual(rows[-2]["generation_status"], "minecraft:full")
            self.assertEqual(rows[-1]["status_error"], "missing_or_wrong_position")
            self.assertEqual(rows[-2]["sha256"], hashlib.sha256(frame + LZ4_END).hexdigest())

    def test_lz4_external_blocks_share_a_budget_and_check_every_checksum(self):
        raw = chunk(-32, -32, b"full", b"\x07\0\x01x" + struct.pack(">i", 65536) + bytes(65536))
        first = b"LZ4Block\x16" + struct.pack("<III", 65536, 65536, 0x0e411743) + raw[:65536]
        second = (b"LZ4Block\x26" + struct.pack("<III", 11, 49, 0x07e10581)
                  + bytes.fromhex("1f00010018500000000000"))
        fixture(self.region, [(0, 2, 1, 132, b"")])
        sidecar = self.region.with_name("c.-32.-32.mcc")
        sidecar.write_bytes(first + second + LZ4_END)
        with patch.object(audit, "MAX_NBT", len(raw)):
            self.assertEqual(self.inventory()[0]["full_chunks"], 1)
        with patch.object(audit, "MAX_NBT", len(raw) - 1):
            self.assertEqual(self.inventory()[0]["status_errors"], {"nbt_limit": 1})
        for offset in (17, len(first) + 17, len(first + second) + 17):
            damaged = bytearray(first + second + LZ4_END)
            damaged[offset] ^= 1
            sidecar.write_bytes(damaged)
            result, rows = self.inventory()
            self.assertEqual(result["full_chunks"], 0)
            self.assertEqual(result["status_errors"], {"invalid_compression": 1})
            self.assertEqual(rows[-1]["sha256"], hashlib.sha256(damaged).hexdigest())

    def test_lz4_rejects_truncation_overruns_invalid_matches_and_trailing_data(self):
        good = LZ4_REPEAT + LZ4_END
        bad = [good[:i] for i in range(1, len(good))]
        bad += [good + b"\0", good + good, good + LZ4_END,
                b"LZ4Block\x20" + struct.pack("<III", 0xffffffff, 1, 0),
                b"LZ4Block\x10" + struct.pack("<III", 1025, 1025, 0),
                b"LZ4Block\x26" + struct.pack("<III", 2, 32, 0) + b"\xf0\xff"]
        for offset in (0, 8, 9, 13, 20, 21, 41, 42, 69, 70):
            changed = bytearray(good)
            changed[offset] ^= 0xff
            bad.append(changed)
        for i, encoded in enumerate(bad):
            with self.subTest(case=i):
                row = dict(codec=4, x=-32, z=-32)
                stream = io.BytesIO(encoded + b"next")
                digest = audit.payload(stream, len(encoded), row)
                self.assertEqual(stream.read(), b"next")
                self.assertEqual(digest, hashlib.sha256(encoded).hexdigest())
                self.assertEqual(row["status_error"], "invalid_compression")

    def test_lz4_pinned_reader_checks_match_ends_and_offsets(self):
        # Correct checksums, with end conditions from the world codec fixtures.
        invalid = [
            "4c5a34426c6f636b2620000000270000002817d90bb112cd89673ffd3d11ad9742"
            "0600708664345bbd2cb70b00248fc80b0020a52b",
            "4c5a34426c6f636b260500000005000000f5a1570e100301000c",
        ]
        for encoded in invalid:
            data = bytes.fromhex(encoded) + LZ4_END
            row = dict(codec=4, x=0, z=0)
            audit.payload(io.BytesIO(data), len(data), row)
            self.assertEqual(row["status_error"], "invalid_compression")
        zero = bytes.fromhex("4c5a34426c6f636b260400000010000000eace86020c000007") + LZ4_END
        self.assertEqual(audit._lz4_payload(io.BytesIO(zero), len(zero), hashlib.sha256()),
                         (bytes(16), 0, None))

    def test_bounded_external_decompression_at_exact_limit(self):
        raw = chunk(-32, -32, b"full", b"\x07\0\x01x" + struct.pack(">i", 65536) + bytes(65536))
        fixture(self.region, [(0, 2, 1, 130, b"")])
        self.region.with_name("c.-32.-32.mcc").write_bytes(zlib.compress(raw))
        with patch.object(audit, "MAX_NBT", len(raw)):
            self.assertEqual(self.inventory()[0]["full_chunks"], 1)
        with patch.object(audit, "MAX_NBT", len(raw) - 1):
            result, _ = self.inventory()
            self.assertEqual(result["status_errors"], {"nbt_limit": 1})
            self.assertEqual(result["full_chunks"], 0)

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

    def test_only_canonical_region_names_can_supply_coordinates(self):
        for name in ("r.-1.-1.MCA", "R.-1.-1.mca", "r.-01.-1.mca", "r.-0.0.mca"):
            with self.subTest(name=name):
                path = fixture(self.region.with_name(name), [])
                with self.assertRaisesRegex(ValueError, "invalid region"):
                    self.inventory()
                path.unlink()

    def test_dimensions_can_contain_repeated_region_components(self):
        expected = {"custom:ridge", "custom:ridge/region", "custom:ridge/region/region",
                    "custom:ridge/region/valley", "custom:region/region"}
        for dim in expected:
            path = self.root / "dimensions" / dim.replace(":", "/")
            fixture(path / "region" / self.region.name, [(1, 0, 0, 0, b"")])
            fixture(path / "entities" / self.region.name, [])
        result, rows = self.inventory()
        self.assertEqual(result["regions"], len(expected))
        self.assertEqual(result["possible_deletions"], len(expected))
        self.assertEqual({row["dim"] for row in rows if "x" in row}, expected)

    def test_mixed_layout_preserves_the_census_but_fails_coverage(self):
        fixture(self.region, [(0, 2, 1, 3, chunk(-32, -32, b"full"))])
        current = self.root / "dimensions/minecraft/overworld/region/r.0.0.mca"
        fixture(current, [(0, 2, 1, 3, chunk(0, 0, b"full"))])
        result, rows = self.inventory()
        self.assertFalse(result["ok"])
        self.assertEqual(result["errors"], {"shadowed_legacy_regions": 1})
        self.assertEqual([row["x"] for row in rows if "x" in row], [-32, 0])

    def test_mixed_case_region_directory_is_ambiguous(self):
        fixture(self.root / "dimensions/custom/valley/Region" / self.region.name, [])
        with self.assertRaisesRegex(ValueError, "invalid region directory"):
            self.inventory()

    def test_mount_points_cannot_count_one_region_in_two_dimensions(self):
        # Python 3.11 treats a Windows junction as a directory, not a symlink.
        # Exercise every component on all hosts, including nested custom IDs.
        folders = ("region", "DIM-1/region", "dimensions/lab/hill/region/cave/region")
        bounds = [(dim, -32, -32, -31, -31) for dim in
                  ("minecraft:overworld", "minecraft:the_nether", "lab:hill/region/cave")]
        for name in folders:
            fixture(self.root / name / self.region.name, [(0, 2, 1, 3, chunk(-32, -32, b"full"))])
        self.assertEqual(self.inventory(bounds)[0]["covered"], 3)
        lstat = Path.lstat

        def junction(path):
            info = lstat(path)
            if path == target:
                return SimpleNamespace(st_mode=info.st_mode, st_reparse_tag=0xA0000003)
            return info

        for name in ("", "region", "DIM-1", "DIM-1/region", "dimensions", "dimensions/lab",
                     "dimensions/lab/hill", "dimensions/lab/hill/region",
                     "dimensions/lab/hill/region/cave", folders[-1]):
            target = self.root / name
            out = io.BytesIO()
            with self.subTest(name=name), patch.object(Path, "lstat", junction):
                with self.assertRaisesRegex(ValueError, "linked"):
                    audit.audit(self.root, out, bounds)
                self.assertEqual(out.getvalue(), b"")
        self.assertEqual(self.inventory(bounds)[0]["covered"], 3)

    def test_linked_directory_cannot_supply_a_missing_dimension(self):
        fixture(self.region, [(0, 2, 1, 3, chunk(-32, -32, b"full"))])
        bounds = [(dim, -32, -32, -31, -31) for dim in ("minecraft:overworld", "minecraft:the_nether")]
        self.assertEqual(self.inventory(bounds)[0]["gaps"], 1)
        alias = self.root / "DIM-1" / "region"
        alias.parent.mkdir()
        if os.name == "nt":
            subprocess.run(["cmd.exe", "/d", "/c", "mklink", "/J", r"DIM-1\region", "region"],
                           cwd=self.root, check=True, capture_output=True)
        else:
            alias.symlink_to(self.region.parent, target_is_directory=True)
        self.assertTrue((alias / self.region.name).samefile(self.region))
        with self.assertRaisesRegex(ValueError, "linked"):
            self.inventory(bounds)

    def test_duplicate_file_identity_without_an_extra_link(self):
        # Bind-mounted trees can report one link under both names.
        other = self.root / "DIM1" / "region" / self.region.name
        for path in (self.region, other):
            fixture(path, [(0, 2, 1, 3, chunk(-32, -32, b"full"))])
        self.assertEqual(self.inventory()[0]["structural"], 2)
        lstat = Path.lstat

        def shared(path):
            info = lstat(path)
            if path in (self.region, other):
                return SimpleNamespace(st_mode=info.st_mode, st_dev=17, st_ino=2**100, st_nlink=1)
            return info

        out = io.BytesIO()
        with patch.object(Path, "lstat", shared), self.assertRaisesRegex(ValueError, "duplicate region"):
            audit.audit(self.root, out)
        self.assertEqual(out.getvalue(), b"")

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
