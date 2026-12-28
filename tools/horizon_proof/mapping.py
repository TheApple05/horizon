"""Reduce a frozen mapping job inventory and independently captured JSONL completions.

    python3 -m tools.horizon_proof.mapping PLAN.jsonl EVENTS.jsonl [--lock LOCK --world INVENTORY]

A structurally complete run can miss the deadline. No result proves fidelity
of the input oracle or a bound outside the declared inventory.
"""

import argparse
import hashlib
import json
from pathlib import Path
import re
import sqlite3
import sys

# Required predecessor in the same dimension. Visible handoff and independent
# reopen can overlap one another. Each output must match the frozen oracle.
PARENT = {"T1": None, "T2": "T1", "T3": "T2", "T4": "T3", "T5": "T3", "T6": "T4"}
# The complete world must survive reopen. Visibility (T5) can be a subset.
DURABLE_NEXT = {"T1": "T2", "T2": "T3", "T3": "T4", "T4": "T6"}
ZERO = {
    "T1": ("unresolved_records", "multiple_owners"),
    "T2": ("unknown_cells", "stale_cells", "pending_samples", "pending_detail"),
    "T3": ("dirty_parents", "dirty_edges", "pending_edits"),
    "T4": ("unsynced_writes", "pending_index"),
    "T5": ("pending_meshes", "pending_jobs", "transitions", "pending_fences", "unpresented"),
    "T6": ("repairs", "failed_queries", "unchecked_queries"),
}
HEX = re.compile("[0-9a-f]{64}")
LIMIT = 10_000_000_000


def require(condition, why):
    if not condition:
        raise ValueError(why)


def integer(n):
    return type(n) is int and 0 <= n < 2**63


def name(s):
    return isinstance(s, str) and 0 < len(s) <= 256 and s == s.strip() and s.isprintable()


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate key")
    return obj


def rows(path, checksum=None):
    with path.open("rb") as data:
        while line := data.readline(65537):
            require(len(line) <= 65536, "oversized JSONL row")
            if checksum is not None:
                checksum.update(line)
            obj = json.loads(line.decode("utf-8"), object_pairs_hook=unique)
            require(type(obj) is dict, "expected JSON object")
            yield obj


# A bound inventory partitions full-height chunk columns into horizontal runs.
# A saved run outside the generator rectangle remains mandatory at every stage.
def coord(n):
    return type(n) is int and -(2**31) <= n < 2**31


def interval(lo, hi):
    return coord(lo) and type(hi) is int and lo < hi <= 2**31


def span_fields(row, keys):
    require(type(row) is dict and set(row) == {"x0", "x1", "z", "revision"} | keys
            and interval(row["x0"], row["x1"]) and coord(row["z"]) and name(row["revision"]),
            "invalid source span")
    return row["z"], row["x0"], row["x1"]


