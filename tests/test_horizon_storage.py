"""Generated HLOD v2 regions for the registered mapping fixture, with a replaced record."""

import hashlib
import itertools
import json
from pathlib import Path
import struct
import tempfile
import unittest
from unittest import mock
import zlib

from tools import lod_storage_bench as hlod
from tools.horizon_proof import storage
from tools.horizon_proof.proof_check import digest


def region(chunks):
    rx, rz = chunks[0][0] >> 5, chunks[0][1] >> 5
    blob = bytearray(struct.pack("<4sIQii", b"HLOD", 2, 47, rx, rz))
    for x, z, raw in chunks:
        data = hlod.deflate(raw)
        word = (len(data) - 1) << 10 | (z & 31) << 5 | (x & 31)
        blob.extend(struct.pack("<II", word, zlib.crc32(struct.pack("<QiiI", 47, x, z, len(data)) + data)))
        blob.extend(data)
    return bytes(blob)


def fixture(root, workload):
    image = root / "storage-image"
    (image / "0").mkdir(parents=True)
    profile = dict(schema="horizon-storage-1", kind="capture", run="fixture", device="test",
                   workload_sha256=workload, observer_sha256="de" * 32, block_bytes=4096,
                   page_cap=32768, zlib=zlib.ZLIB_RUNTIME_VERSION, canonical={})
    summary = dict(hlp2_minimum_bytes=0, hlp2_plans={}, obsolete_record_bytes=0)
    for rx, rz in itertools.product((-1, 0), repeat=2):
        chunks = [(x, rz, struct.pack("<BiIHH", 1, x + 60, 71, 3, 0) * 256)
                  for x in range(2 * rx, 2 * rx + 2)]
        if (rx, rz) == (0, 0):
            chunks.append((9, 8, bytes(768)))
        name = f"0/r.{rx}.{rz}.hlod"
        records = [(chunks[0][0], rz, bytes(768)), *chunks]
        data = region(records)
        (image / name).write_bytes(data)
        summary["obsolete_record_bytes"] += len(data) - len(region(chunks))
        canonical = struct.pack("<4sIQ", b"HLOD", 1, 47)
        canonical += b"".join(struct.pack("<iiI", x, z, len(raw)) + raw for x, z, raw in chunks)
        profile["canonical"][name] = hashlib.sha256(canonical).hexdigest()
        size, plan = hlod.optimize(chunks, profile["page_cap"])
        summary["hlp2_plans"][name] = plan
        summary["hlp2_minimum_bytes"] += size
    (image / "index").write_bytes(b"test")
    spec = root / "storage-profile.json"
    spec.write_text(json.dumps(profile))
    rows = [dict(profile_sha256=digest(spec))]
    logical = 0
    for i, path in enumerate([None, *sorted(p for p in image.rglob("*") if p.is_file())]):
        raw = bytes(4097) if path is None else path.read_bytes()
        if path:
            logical += len(raw)
        rows.append(dict(seq=i, ns=i, path="scratch" if path is None else path.relative_to(image).as_posix(),
                         size=len(raw), allocated=8192 if not path else 4096, platform_bytes=(2 + i)*4096,
                         sha256=hashlib.sha256(raw).hexdigest()))
    rows.append(dict(seq=6, ns=6, path="scratch", size=None, allocated=0, platform_bytes=20480, sha256=None))
    rows.append(dict(seq=7, ns=10**9, lost_events=0, platform_bytes=20480))
    events = root / "storage.jsonl"
    events.write_text("".join(json.dumps(e) + "\n" for e in rows))
    summary.update(logical_lod_bytes=logical, allocated_lod_bytes=20480, temp_disk_peak_bytes=28672)
    return digest(spec), events, summary


class Storage(unittest.TestCase):
    def test_page_cap_counts_complete_decoded_chunks(self):
        raw = struct.pack("<BiIHH", 1, 70, 71, 3, 0) * 256
        chunks = [(0, 0, raw)]
        self.assertLess(len(hlod.deflate(raw)), len(raw) - 1)
        with self.assertRaisesRegex(ValueError, "decoded page cap"):
            storage.minimum(47, chunks, len(raw) - 1)
        _, plan = storage.minimum(47, chunks, len(raw))
        self.assertEqual(hlod.reopen(hlod.frame(47, chunks, plan), len(raw)), (47, chunks))

    def test_resident_index_exceeds_the_scope_of_dense_block_accounting(self):
        with tempfile.TemporaryDirectory() as home:
            events = Path(home) / "events.jsonl"
            rows = [dict(profile_sha256="cd" * 32),
                    dict(seq=0, ns=0, path="index", size=21, sha256=hashlib.sha256(bytes(21)).hexdigest(),
                         allocated=24, platform_bytes=24),
                    dict(seq=1, ns=1, lost_events=0, platform_bytes=24)]
            events.write_text("".join(json.dumps(row) + "\n" for row in rows))
            with self.assertRaisesRegex(ValueError, "invalid file allocation"):
                storage.allocations(events, "cd" * 32, 4096, 1)

    def test_all_short_partitions_and_codecs(self):
        chunks = [(i, 0, bytes(768)) for i in range(4)]

        def layouts(left):
            if not left:
                yield []
            for width, codec in itertools.product((1, 2, 4), hlod.CODECS):
                if width <= left:
                    for tail in layouts(left - width):
                        yield [(width, codec), *tail]

        optimum, _ = storage.minimum(47, chunks, 3072)
        self.assertEqual(optimum, min(len(hlod.frame(47, chunks, plan)) for plan in layouts(4)))

    def test_a_lossless_but_dominated_layout_cannot_claim_the_minimum(self):
        chunks = [(0, 0, bytes(768))]
        plan = [(1, "raw")]
        with mock.patch.object(hlod, "optimize", return_value=(len(hlod.frame(47, chunks, plan)), plan)):
            with self.assertRaisesRegex(ValueError, "unattained"):
                storage.minimum(47, chunks, 768)

    def test_meter_ledger_requires_complete_atomic_updates(self):
        with tempfile.TemporaryDirectory() as home:
            checksum, events, _ = fixture(Path(home), "ab" * 32)
            rows = [json.loads(line) for line in events.read_text().splitlines()]
            for n, change in [(0, dict(profile_sha256="cd" * 32)), (1, dict(allocated=4096)),
                              (2, dict(platform_bytes=0)), (2, dict(seq=0)), (2, dict(path="../x")),
                              (3, dict(ns=0)), (7, dict(path="absent")), (8, dict(lost_events=1)),
                              (8, dict(ns=10**9 - 1))]:
                events.write_text("".join(json.dumps({**row, **(change if i == n else {})}) + "\n"
                                         for i, row in enumerate(rows)))
                with self.subTest(change=change), self.assertRaises(ValueError):
                    storage.allocations(events, checksum, 4096, 10**9)
