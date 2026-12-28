"""Reconcile a closed HLOD v2 image and its allocation trace, then challenge its logical size."""

from bisect import bisect_right
from collections import defaultdict
import hashlib
import json
import re
import struct
import zlib

from .. import lod_storage_bench as hlod
from .mapping import rows
from .proof_check import digest, require
from .residency import fields, number

METRICS = ("allocated_lod_bytes", "temp_disk_peak_bytes", "logical_lod_bytes",
           "obsolete_record_bytes", "hlp2_minimum_bytes")


def minimum(key, chunks, cap):
    """Reprice HLP2 suffixes independently of the forward optimizer."""
    cost, plan = hlod.optimize(chunks, cap)
    blob = hlod.frame(key, chunks, plan)
    require(hlod.reopen(blob, cap) == (key, chunks), "lossy HLP2 partition")
    # Independent 22-byte header, 4-byte directory checksum, 15 bytes
    # per page and 6 bytes per entry. Each page resets the predictor.
    suffix = {len(chunks): 26}
    for start in reversed(range(len(chunks))):
        choices = []
        for n in (1, 2, 4, 8, 16, 32, 64):
            if start + n > len(chunks):
                break
            parts = [raw for _, _, raw in chunks[start:start + n]]
            if sum(map(len, parts)) > cap:
                break
            raw = b"".join(parts)
            delta = bytearray(raw)
            offset = len(parts[0])
            for a, b in zip(parts, parts[1:]):
                if len(a) == len(b):
                    delta[offset:offset + len(a)] = bytes(x ^ y for x, y in zip(a, b))
                offset += len(b)
            lengths = [len(raw)]
            for source in (raw, delta):
                for level in (6, 9):
                    codec = zlib.compressobj(level, wbits=-15)
                    lengths.append(len(codec.compress(source)) + len(codec.flush()))
            choices.append(suffix[start + n] + 15 + n * 6 + min(lengths))
        suffix[start] = min(choices)
    require(suffix[0] == cost == len(blob), "unattained HLP2 minimum")
    return cost, plan


def inventory(folder):
    require(folder.resolve() == folder and folder.is_dir(), "missing storage image")
    files = {}
    # Walk explicitly so an unreadable subtree cannot disappear from the total.
    todo = [folder]
    while todo:
        for path in todo.pop().iterdir():
            require(not path.is_symlink(), "linked storage entry")
            if path.is_dir():
                todo.append(path)
                continue
            require(path.is_file() and path.stat().st_nlink == 1, "unsupported storage entry")
            files[path.relative_to(folder).as_posix()] = (path.stat().st_size, digest(path))
    return files