def source_inventory(db, scope, lock, world):
    data = lock.read_bytes()
    require(hashlib.sha256(data).hexdigest() == scope["workload_sha256"], "foreign mapping workload lock")
    spec = json.loads(data.decode("utf-8"), object_pairs_hook=unique)
    require(spec["schema"] == "horizon-workload-lock-1" and spec["scenario"] == scope["workload"]
            and spec["cache"]["state"] == scope["cache"] and scope["cache"] in ("cold", "warm", "stale")
            and name(spec["cell"]) and integer(spec["duration_ns"]) and spec["duration_ns"] > 0,
            "wrong mapping workload or cache")
    checksum = hashlib.sha256()
    stream = rows(world, checksum)
    head = next(stream, {})
    require(set(head) == {"schema", "epoch", "revision", "world_sha256", "registry_sha256", "bounds"}
            and head["schema"] == "mapping-world-1" and integer(head["epoch"])
            and all(head[k] == scope[k] for k in ("epoch", "revision"))
            and all(isinstance(head[k], str) and HEX.fullmatch(head[k])
                    for k in ("world_sha256", "registry_sha256"))
            and head["world_sha256"] == spec["files"]["world"], "wrong mapping source snapshot")
    bounds = head["bounds"]
    require(type(bounds) is dict and set(bounds) == set(scope["dimensions"]), "wrong mapping dimensions")
    missing = {}
    for dim, rect in bounds.items():
        require(type(rect) is list and len(rect) == 4 and interval(rect[0], rect[2])
                and interval(rect[1], rect[3]), "invalid mapping bounds")
        missing[dim] = (rect[2] - rect[0]) * (rect[3] - rect[1])
    db.execute("""CREATE TABLE spans(dim TEXT, z INTEGER, x INTEGER, stop INTEGER, revision TEXT,
               expected TEXT, t1 TEXT, t2 TEXT, t6 TEXT, PRIMARY KEY(dim,z,x)) WITHOUT ROWID""")
    chunks = runs = 0
    previous = {}
    for row in stream:
        z, x0, x1 = span_fields(row, {"dimension", "expected"})
        dim = row["dimension"]
        require(name(dim) and dim in bounds and isinstance(row["expected"], str)
                and HEX.fullmatch(row["expected"]), "invalid inventory span")
        require(dim not in previous or previous[dim] <= (z, x0), "unordered or overlapping inventory spans")
        previous[dim] = (z, x1)
        left, top, right, bottom = bounds[dim]
        # Sorted, disjoint runs make clipped area an exact test, even when
        # saved records outside the rectangle could otherwise mask a hole.
        if top <= z < bottom:
            missing[dim] -= max(0, min(right, x1) - max(left, x0))
        db.execute("INSERT INTO spans(dim,z,x,stop,revision,expected) VALUES(?,?,?,?,?,?)",
                   (dim, z, x0, x1, row["revision"], row["expected"]))
        chunks += x1 - x0
        runs += 1
    require(checksum.hexdigest() == spec["files"]["world_manifest"], "wrong mapping inventory digest")
    require(not any(missing.values()), "mapping inventory gap")
    # Registered replay has the approved lock, never the private snapshot.
    # Check the independent allocation census against this exact inventory.
    scan = spec.get("anvil")
    counters = {"regions", "full", "unfinished", "possible_deletions", "checked"}
    require(type(scan) is dict and set(scan) == counters | {
        "schema", "world_sha256", "inventory_sha256", "allocation_sha256"
    } and scan["schema"] == "mapping-anvil-2" and scan["world_sha256"] == head["world_sha256"]
            and scan["inventory_sha256"] == checksum.hexdigest()
            and isinstance(scan["allocation_sha256"], str) and HEX.fullmatch(scan["allocation_sha256"])
            and all(integer(scan[key]) for key in counters)
            and scan["checked"] == scan["full"] + scan["unfinished"] + scan["possible_deletions"]
            and scan["checked"] <= min(chunks, 1024 * scan["regions"]), "invalid Anvil coverage lock")
    return dict(cell=spec["cell"], duration_ns=spec["duration_ns"], chunks=chunks, runs=runs, anvil=scan)


def claim_spans(db, key, dim, stage, spans):
    require(type(spans) is list, "missing span list")
    previous = {"T1": None, "T2": "T1", "T6": "T2"}[stage]
    producers = set()
    for row in spans:
        z, x0, x1 = span_fields(row, set() if stage == "T1" else {"actual"})
        source = db.execute(
            "SELECT stop,revision,expected,t1,t2,t6 FROM spans WHERE dim=? AND z=? AND x=?",
            (dim, z, x0),
        ).fetchone()
        require(source and source[:2] == (x1, row["revision"]), key + " unknown or stale span")
        require(stage == "T1" or source[2] == row["actual"], key + " changed span output")
        owners = dict(zip(("T1", "T2", "T6"), source[3:]))
        require(owners[stage] is None, key + " repeated span")
        if previous:
            require(owners[previous] is not None, key + " premature span")
            producers.add(owners[previous])
        db.execute(f"UPDATE spans SET {stage}=? WHERE dim=? AND z=? AND x=?", (key, dim, z, x0))
    if producers:
        # Only same-stage and immediate durable edges count. A direct T2
        # dependency on a T6 event cannot stand in for actual publication.
        ids = ",".join("?" for _ in producers)
        found = db.execute(f"""WITH RECURSIVE upstream(id) AS (
            SELECT ? UNION SELECT parent FROM links JOIN upstream ON child=upstream.id)
            SELECT COUNT(*) FROM upstream WHERE id IN ({ids})""", (key, *producers)).fetchone()
        require(found[0] == len(producers), key + " disconnected span")


