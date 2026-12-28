"""Reduce a frozen mapping job inventory and independently captured JSONL completions.

    python3 -m tools.horizon_proof.mapping PLAN.jsonl EVENTS.jsonl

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


def inventory(db, path):
    checksum = hashlib.sha256()
    plan = rows(path, checksum)
    scope = next(plan, {})
    require(set(scope) == {"schema", "dimensions", "epoch", "revision", "workload", "cache"}, "bad scope")
    require(scope["schema"] == "mapping-1" and integer(scope["epoch"]), "bad plan version or epoch")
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
            if not row[2] and row[1] in DURABLE_NEXT and stage in (row[1], DURABLE_NEXT[row[1]]):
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


def reduce_jobs(db, plan, events):
    db.execute("PRAGMA cache_size=-2048")
    db.execute("""CREATE TABLE jobs(id TEXT PRIMARY KEY, dim TEXT, stage TEXT, hash TEXT,
               deps TEXT, finish INTEGER, chain INTEGER, via TEXT, consumed INTEGER DEFAULT 0) WITHOUT ROWID""")
    scope, checksum = inventory(db, plan)
    stream = rows(events)
    start = next(stream, {})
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
        require(
            set(event) == {"seq", "id", "epoch", "revision", "begin_ns", "end_ns", "actual", "pending"},
            "incomplete event",
        )
        key = event["id"]
        require(name(key) and integer(event["seq"]) and event["seq"] == seq, "lost or reordered event")
        require(
            integer(event["epoch"]) and all(event[k] == scope[k] for k in ("epoch", "revision")),
            key + " stale revision",
        )
        job = db.execute(
            "SELECT stage,hash,deps FROM jobs WHERE id=? AND finish IS NULL", (key,)
        ).fetchone()
        require(job, key + " unexpected or repeated job")
        stage, expected, deps = job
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
    path = []
    while tail is not None:
        path.append(tail)
        tail = db.execute("SELECT via FROM jobs WHERE id=?", (tail,)).fetchone()[0]
    upper = last - t0 + 2 * uncertainty
    return dict(
        scope=scope,
        plan_sha256=checksum,
        stages=totals,
        final_job=final,
        slowest_job=slowest,
        slowest_ns=slow,
        longest_dependency_chain=path[::-1],
        dependency_work_ns=longest,
        elapsed_ns=last - t0,
        map_ns_upper=upper,
        under_ten_seconds=upper < LIMIT,
        ceiling="OPEN",
    )


def reduce(plan, events):
    # Empty database name selects private temporary storage. Only the returned
    # critical path grows with dependency depth, independent of leaf count.
    db = sqlite3.connect("")
    try:
        return reduce_jobs(db, plan, events)
    finally:
        db.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plan", type=Path)
    parser.add_argument("events", type=Path)
    args = parser.parse_args()
    try:
        result = reduce(args.plan, args.events)
    except (OSError, ValueError, TypeError, sqlite3.Error) as exc:
        print("Incomplete mapping evidence:", exc, file=sys.stderr)
        return 2
    print(json.dumps(result, sort_keys=True))
    return 0 if result["under_ten_seconds"] else 1


if __name__ == "__main__":
    sys.exit(main())
