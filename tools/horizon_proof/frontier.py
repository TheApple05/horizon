"""Compare paired costs, expose missing cells, and reopen dependent work on counterexamples."""

import argparse
import csv
import json
from pathlib import Path
import statistics
import sys

from .proof_check import digest, load, require

COSTS = ("map_ns", "gap_ns", "latency_ns", "peak_bytes", "lod_bytes", "cpu_ns", "gpu_ns", "energy_uj")


def affected(tasks, broken):
    """Transitive withdrawal, including a derived result that was itself successful."""
    withdrawn = set(broken)
    require(withdrawn <= {t["id"] for t in tasks}, "unknown counterexample")
    changed = True
    while changed:
        previous = len(withdrawn)
        withdrawn.update(t["id"] for t in tasks if withdrawn.intersection(t["requires"]))
        changed = len(withdrawn) > previous
    return sorted(withdrawn)


def interval(value):
    require(
        type(value) is list
        and len(value) == 2
        and all(type(v) is int and v >= 0 for v in value)
        and value[0] <= value[1],
        "invalid bounds",
    )
    return value


def compare(plan, observations):
    """An uncertainty interval crossing zero never qualifies as a strict improvement."""
    builds = plan["builds"]
    require({"baseline", "candidate"} <= set(builds), "need stable comparator")
    for label in ("builds", "cells", "bounds"):
        require(isinstance(plan[label], dict) and plan[label], "empty " + label)
    require(set(plan["bounds"]) == set(plan["cells"]), "incomplete bound coverage")
    require(len(set(builds.values())) == len(builds), "same binary assigned to multiple designs")
    for value in builds.values():
        require(
            type(value) is str
            and len(value) == 64
            and len(set(value)) > 1
            and set(value) <= set("0123456789abcdef"),
            "bad artifact hash",
        )
    required = {(cell, label) for cell in plan["cells"] for label in builds}
    results = {}
    for row in observations:
        cell, label = row["cell"], row["design"]
        key = (cell, label)
        require(key in required, "undeclared or repeated measurement")
        required.remove(key)
        require(
            plan["cells"][cell] == row["identity"] and builds[label] == row["binary"],
            "workload or binary drift",
        )
        require(row["correct"] is True, "different output in " + cell)
        require(set(row["costs"]) == set(COSTS), "missing objective")
        results[key] = {k: interval(v) for k, v in row["costs"].items()}
    deltas, conflicts, gaps = {}, [], {}
    for cell in plan["cells"]:
        bounds = plan["bounds"][cell]
        require(
            set(bounds) == set(COSTS)
            and all(n is None or type(n) is int and n >= 0 for n in bounds.values()),
            "invalid lower bound",
        )
        for label in builds:
            cost = results.get((cell, label))
            if not cost:
                continue
            for k, lower in bounds.items():
                if lower is not None and cost[k][1] < lower:
                    conflicts.append([cell, label, k])
        candidate = results.get((cell, "candidate"))
        if not candidate:
            continue
        gaps[cell] = {k: None if n is None else candidate[k][1] - n for k, n in bounds.items()}
        deltas[cell] = {}
        for other in builds:
            seen = results.get((cell, other))
            if other == "candidate" or not seen:
                continue
            deltas[cell][other] = {
                k: [candidate[k][0] - seen[k][1], candidate[k][1] - seen[k][0]] for k in COSTS
            }

    def dominates(a, b):
        pairs = [
            (results[(cell, a)][k][1], results[(cell, b)][k][0]) for cell in plan["cells"] for k in COSTS
        ]
        return all(x <= y for x, y in pairs) and any(x < y for x, y in pairs)

    frontier = (
        None
        if required or conflicts
        else [
            label
            for label in builds
            if not any(dominates(other, label) for other in builds if other != label)
        ]
    )
    return dict(
        ceiling="OPEN",
        missing=sorted(required),
        invalid_bounds=conflicts,
        undominated=frontier,
        candidate_minus_other=deltas,
        candidate_upper_minus_bound=gaps,
    )


def density(paths):
    """Read only the release density example's paired CSV. No conversion to game FPS."""
    rows = {}
    for path in paths:
        with path.open(encoding="ascii", newline="") as f:
            for row in csv.DictReader(f):
                key = tuple(int(row[k]) for k in ("seed", "level", "pair"))
                require(key not in rows, "duplicate pair")
                require(row["first"] in ("shared", "direct") and int(row["samples"]) > 0, "bad trial")
                require(int(row["direct_ns"]) > 0 and int(row["shared_ns"]) > 0, "invalid timing")
                rows[key] = row
    require(rows, "no pairs")
    detail = []
    for level in sorted({k[1] for k in rows}):
        for first in ("direct", "shared"):
            selected = [r for k, r in rows.items() if k[1] == level and r["first"] == first]
            require(selected, "missing order")
            d = [int(r["shared_ns"]) - int(r["direct_ns"]) for r in selected]
            detail.append(
                dict(
                    level=level,
                    first=first,
                    pairs=len(d),
                    slower=sum(n > 0 for n in d),
                    shared_minus_direct_ns=[min(d), statistics.median(d), max(d)],
                )
            )
    return dict(
        pairs=len(rows),
        samples=sum(int(r["samples"]) for r in rows.values()),
        slower=sum(d["slower"] for d in detail),
        by_order=detail,
        ceiling="OPEN",
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    compare_cmd = commands.add_parser("compare")
    compare_cmd.add_argument("plan", type=Path)
    compare_cmd.add_argument("report", type=Path)
    commands.add_parser("density").add_argument("files", type=Path, nargs="+")
    commands.add_parser("withdraw").add_argument("tasks", nargs="+")
    args = parser.parse_args()
    if args.command == "withdraw":
        tasks = load(Path(__file__).resolve().parents[2] / "roadmap/1to1/tasks.json")
        value = dict(withdrawn=affected(tasks, args.tasks), trigger=args.tasks, ceiling="OPEN")
    elif args.command == "density":
        value = density(args.files)
    else:
        report = load(args.report)
        require(report["plan_sha256"] == digest(args.plan), "changed plan")
        value = compare(load(args.plan), report["observations"])
    print(json.dumps(value, indent=2))
    return int(bool(value.get("missing") or value.get("invalid_bounds")))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, TypeError, KeyError) as error:
        sys.exit(str(error))
