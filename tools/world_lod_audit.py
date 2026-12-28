#!/usr/bin/env python3
"""Inventory a closed Horizon/Anvil world independently of the game and LOD cache.

python3 tools/world_lod_audit.py WORLD --manifest NEW.jsonl --bounds minecraft:overworld -32 0 32 1

Each optional half-open chunk rectangle requires a structural record at every
coordinate, even in missing regions. Use one --bounds per requested dimension.
Without bounds, only saved records are in scope. JSONL regions precede their
records. Unlisted slots in a complete header are absent. A zero location with
a timestamp is a possible deletion. Hashes cover
headers and stored payloads, not free space. Generation status is separate from
structural coverage and terrain fidelity. Only inspect a frozen snapshot.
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
import zlib

try:
    from xxhash import xxh32_intdigest as _xxh32
except ImportError:
    _xxh32 = None

MAX_NBT = 8 * 1024 * 1024
MAX_VISITS = 100_000
# Bound copied data to 192 KiB per scan. Keep one full list and up to
# eight layouts for each of its first 32 positions. Metadata is separate.
_LIST_BYTES = 65536
_MEMBERS = 32
_MEMBER_BYTES = 4096

# Mirrors the 26.3 registry in crates/horizon-world/src/chunk_status.rs.
STAGES = set("empty structure_starts structure_references biomes terrain features initialize_light light spawn full".split())


def _linked(info):
    # Windows name-surrogate tags include both symbolic links and junctions.
    # is_symlink() alone misses junctions, including on Python 3.11.
    return stat.S_ISLNK(info.st_mode) or bool(getattr(info, "st_reparse_tag", 0) & 0x20000000)


def _directory(folder):
    try:
        info = folder.lstat()
    except FileNotFoundError:
        return False
    if _linked(info):
        raise ValueError(f"linked directory: {folder}")
    if not stat.S_ISDIR(info.st_mode):
        raise ValueError(f"invalid directory: {folder}")
    return True


def catalog(db, root):
    # On-disk primary-key order avoids holding all paths or chunk IDs in RAM.
    db.execute("PRAGMA cache_size=-1024")
    db.execute("CREATE TABLE files(dim, rx, rz, path, identity TEXT UNIQUE, "
               "PRIMARY KEY(dim,rx,rz)) WITHOUT ROWID")

    def register(file, dim):
        match = re.fullmatch(r"r\.(-?[0-9]+)\.(-?[0-9]+)\.mca", file.name)
        # DirEntry.stat can return zero for the link count on Windows.
        info = Path(file.path).lstat()
        if not match or _linked(info) or not stat.S_ISREG(info.st_mode):
            raise ValueError(f"invalid region: {file.path}")
        if info.st_nlink != 1:
            raise ValueError(f"region has multiple links: {file.path}")
        # Bind mounts do not add a link. File IDs can exceed SQLite's i64.
        if not info.st_ino:
            raise ValueError(f"missing region file identity: {file.path}")
        identity = f"{info.st_dev}:{info.st_ino}"
        x, z = map(int, match.groups())
        if file.name != f"r.{x}.{z}.mca":
            raise ValueError(f"invalid region name: {file.name}")
        if not all(-(2**26) <= n < 2**26 for n in (x, z)):
            raise ValueError(f"chunk coordinate overflow: {file.name}")
        try:
            db.execute("INSERT INTO files VALUES(?,?,?,?,?)", (dim, x, z, file.path, identity))
        except sqlite3.IntegrityError:
            raise ValueError(f"duplicate region {dim} ({x}, {z})") from None

    def visit(folder, dim=None, parts=None):
        if not _directory(folder):
            return
        with os.scandir(folder) as entries:
            for entry in entries:
                if dim is not None and entry.name.casefold().endswith(".mca.horizon-pending"):
                    raise ValueError(f"unresolved region write: {entry.path}")
                if dim is not None and entry.name.casefold().endswith(".mca"):
                    register(entry, dim)
                elif parts is not None:
                    if entry.is_symlink() or (os.name == "nt" and _linked(entry.stat(follow_symlinks=False))):
                        raise ValueError(f"linked dimension entry: {entry.path}")
                    if entry.is_dir(follow_symlinks=False):
                        # A region folder can also be part of another ID, e.g.
                        # lab:hill and lab:hill/region/cave. Visit its children.
                        owner = None
                        if len(parts) >= 2 and entry.name.casefold() == "region":
                            if entry.name != "region":
                                raise ValueError(f"invalid region directory: {entry.path}")
                            owner = parts[0] + ":" + "/".join(parts[1:])
                        visit(Path(entry.path), owner, parts + [entry.name])

    legacy = {}
    for name, dim in (("", "overworld"), ("DIM-1", "the_nether"), ("DIM1", "the_end")):
        if not _directory(root / name):
            continue
        before = db.total_changes
        visit(root / name / "region", "minecraft:" + dim)
        legacy[dim] = db.total_changes - before
    visit(root / "dimensions", parts=[])
    db.commit()
    # save::migrate_legacy only moves a directory if the destination is
    # absent. Preserve the census of shadowed files but fail coverage.
    return sum(n for dim, n in legacy.items()
               if n and (root / "dimensions/minecraft" / dim / "region").exists())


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


class _Validated:
    """Local to one audit. Keep copied bytes, never the decoded chunk."""

    def __init__(self):
        self.whole = None
        self.misses = 0
        self.cooldown = 0
        self.members = [()] * _MEMBERS

    def find(self, i, data, pos):
        for prefix, tail, size, cost, _ in self.members[i]:
            if pos + size > len(data) or not data.startswith(prefix, pos):
                continue
            for offset, part in tail:
                if not data.startswith(part, pos + offset):
                    break
            else:
                return size, cost
        return None

    def remember(self, i, data, start, end, gaps, cost):
        # Only omit array bodies, after their bounds have been checked.
        # Their type, name, length and the final compound end marker are
        # compared at the same offsets on every hit.
        size = end - start
        saved = size - sum(hi - lo for lo, hi in gaps)
        if size < 64 or saved > _MEMBER_BYTES:
            return
        cursor, parts = start, []
        for lo, hi in gaps:
            parts.append((cursor - start, bytes(data[cursor:lo])))
            cursor = hi
        parts.append((cursor - start, bytes(data[cursor:end])))
        entries = [(parts[0][1], parts[1:], size, cost, saved)]
        for entry in self.members[i]:
            saved += entry[4]
            if len(entries) == 8 or saved > _MEMBER_BYTES:
                break
            entries.append(entry)
        self.members[i] = entries


def generation_status(data, x, z, validated=None):
    """Validate one complete named NBT compound without materializing its arrays or lists."""
    pos = visits = 0
    gaps = None
    root = {}
    widths = (0, 1, 2, 4, 8, 4, 8)

    def take(n):
        nonlocal pos
        if n < 0 or pos + n > len(data):
            raise ValueError
        pos += n
        return pos - n

    def string():
        n, = struct.unpack_from(">H", data, take(2))
        start = take(n)
        # Java's modified UTF-8 writes NUL in two bytes and encodes surrogate pairs.
        raw = data[start:pos]
        if raw.isascii():
            return raw.decode("ascii")
        return raw.replace(b"\xc0\x80", b"\0").decode("utf-8", "surrogatepass")

    def count():
        n, = struct.unpack_from(">i", data, take(4))
        if n < 0:
            raise ValueError
        return n

    def read(tag, depth):
        nonlocal pos, visits, gaps
        visits += 1
        if depth > 64 or visits > MAX_VISITS:
            raise ValueError
        if 1 <= tag <= 6:
            start = take(widths[tag])
            if tag == 3:
                return struct.unpack_from(">i", data, start)[0]
        elif tag in (7, 11, 12):
            size = count() * {7: 1, 11: 4, 12: 8}[tag]
            start = take(size)
            if gaps is not None and size and len(gaps) < 4:
                gaps.append((start, pos))
        elif tag == 8:
            return string()
        elif tag == 9:
            inner = data[take(1)]
            n = count()
            if inner > 12 or (not inner and n):
                raise ValueError
            if inner <= 6:
                take(n * widths[inner])
            elif inner == 10 and depth == 1 and n and validated is not None:
                # Direct children of the root still supply status and position.
                # This list's self-delimiting compounds always start at depth
                # two. Match all interpreted bytes and charge all nested visits.
                start, prior = pos - 5, visits
                cached = validated.whole
                if cached and data.startswith(cached[0], start):
                    validated.misses = 0
                    pos = start + len(cached[0])
                    visits += cached[1]
                    if visits > MAX_VISITS:
                        raise ValueError
                    return
                # When every layout changes, stop copying and comparing
                # for the next 32 lists. Resume on a different workload.
                if validated.cooldown:
                    validated.cooldown -= 1
                    for _ in range(n):
                        read(10, 2)
                    return
                reused = False
                for i in range(n):
                    hit = validated.find(i, data, pos) if i < _MEMBERS else None
                    if hit:
                        reused = True
                        pos += hit[0]
                        visits += hit[1]
                        if visits > MAX_VISITS:
                            raise ValueError
                    else:
                        at, before = pos, visits
                        gaps = [] if i < _MEMBERS else None
                        read(10, 2)
                        if gaps is not None:
                            validated.remember(i, data, at, pos, gaps, visits - before)
                            gaps = None
                validated.misses = 0 if reused else validated.misses + 1
                if validated.misses >= 12:
                    validated.misses = 0
                    validated.cooldown = 32
                if 64 <= pos - start <= _LIST_BYTES:
                    # Include the element type and count in the match.
                    validated.whole = (bytes(data[start:pos]), visits - prior)
            else:
                for _ in range(n):
                    read(inner, depth + 1)
        elif tag == 10:
            seen = set()
            while kind := data[take(1)]:
                key = string()
                if key in seen:
                    raise ValueError
                seen.add(key)
                value = read(kind, depth + 1)
                if not depth and key in ("Status", "xPos", "zPos"):
                    root[key] = value
        else:
            raise ValueError

    try:
        if data[take(1)] != 10:
            raise ValueError
        string()
        read(10, 0)
    finally:
        # The recursive closure otherwise keeps the entire decoded chunk
        # alive until cyclic collection, including after malformed input.
        del read
    if pos != len(data):
        raise ValueError
    if (root.get("xPos"), root.get("zPos")) != (x, z):
        return None, "missing_or_wrong_position"
    status = root.get("Status")
    if not isinstance(status, str):
        return None, "missing_or_invalid_status"
    stage = status.removeprefix("minecraft:")
    if stage not in STAGES:
        return None, "unknown_status"
    return "minecraft:" + stage, None


def _lz4_checksum(data):
    """The game's XXH32 Checksum adapter uses this seed and the low 28 bits."""
    if _xxh32 is not None:
        return _xxh32(data, seed=0x9747b28c) & 0x0fffffff
    p1, p2, p3, p4, p5 = 2654435761, 2246822519, 3266489917, 668265263, 374761393
    seed, mask = 0x9747b28c, 0xffffffff

    def rotate(x, bits):
        x &= mask
        return ((x << bits) | (x >> (32 - bits))) & mask

    bulk = len(data) & ~15
    if bulk:
        a, b, c, d = seed + p1 + p2, seed + p2, seed, seed - p1
        for w, x, y, z in struct.iter_unpack("<4I", memoryview(data)[:bulk]):
            a = rotate(a + w * p2, 13) * p1
            b = rotate(b + x * p2, 13) * p1
            c = rotate(c + y * p2, 13) * p1
            d = rotate(d + z * p2, 13) * p1
        h = rotate(a, 1) + rotate(b, 7) + rotate(c, 12) + rotate(d, 18)
    else:
        h = seed + p5
    h += len(data)
    while bulk + 4 <= len(data):
        word, = struct.unpack_from("<I", data, bulk)
        h = rotate(h + word * p3, 17) * p4
        bulk += 4
    for byte in data[bulk:]:
        h = rotate(h + byte * p5, 11) * p1
    h &= mask
    h = ((h ^ (h >> 15)) * p2) & mask
    h = ((h ^ (h >> 13)) * p3) & mask
    return (h ^ (h >> 16)) & 0x0fffffff


