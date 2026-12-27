#!/usr/bin/env python3
"""Inventory a closed Horizon/Anvil world independently of the game and LOD cache.

python3 tools/world_lod_audit.py WORLD --manifest NEW.jsonl --bounds minecraft:overworld -32 0 32 1

The optional half-open chunk rectangle requires a structural record at every
coordinate, even in missing regions. Without bounds, only saved records are in
scope. JSONL regions precede their records. Unlisted slots in a complete header
are absent. A zero location with a timestamp is a possible deletion. Hashes cover
headers and stored payloads, not free space. This does not decode NBT, distinguish
protochunks or prove terrain fidelity. Use a frozen snapshot, never a live save.
"""
import argparse
from collections import Counter
from contextlib import closing, nullcontext
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import stat
import struct
import sys


def catalog(db, root):
    # On-disk primary-key order avoids holding all paths or chunk IDs in RAM.
    db.execute("PRAGMA cache_size=-1024")
    db.execute("CREATE TABLE files(dim, rx, rz, path, PRIMARY KEY(dim,rx,rz)) WITHOUT ROWID")

    def regions(folder, dim):
        if folder.is_symlink():
            raise ValueError(f"linked region directory: {folder}")
        if not folder.exists():
            return
        with os.scandir(folder) as files:
            for file in files:
                if not file.name.endswith(".mca"):
                    continue
                m = re.fullmatch(r"r\.(-?[0-9]+)\.(-?[0-9]+)\.mca", file.name)
                if not m or not file.is_file(follow_symlinks=False):
                    raise ValueError(f"invalid region: {file.path}")
                x, z = map(int, m.groups())
                if not all(-(2**26) <= n < 2**26 for n in (x, z)):
                    raise ValueError(f"chunk coordinate overflow: {file.name}")
                try:
                    db.execute("INSERT INTO files VALUES(?,?,?,?)", (dim, x, z, file.path))
                except sqlite3.IntegrityError:
                    raise ValueError(f"duplicate region {dim} ({x}, {z})") from None

    def dimensions(folder, parts):
        if folder.is_symlink():
            raise ValueError(f"linked dimension directory: {folder}")
        with os.scandir(folder) as entries:
            for entry in entries:
                if entry.is_symlink():
                    raise ValueError(f"linked dimension entry: {entry.path}")
                if entry.is_dir():
                    if len(parts) >= 2 and entry.name == "region":
                        regions(Path(entry.path), parts[0] + ":" + "/".join(parts[1:]))
                    else:
                        dimensions(Path(entry.path), parts + [entry.name])

    for name, dim in (("", "overworld"), ("DIM-1", "the_nether"), ("DIM1", "the_end")):
        if (root / name).is_symlink():
            raise ValueError(f"linked dimension: {name}")
        regions(root / name / "region", "minecraft:" + dim)
    if (root / "dimensions").exists() or (root / "dimensions").is_symlink():
        dimensions(root / "dimensions", [])
    db.commit()


def overlaps(locations):
    # The interval with the furthest end is sufficient to mark both owners,
    # including nested intervals. Never allocate a bitmap up to an unchecked offset.
    end = 0
    bad = set()
    for start, count, i in sorted((n >> 8, n & 255, i) for i, n in enumerate(locations) if n & 255):
        if start < end:
            bad.update((owner, i))
        if start + count > end:
            end, owner = start + count, i
    return bad


def payload(stream, length):
    digest = hashlib.sha256()
    while length:
        block = stream.read(min(length, 65536))
        if not block:
            raise ValueError("short_payload")
        digest.update(block)
        length -= len(block)
    return digest.hexdigest()


def inspect_record(f, size, row, totals):
    start, sectors = row["sector"], row["sectors"]
    if start < 2 or not sectors or (start + sectors) * 4096 > size:
        raise ValueError("invalid_extent")
    f.seek(start * 4096)
    length, tag = struct.unpack(">IB", f.read(5))
    row.update(codec=tag & 127, external=bool(tag & 128))
    if row["codec"] not in (1, 2, 3, 4):
        raise ValueError("unknown_codec")
    if row["external"]:
        if length != 1:
            raise ValueError("invalid_stub")
        path = Path(f.name).with_name(f"c.{row['x']}.{row['z']}.mcc")
        try:
            info = path.lstat()
        except FileNotFoundError:
            raise ValueError("missing_external") from None
        if not stat.S_ISREG(info.st_mode):
            raise ValueError("invalid_external")
        n = info.st_size
        totals["external_bytes"] += n
        if not 0 < n <= 64 * 1024 * 1024:
            raise ValueError("invalid_external_size")
        with path.open("rb") as data:
            fingerprint = payload(data, n)
    else:
        if not 1 < length <= sectors * 4096 - 4:
            raise ValueError("invalid_length")
        n = length - 1
        fingerprint = payload(f, n)
    row.update(payload_bytes=n, sha256=fingerprint)
    totals["payload_bytes"] += n
    totals["peak_payload_bytes"] = max(totals["peak_payload_bytes"], n)