def inventory(db, path, bound=False):
    checksum = hashlib.sha256()
    plan = rows(path, checksum)
    scope = next(plan, {})
    fields = {"schema", "dimensions", "epoch", "revision", "workload", "cache"}
    if bound:
        fields.add("workload_sha256")
        db.execute("CREATE TABLE links(child TEXT, parent TEXT, PRIMARY KEY(child,parent)) WITHOUT ROWID")
    require(set(scope) == fields and scope["schema"] == ("mapping-2" if bound else "mapping-1")
            and integer(scope["epoch"]), "bad mapping version, scope or epoch")
    for field in ("revision", "workload", "cache"):
        require(name(scope[field]), "bad " + field)
    dims = scope["dimensions"]
    require(
        type(dims) is list and dims and all(map(name, dims)) and len(set(dims)) == len(dims),
        "missing or repeated dimensions",
    )
    missing = {(dim, stage) for dim in dims for stage in PARENT}
    for job in plan:
        require(set(job) == {"id", "dimension", "stage", "after", "expected"}, "bad job")
        key, dim, stage = job["id"], job["dimension"], job["stage"]
        require(name(key) and dim in dims and stage in PARENT, "bad job identity")
        require(isinstance(job["expected"], str) and HEX.fullmatch(job["expected"]), key + " bad digest")
        deps = job["after"]
        require(
            type(deps) is list and all(map(name, deps)) and len(set(deps)) == len(deps),
            key + " invalid dependencies",
        )
        stages = set()
        for parent in deps:
            row = db.execute("SELECT dim, stage, consumed FROM jobs WHERE id=?", (parent,)).fetchone()
            require(row and row[0] == dim, key + " unknown, later or foreign prerequisite")
            stages.add(row[1])
            # Jobs are topologically ordered, so a path of same-stage merges
            # must eventually advance. Extra dependencies cannot skip a stage.
            if row[1] in DURABLE_NEXT and stage in (row[1], DURABLE_NEXT[row[1]]):
                if bound:
                    db.execute("INSERT INTO links VALUES(?,?)", (key, parent))
                if not row[2]:
                    db.execute("UPDATE jobs SET consumed=1 WHERE id=?", (parent,))
        need = PARENT[stage]
        require(need is None or need in stages, key + " missing predecessor")
        missing.discard((dim, stage))
        db.execute(
            "INSERT INTO jobs(id,dim,stage,hash,deps) VALUES(?,?,?,?,?)",
            (key, dim, stage, job["expected"], json.dumps(deps)),
        )
    require(not missing, "incomplete dimension or stage inventory")
    orphan = db.execute(
        "SELECT id FROM jobs WHERE stage IN (?,?,?,?) AND NOT consumed LIMIT 1", tuple(DURABLE_NEXT)
    ).fetchone()
    if orphan:
        raise ValueError(orphan[0] + " has no path to durable reopen")
    return scope, checksum.hexdigest()