def _lz4_expand(block, size, capacity):
    """Decode one independent block with the pinned Java reader's end checks."""
    out = bytearray()
    pos = 0

    def run(n):
        nonlocal pos
        if n == 15:
            while True:
                if pos == len(block):
                    raise ValueError
                extra = block[pos]
                pos += 1
                n += extra
                if extra < 255:
                    break
        return n

    while pos < len(block):
        token = block[pos]
        pos += 1
        count = run(token >> 4)
        end = pos + count
        left = size - len(out) - count
        if end > len(block) or left < 0:
            raise ValueError
        out.extend(block[pos:end])
        # The fast decoder's eight-byte copy guard uses the input buffer
        # capacity. The stream also checks the exact consumed byte count.
        if left < 8 or capacity - end < 8:
            if left or end != len(block):
                raise ValueError
            return out
        if end + 2 > len(block):
            raise ValueError
        distance = block[end] | block[end + 1] << 8
        pos = end + 2
        count = 4 + run(token & 15)
        if distance > len(out) or count > left:
            raise ValueError
        if not distance:
            # The pinned reader fills a zero-distance match with zeros.
            out.extend(bytes(count))
        elif count <= distance:
            start = len(out) - distance
            out.extend(out[start:start + count])
        else:
            # Overlap repeats the already decoded prefix of the match.
            copies, tail = divmod(count, distance)
            pattern = out[-distance:]
            out.extend(pattern * copies)
            out.extend(pattern[:tail])
    raise ValueError


