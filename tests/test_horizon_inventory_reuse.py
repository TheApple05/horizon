"""Anvil scanning must still validate every tag and hash every payload."""
import gc
import io
import json
import hashlib
import struct
import weakref
from unittest.mock import patch
import unittest

from tools import world_lod_audit as audit
from tools.horizon_proof import workload

if __package__:
    from . import test_horizon_saved_coverage as coverage, test_world_lod_audit as fixtures
else:
    import test_horizon_saved_coverage as coverage
    import test_world_lod_audit as fixtures

chunk, fixture = fixtures.chunk, fixtures.fixture


def member(value, size=64):
    return b"\x07\0\x01a" + struct.pack(">i", size) + bytes([value]) * size + b"\0"


def sections(*children):
    return b"\x09\0\x08sections\x0a" + struct.pack(">i", len(children)) + b"".join(children)


def parse(body, state):
    return audit.generation_status(chunk(7, 9, b"full", body), 7, 9, state)


class Reuse(unittest.TestCase):
    def setUp(self):
        self.state = audit._Validated()

    def test_exact_content_and_changed_root_fields(self):
        # Use a real region. Changed content still has its own stored-byte
        # hash, even when every section validates against a previous slot.
        case = fixtures.AuditTests()
        case.setUp()
        self.addCleanup(case.doCleanups)
        common = sections(member(1), member(2))
        rows = [
            chunk(-32, -32, b"full", common),
            chunk(-31, -32, b"terrain", common),
            chunk(-30, -32, b"full", sections(member(1), member(3))),
            chunk(-32, -32, b"full", common),
            chunk(-28, -32, b"full", common + common),
            chunk(-27, -32, b"full", common) + b"extra",
        ]
        fixture(case.region, [(i, i + 2, 1, 3, data) for i, data in enumerate(rows)], len(rows) + 2)
        result, records = case.inventory()
        self.assertEqual(result["full_chunks"], 2)
        self.assertEqual(result["proto_chunks"], 1)
        self.assertEqual(result["status_errors"], {"invalid_nbt": 2, "missing_or_wrong_position": 1})
        self.assertEqual(records[3]["generation_status"], "minecraft:terrain")
        self.assertEqual([r["sha256"] for r in records[2:]], [hashlib.sha256(data).hexdigest() for data in rows])
        self.assertEqual(case.inventory(), (result, records))
        sink, observed = io.BytesIO(), []
        self.assertEqual(audit.audit(case.root, sink, observe=observed.append), result)
        self.assertEqual(observed, [json.loads(line) for line in sink.getvalue().splitlines()])
        self.assertEqual(observed, records)

    def test_changed_lengths_boundaries_and_duplicate_fields(self):
        first = member(3)
        second = member(4)
        valid = sections(first, second)
        self.assertEqual(parse(valid, self.state), ("minecraft:full", None))
        # The full list begins with its type and count. Each entry includes
        # its compound end marker. Never reuse a matching prefix alone.
        for bad in (
            sections(first, second[:-1]),
            sections(first, second[:-1] + member(5)),
            sections(first, second, b"\xff"),
            sections(first, second, b"\x08\x00\x01x\x00\x01\xff\0"),
            valid[:12] + b"\0\0\0\1" + valid[16:],
            valid + b"\x03\0\x04xPos\0\0\0\7",
        ):
            with self.subTest(end=bad[-12:]), self.assertRaises(ValueError):
                parse(bad, self.state)
        self.assertEqual(parse(valid, self.state), ("minecraft:full", None))

    def test_saved_lock_detects_a_one_byte_edit_in_an_opaque_array(self):
        case = coverage.SavedCoverage()
        case.setUp()
        self.addCleanup(case.doCleanups)
        body = sections(member(4))
        before = chunk(-32, -32, b"full", body)
        after = chunk(-1, -1, b"terrain", body)
        fixture(case.region, [(0, 2, 1, 3, before), (1, 0, 0, 0, b""),
                              (1023, 3, 1, 3, after)], 4)
        case.freeze()
        old = json.loads(case.lock.read_bytes())["anvil"]
        case.lock.unlink()
        data = bytearray(case.region.read_bytes())
        data[data.rindex(bytes([4]) * 64) + 32] ^= 1
        case.region.write_bytes(data)
        with self.assertRaisesRegex(ValueError, "wrong saved snapshot"):
            workload.freeze(case.spec / "spec.json", case.lock)
        self.assertFalse(case.lock.exists())
        case.freeze()
        new = json.loads(case.lock.read_bytes())["anvil"]
        self.assertEqual((new["full"], new["unfinished"], new["checked"]), (1, 1, 3))
        self.assertNotEqual(old["allocation_sha256"], new["allocation_sha256"])

    def test_intervening_bytes_between_opaque_arrays_must_match(self):
        def mixed(value, field):
            return member(value)[:-1] + field + b"\x0b\0\x01b" + struct.pack(">i", 32) + bytes([value]) * 128 + b"\0"

        text = b"\x08\0\x01t\0\x01x"
        for value in (0, 130, 255):
            self.assertEqual(parse(sections(mixed(value, text)), self.state), ("minecraft:full", None))
        for bad in (text[:-1] + b"\xff", text.replace(b"t", b"a"), text.replace(b"t", b"b"), text + text):
            with self.assertRaises(ValueError):
                parse(sections(mixed(12, bad)), self.state)

    def test_whole_lists_and_individual_compounds_spend_the_same_budget(self):
        data = sections(member(1), member(2))
        # Root, xPos, zPos, Status, list, two compounds and two arrays.
        with patch.object(audit, "MAX_VISITS", 9):
            self.assertEqual(parse(data, self.state), ("minecraft:full", None))
        self.assertIsNotNone(self.state.whole)
        self.assertTrue(self.state.members[0])
        with patch.object(audit, "MAX_VISITS", 8):
            for state in (None, self.state):
                with self.assertRaises(ValueError):
                    parse(data, state)
            with self.assertRaises(ValueError):
                parse(sections(member(99), member(99)), self.state)

    def test_array_body_can_vary_but_its_count_and_tail_are_validated(self):
        for tag, width in ((7, 1), (11, 4), (12, 8)):
            header = bytes([tag]) + b"\0\x01a"
            count = struct.pack(">i", 64 // width)
            suffix = b"\x08\0\x01s\0\x01x\0"
            region = header + count
            for body in (bytes(64), b"\xff" * 64):
                self.assertEqual(parse(sections(region + body + suffix), self.state), ("minecraft:full", None))
            for bad in (
                header + b"\xff" * 4 + bytes(64) + suffix,
                header + struct.pack(">i", 64 // width + 1) + bytes(64) + suffix,
                region + bytes(64) + suffix[:-2] + b"\xff\0",
                region + bytes(64) + suffix[:-1] + suffix,
                region + bytes(63),
            ):
                with self.subTest(tag=tag, tail=bad[-12:]), self.assertRaises(ValueError):
                    parse(sections(bad), self.state)

    def test_reuse_is_bounded_and_positive_only(self):
        def retained():
            saved = [self.state.whole[0]] if self.state.whole else []
            for choices in self.state.members:
                for prefix, tail, *_ in choices:
                    saved.append(prefix)
                    saved.extend(part for _, part in tail)
            self.assertTrue(all(type(part) is bytes for part in saved))
            return sum(map(len, saved))

        max_entry = b"\x08\0\x01x" + struct.pack(">H", 4089) + b"A" * 4089 + b"\0"
        parse(sections(*([max_entry] * 32)), self.state)
        self.assertIsNone(self.state.whole)
        self.assertEqual(retained(), 32 * 4096)
        for n in (64, 511, 1024, 8192, 64 * 1024):
            parse(sections(*([member(2, n)] * 35)), self.state)
            self.assertLessEqual(retained(), 192 * 1024)

    def test_decoded_buffers_are_released_without_cyclic_collection(self):
        class Buffer(bytearray):
            pass

        enabled = gc.isenabled()
        gc.disable()
        try:
            data = chunk(7, 9, b"full", sections(member(2)))
            for raw in (data, b"\x01" + data[1:], data[:-2], b"\x0a\xff\xff"):
                buf = Buffer(raw)
                ref = weakref.ref(buf)
                try:
                    audit.generation_status(buf, 7, 9, self.state)
                except ValueError:
                    self.assertNotEqual(raw, data)
                del buf
                self.assertIsNone(ref())
        finally:
            if enabled:
                gc.enable()