def reduce_jobs(db, plan, events, lock=None, world=None):
    db.execute("PRAGMA cache_size=-2048")
    db.execute("""CREATE TABLE jobs(id TEXT PRIMARY KEY, dim TEXT, stage TEXT, hash TEXT,
               deps TEXT, finish INTEGER, chain INTEGER, via TEXT, consumed INTEGER DEFAULT 0) WITHOUT ROWID""")
    require((lock is None) == (world is None), "mapping requires both workload lock and world inventory")
    scope, checksum = inventory(db, plan, lock is not None)
    coverage = source_inventory(db, scope, lock, world) if lock is not None else None
    stream = rows(events)
    start = next(stream, {})
    meter = start.get("meter_sha256")
    if "meter_sha256" in start:
        require(coverage and type(meter) is str and HEX.fullmatch(meter), "bad mapping meter binding")
        del start["meter_sha256"]
    require(
        set(start) == {"plan_sha256", "request_ns", "uncertainty_ns", "epoch", "revision"},
        "missing T0 or clock bounds",
    )
    t0, uncertainty = start["request_ns"], start["uncertainty_ns"]
    require(
        integer(t0) and integer(uncertainty) and start["plan_sha256"] == checksum, "wrong clock or plan"
    )
    require(
        integer(start["epoch"]) and all(start[k] == scope[k] for k in ("epoch", "revision")),
        "T0 revision mismatch",
    )
    totals = {stage: {"jobs": 0, "last_ns": 0} for stage in PARENT}
    last = t0
    longest = slow = 0
    tail = slowest = final = None
    for seq, event in enumerate(stream, 1):
        fields = {"seq", "id", "epoch", "revision", "begin_ns", "end_ns", "actual", "pending"}
        require(fields <= set(event), "incomplete event")
        key = event["id"]
        require(name(key) and integer(event["seq"]) and event["seq"] == seq, "lost or reordered event")
        require(
            integer(event["epoch"]) and all(event[k] == scope[k] for k in ("epoch", "revision")),
            key + " stale revision",
        )
        job = db.execute(
            "SELECT stage,hash,deps,dim FROM jobs WHERE id=? AND finish IS NULL", (key,)
        ).fetchone()
        require(job, key + " unexpected or repeated job")
        stage, expected, deps, dim = job
        if coverage and stage in ("T1", "T2", "T6"):
            fields.add("spans")
            claim_spans(db, key, dim, stage, event.get("spans"))
        require(set(event) == fields, "unexpected event fields")
        require(event["actual"] == expected, key + " output differs from oracle")
        counts = event["pending"]
        require(
            type(counts) is dict
            and set(counts) == set(ZERO[stage])
            and all(integer(n) and n == 0 for n in counts.values()),
            key + " unverified or unfinished work",
        )
        begin, end = event["begin_ns"], event["end_ns"]
        require(integer(begin) and integer(end) and t0 <= begin <= end and end >= last, key + " bad clock")
        previous, via = 0, None
        for parent in json.loads(deps):
            finish, chain = db.execute("SELECT finish,chain FROM jobs WHERE id=?", (parent,)).fetchone()
            require(finish is not None and finish <= begin, key + " precedes " + parent)
            if via is None or chain > previous:
                previous, via = chain, parent
        elapsed = end - begin
        chain = previous + elapsed
        db.execute("UPDATE jobs SET finish=?,chain=?,via=? WHERE id=?", (end, chain, via, key))
        if slowest is None or elapsed > slow:
            slowest, slow = key, elapsed
        if tail is None or chain > longest:
            tail, longest = key, chain
        totals[stage]["jobs"] += 1
        totals[stage]["last_ns"] = end - t0
        last, final = end, key
    missing = db.execute("SELECT id FROM jobs WHERE finish IS NULL LIMIT 1").fetchone()
    if missing:
        raise ValueError("missing job " + missing[0])
    if coverage:
        require(not db.execute("SELECT 1 FROM spans WHERE t1 IS NULL OR t2 IS NULL OR t6 IS NULL LIMIT 1")
                .fetchone(), "missing source span")
    path = []
    while tail is not None:
        path.append(tail)
        tail = db.execute("SELECT via FROM jobs WHERE id=?", (tail,)).fetchone()[0]
    upper = last - t0 + 2 * uncertainty
    return dict(
        **({"coverage": coverage} if coverage else {}),
        scope=scope,
        plan_sha256=checksum,
        stages=totals,
        final_job=final,
        slowest_job=slowest,
        slowest_ns=slow,
        longest_dependency_chain=path[::-1],
        dependency_work_ns=longest,
        elapsed_ns=last - t0,
        meter_sha256=meter,
        request_ns_lower=t0 - uncertainty,
        finish_ns_upper=last + uncertainty,
        map_ns_upper=upper,
        under_ten_seconds=upper < LIMIT,
        ceiling="OPEN",
    )


def reduce(plan, events, *, lock=None, world=None):
    # Empty database name selects private temporary storage. Only the returned
    # critical path grows with dependency depth, independent of leaf count.
    db = sqlite3.connect("")
    try:
        return reduce_jobs(db, plan, events, lock, world)
    finally:
        db.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plan", type=Path)
    parser.add_argument("events", type=Path)
    parser.add_argument("--lock", type=Path, help="workload lock for mapping-2")
    parser.add_argument("--world", type=Path, help="source inventory for mapping-2")
    args = parser.parse_args()
    try:
        result = reduce(args.plan, args.events, lock=args.lock, world=args.world)
    except (OSError, ValueError, KeyError, TypeError, sqlite3.Error) as exc:
        print("Incomplete mapping evidence:", exc, file=sys.stderr)
        return 2
    print(json.dumps(result, sort_keys=True))
    return 0 if result["under_ten_seconds"] else 1


if __name__ == "__main__":
    sys.exit(main())