def _lz4_payload(stream, length, digest):
    """Read LZ4Block records within the payload and cumulative NBT limits."""
    def take(n):
        nonlocal length
        if n > length:
            raise ValueError
        part = stream.read(min(n, 65536))
        if len(part) < n:
            part = bytearray(part)
            while len(part) < n:
                more = stream.read(min(n - len(part), 65536))
                if not more:
                    raise ValueError("short_payload")
                part.extend(more)
        length -= n
        digest.update(part)
        return part

    data = bytearray()
    capacity = 21
    try:
        while True:
            magic, token, packed, size, check = struct.unpack("<8sBIII", take(21))
            method = token >> 4
            if magic != b"LZ4Block" or method not in (1, 2):
                raise ValueError
            if not size:
                if packed or check or length:
                    raise ValueError
                return data, 0, None
            if (size > 1 << (10 + (token & 15)) or not packed
                    or packed > size + size // 255 + 16 or (method == 1 and packed != size)):
                raise ValueError
            if size > MAX_NBT - len(data):
                return data, length, "nbt_limit"
            block = take(packed)
            if method == 2:
                if packed > capacity:
                    capacity = max(packed, capacity * 3 // 2)
                block = _lz4_expand(block, size, capacity)
            if _lz4_checksum(block) != check:
                raise ValueError
            data.extend(block)
    except ValueError:
        return data, length, "invalid_compression"


def payload(stream, length, row, validated=None):
    # Keep hashing every stored byte even if the status decoder rejects the stream.
    digest = hashlib.sha256()
    codec = row["codec"]
    decoder = zlib.decompressobj(31 if codec == 1 else 15) if codec in (1, 2) else None
    if codec == 4:
        data, length, error = _lz4_payload(stream, length, digest)
    else:
        data, error = bytearray(), None
    while length:
        block = stream.read(min(length, 65536))
        if not block:
            raise ValueError("short_payload")
        digest.update(block)
        length -= len(block)
        if not error:
            try:
                data.extend(decoder.decompress(block, MAX_NBT + 1 - len(data)) if decoder else block)
                if len(data) > MAX_NBT:
                    error = "nbt_limit"
                elif decoder and decoder.unused_data:
                    error = "invalid_compression"
            except zlib.error:
                error = "invalid_compression"
    if decoder and not error and not decoder.eof:
        error = "invalid_compression"
    status = None
    if not error:
        try:
            status, error = generation_status(data, row["x"], row["z"], validated)
        except ValueError:
            error = "invalid_nbt"
    row["generation_status"] = status
    if error:
        row["status_error"] = error
    return digest.hexdigest()


def inspect_record(f, size, row, totals, validated=None):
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
        if _linked(info) or not stat.S_ISREG(info.st_mode):
            raise ValueError("invalid_external")
        n = info.st_size
        totals["external_bytes"] += n
        if not 0 < n <= 64 * 1024 * 1024:
            raise ValueError("invalid_external_size")
        with path.open("rb") as data:
            fingerprint = payload(data, n, row, validated)
    else:
        if not 1 < length <= sectors * 4096 - 4:
            raise ValueError("invalid_length")
        n = length - 1
        fingerprint = payload(f, n, row, validated)
    row.update(payload_bytes=n, sha256=fingerprint)
    totals["payload_bytes"] += n
    totals["peak_payload_bytes"] = max(totals["peak_payload_bytes"], n)


def _rectangles(bounds):
    """Accept the original single bound or a sequence of dimension bounds."""
    if not bounds:
        return {}
    regions = {}
    for dim, x0, z0, x1, z1 in ([bounds] if isinstance(bounds[0], str) else bounds):
        if not dim or dim in regions:
            raise ValueError(f"empty or duplicate bounds dimension: {dim!r}")
        if x1 <= x0 or z1 <= z0:
            raise ValueError(f"empty or inverted bounds for {dim}")
        regions[dim] = (x0, z0, x1, z1)
    return regions


def audit(root, manifest=None, bounds=None, *, observe=None):
    """Hash every canonical row. Optionally pass each row to a local coverage check."""
    totals = Counter(dict.fromkeys((
        "regions", "region_bytes", "peak_region_bytes", "external_bytes", "payload_bytes",
        "peak_payload_bytes", "allocated", "structural", "corrupt", "unknown_slots",
        "absent", "possible_deletions", "manifest_bytes",
    ), 0))
    digest = hashlib.sha256()
    errors = Counter()
    statuses, status_errors = Counter(), Counter()

    def emit(**row):
        line = (json.dumps(row, sort_keys=True, separators=(",", ":")) + "\n").encode()
        digest.update(line)
        totals["manifest_bytes"] += len(line)
        if manifest is not None:
            manifest.write(line)
        if observe is not None:
            observe(row)

    # Private to this scan. Never supplied by the world or manifest.
    validated = _Validated()
    rectangles = _rectangles(bounds)
    covered = Counter()
    with closing(sqlite3.connect("")) as db:
        shadowed = catalog(db, root)
        if shadowed:
            errors["shadowed_legacy_regions"] = shadowed
        emit(format="horizon-anvil-inventory-v2")
        for dim, rx, rz, path in db.execute("SELECT dim,rx,rz,path FROM files ORDER BY dim,rx,rz"):
            rectangle = rectangles.get(dim)
            if rectangle:
                x0, z0, x1, z1 = rectangle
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
                        inspect_record(f, size, row, totals, validated)
                    except ValueError as e:
                        row["error"] = str(e)
                        errors[str(e)] += 1
                        totals["corrupt"] += 1
                    else:
                        totals["structural"] += 1
                        if row["generation_status"] is None:
                            status_errors[row["status_error"]] += 1
                        else:
                            statuses[row["generation_status"]] += 1
                        if rectangle and x0 <= x < x1 and z0 <= z < z1:
                            covered[dim] += 1
                    emit(**row)
    if not totals["structural"]:
        errors["no_structural_records"] += 1
    coverage = {}
    for dim, (x0, z0, x1, z1) in rectangles.items():
        required = (x1 - x0) * (z1 - z0)
        coverage[dim] = dict(required=required, covered=covered[dim], gaps=required - covered[dim])
        totals.update(coverage[dim])
    full = statuses["minecraft:full"]
    result = dict(totals, bounds=bounds, errors=dict(errors), manifest_sha256=digest.hexdigest(),
                  generation_statuses=dict(statuses), status_errors=dict(status_errors),
                  full_chunks=full, proto_chunks=sum(statuses.values()) - full,
                  unknown_status_chunks=sum(status_errors.values()),
                  ok=not errors and not totals["gaps"])
    if len(coverage) > 1:
        result["coverage"] = coverage
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("world", type=Path)
    parser.add_argument("--manifest", type=Path, help="new JSONL file outside the world")
    parser.add_argument("--bounds", nargs=5, action="append", metavar=("DIM", "X0", "Z0", "X1", "Z1"),
                        help="require a rectangle of chunks, repeat for different dimensions")
    args = parser.parse_args(argv)
    try:
        root = args.world
        resolved = root.resolve(strict=True)
        if args.manifest and args.manifest.resolve().is_relative_to(resolved):
            raise ValueError("write the manifest outside the world")
        bounds = [(dim, *map(int, coordinates)) for dim, *coordinates in args.bounds or []]
        _rectangles(bounds)  # Validate every argument before creating a manifest.
        if len(bounds) == 1:
            bounds = bounds[0]
        with args.manifest.open("xb") if args.manifest else nullcontext() as out:
            report = audit(root, out, bounds or None)
    except (ValueError, OSError, sqlite3.Error, struct.error) as e:
        parser.error(str(e))
    print(json.dumps(report, sort_keys=True))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