def audit(root, manifest=None, bounds=None):
    totals = Counter(dict.fromkeys((
        "regions", "region_bytes", "peak_region_bytes", "external_bytes", "payload_bytes",
        "peak_payload_bytes", "allocated", "structural", "corrupt", "unknown_slots",
        "absent", "possible_deletions", "manifest_bytes",
    ), 0))
    digest = hashlib.sha256()
    errors = Counter()

    def emit(**row):
        line = (json.dumps(row, sort_keys=True, separators=(",", ":")) + "\n").encode()
        digest.update(line)
        totals["manifest_bytes"] += len(line)
        if manifest is not None:
            manifest.write(line)

    covered = 0
    if bounds:
        target, x0, z0, x1, z1 = bounds
        if x1 <= x0 or z1 <= z0:
            raise ValueError("empty or inverted bounds")
    with closing(sqlite3.connect("")) as db:
        catalog(db, root)
        emit(format="horizon-anvil-inventory-v1")
        for dim, rx, rz, path in db.execute("SELECT * FROM files ORDER BY dim,rx,rz"):
            with open(path, "rb") as f:
                size = os.fstat(f.fileno()).st_size
                totals["regions"] += 1
                totals["region_bytes"] += size
                totals["peak_region_bytes"] = max(totals["peak_region_bytes"], size)
                header = f.read(8192)
                region = dict(dim=dim, rx=rx, rz=rz, region_bytes=size,
                              header_sha256=hashlib.sha256(header).hexdigest())
                if len(header) < 8192:
                    errors["short_header"] += 1
                    totals["unknown_slots"] += 1024
                    emit(**region, error="short_header")
                    continue
                emit(**region)
                locations = struct.unpack_from(">1024I", header)
                bad = overlaps(locations)
                for i, loc in enumerate(locations):
                    timestamp, = struct.unpack_from(">I", header, 4096 + 4 * i)
                    x, z = 32 * rx + (i & 31), 32 * rz + (i >> 5)
                    if not loc:
                        if timestamp:
                            totals["possible_deletions"] += 1
                            emit(dim=dim, x=x, z=z, timestamp=timestamp, possible_deletion=True)
                        else:
                            totals["absent"] += 1
                        continue
                    totals["allocated"] += 1
                    row = dict(dim=dim, x=x, z=z, timestamp=timestamp, sector=loc >> 8, sectors=loc & 255)
                    try:
                        if i in bad:
                            raise ValueError("overlap")
                        inspect_record(f, size, row, totals)
                    except ValueError as e:
                        row["error"] = str(e)
                        errors[str(e)] += 1
                        totals["corrupt"] += 1
                    else:
                        totals["structural"] += 1
                        if bounds and dim == target and x0 <= x < x1 and z0 <= z < z1:
                            covered += 1
                    emit(**row)
    if not totals["structural"]:
        errors["no_structural_records"] += 1
    if bounds:
        totals["required"] = (x1 - x0) * (z1 - z0)
        totals["covered"] = covered
        totals["gaps"] = totals["required"] - covered
    return dict(totals, bounds=bounds, errors=dict(errors), manifest_sha256=digest.hexdigest(),
                ok=not errors and not totals["gaps"])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("world", type=Path)
    parser.add_argument("--manifest", type=Path, help="new JSONL file outside the world")
    parser.add_argument("--bounds", nargs=5, metavar=("DIM", "X0", "Z0", "X1", "Z1"))
    args = parser.parse_args(argv)
    try:
        root = args.world.resolve(strict=True)
        if args.manifest and args.manifest.resolve().is_relative_to(root):
            raise ValueError("write the manifest outside the world")
        bounds = args.bounds
        if bounds:
            bounds = (bounds[0], *map(int, bounds[1:]))
        with args.manifest.open("xb") if args.manifest else nullcontext() as out:
            report = audit(root, out, bounds)
    except (ValueError, OSError, sqlite3.Error, struct.error) as e:
        parser.error(str(e))
    print(json.dumps(report, sort_keys=True))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