def allocations(events, profile_digest, unit, duration, meter=None):
    stream = rows(events)
    expected = {"profile_sha256": profile_digest}
    if meter is not None:
        expected["meter_sha256"] = meter
    require(next(stream, {}) == expected, "foreign storage capture or meter")
    total = peak = last = 0
    live = {}
    ended = False
    for seq, row in enumerate(stream):
        require(not ended and number(row.get("seq")) == seq, "lost storage event")
        last = number(row.get("ns"), last)
        if "lost_events" in row:
            fields(row, "seq ns lost_events platform_bytes")
            require(number(row["lost_events"]) == 0 and last >= duration, "incomplete storage capture")
            ended = True
        else:
            fields(row, "seq ns path size sha256 allocated platform_bytes")
            name = row["path"]
            require(type(name) is str and all(re.fullmatch(r"[A-Za-z0-9_-][A-Za-z0-9._-]*", p)
                                              for p in name.split("/")), "invalid storage path")
            old = live.pop(name, None)
            if old:
                total -= old[2]
            size, sha, allocated = row["size"], row["sha256"], number(row["allocated"])
            if size is None:
                require(old and sha is None and allocated == 0, "invalid storage removal")
            else:
                require(type(sha) is str and re.fullmatch("[a-f0-9]{64}", sha)
                        and allocated == (number(size) + unit - 1) // unit * unit, "invalid file allocation")
                live[name] = (size, sha, allocated)
                total += allocated
        require(number(row["platform_bytes"]) == total, "unreconciled storage total")
        peak = max(peak, total)
    require(ended, "missing storage end")
    return {k: v[:2] for k, v in live.items()}, total, peak


def reduce_image(profile, checksum, events, world, mapping, *, active_end_ns=0):
    fields(profile, "schema kind run device workload_sha256 observer_sha256 block_bytes page_cap zlib canonical")
    observer = profile["observer_sha256"]
    require(profile["schema"] == "horizon-storage-1" and profile["kind"] == "capture"
            and type(observer) is str and re.fullmatch("[0-9a-f]{64}", observer) and len(set(observer)) > 1,
            "invalid storage observer")
    cap = number(profile["page_cap"], 1)
    unit = number(profile["block_bytes"], 512)
    require(unit & (unit - 1) == 0 and cap <= hlod.MAX_INPUT and profile["zlib"] == zlib.ZLIB_RUNTIME_VERSION,
            "unsupported allocation or codec profile")
    coverage = mapping["coverage"]
    duration = max(coverage["duration_ns"], mapping["finish_ns_upper"], active_end_ns)
    files, total, peak = allocations(events, checksum, unit, duration, mapping["meter_sha256"])
    folder = events.with_name("storage-image")
    require(files == inventory(folder), "storage image does not match final ledger")
    names = {name for name in files if name.lower().endswith(".hlod")}
    oracle = profile["canonical"]
    require(type(oracle) is dict and set(oracle) == names and names, "wrong storage inventory")
    source = rows(world)
    dims = sorted(next(source)["bounds"])
    spans = defaultdict(list)
    for span in source:
        spans[span["dimension"], span["z"]].append((span["x0"], span["x1"]))
    count = obsolete = optimum = 0
    plans, keys = {}, {}
    for name in sorted(names):
        try:
            with (folder / name).open("rb") as stream:
                key, chunks, meta = hlod.read_hlod(stream)
        except (struct.error, zlib.error) as exc:
            raise ValueError("damaged HLOD file") from exc
        index = name.split("/")[0]
        x, z, _ = chunks[0]
        require(index.isdigit() and int(index) < len(dims) and meta["hlod_version"] == 2 and
                name == f"{int(index)}/r.{x >> 5}.{z >> 5}.hlod", "wrong HLOD version or location")
        dim = dims[int(index)]
        require(keys.setdefault(dim, key) == key, "inconsistent storage key")
        fingerprint = hashlib.sha256(hlod.SOURCE.pack(b"HLOD", 1, key))
        for x, z, raw in chunks:
            ranges = spans[dim, z]
            i = bisect_right(ranges, (x, 2**31)) - 1
            require(i >= 0 and x < ranges[i][1], "foreign stored chunk")
            fingerprint.update(hlod.RECORD.pack(x, z, len(raw)))
            fingerprint.update(raw)
            count += 1
        require(fingerprint.hexdigest() == oracle[name], "stored columns differ from oracle")
        obsolete += meta["source_bytes"] - meta["live_hlod_bytes"]
        size, plans[name] = minimum(key, chunks, cap)
        optimum += size
    # One normalized file per region, one live slot per chunk. Membership
    # and cardinality together require the full mapped set, including outliers.
    require(count == coverage["chunks"], "missing stored chunk")
    return dict(allocated_lod_bytes=total, temp_disk_peak_bytes=peak,
                logical_lod_bytes=sum(size for size, _ in files.values()), obsolete_record_bytes=obsolete,
                hlp2_minimum_bytes=optimum, hlp2_plans=plans)


def check_plans(actual, expected):
    require(json.dumps(actual, sort_keys=True) == json.dumps(expected, sort_keys=True),
            "wrong HLP2 partition")
