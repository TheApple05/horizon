"""Fail closed on incomplete task inventories and undocumented 1:1+ claims."""

import graphlib
import json
from pathlib import Path
import re
import subprocess
from .captures import replay
from .proof_check import Inventory, check, load, require, unique

ROOT = Path(__file__).resolve().parents[2]
PLAN = ROOT / "roadmap/1to1"
TARGETS = {f"Q{i}" for i in range(1, 10)}
IDS = {
    f"{prefix}{n:02}"
    for prefix, count in zip("EFLSRMUX", (6, 8, 8, 7, 9, 6, 7, 6))
    for n in range(1, count + 1)
}
RUN = re.compile("[a-z0-9][a-z0-9_-]{0,79}")


def validate_tasks(tasks):
    graph = {}
    covered = set()
    for row in tasks:
        name = row["id"]
        require(name in IDS and name not in graph, "invalid or repeated task")
        require(row["status"] in ("OPEN", "ACTIVE", "BLOCKED", "MEASURED"), name + " unsupported verdict")
        require(
            all(
                isinstance(row[k], str) and row[k].strip()
                for k in ("title", "deliverable", "acceptance", "entry_point")
            ),
            name + " missing contract",
        )
        if row["status"] != "OPEN":
            require(isinstance(row.get("record"), str) and row["record"].strip(), name + " missing record")
            record = PLAN / row["record"]
            require(
                record.resolve() == record and PLAN in record.parents and record.is_file(),
                name + " invalid record path",
            )
            require(
                re.search(r"\b" + name + r"\b", record.read_text(encoding="utf-8")),
                name + " missing from its own record",
            )
        require(
            isinstance(row["requires"], list) and set(row["requires"]) <= IDS, name + " bad prerequisite"
        )
        require(row["targets"] and set(row["targets"]) <= TARGETS, name + " unknown target")
        graph[name] = row["requires"]
        covered.update(row["targets"])
    require(set(graph) == IDS and covered == TARGETS, "incomplete inventory")
    return list(graphlib.TopologicalSorter(graph).static_order())


def registered(claims):
    require(set(claims) == TARGETS, "must account for all nine targets")
    runs = set()
    for name, row in claims.items():
        require(isinstance(row, dict) and set(row) == {"status", "packets"}, name + " unexpected claim")
        packets = row["packets"]
        require(
            isinstance(packets, list) and all(isinstance(r, str) and RUN.fullmatch(r) for r in packets),
            name + " bad run name",
        )
        require(row["status"] == ("REVIEW" if packets else "OPEN"), name + " unsupported claim")
        runs.update(packets)
    return runs


def check_revision(paths):
    # Only the packet, register and documentation may change between the
    # measured candidate and its review. Any product, oracle, build, input or
    # collector change needs a new capture, even if its filename stays fixed.
    for path in paths:
        require(
            path.startswith(("roadmap/1to1/evidence/", "docs/"))
            or path.endswith(".md")
            or path in ("roadmap/1to1/claims.json", "roadmap/1to1/tasks.json"),
            "withdraw stale review after change to " + path,
        )


def verify():
    tasks = validate_tasks(load(PLAN / "tasks.json"))
    runs = registered(load(PLAN / "claims.json"))
    evidence = PLAN / "evidence"
    if evidence.exists():
        require(
            evidence.resolve() == evidence and {p.name for p in evidence.iterdir()} == runs,
            "unregistered or missing evidence",
        )
    total = 0
    inventory = Inventory()
    for run in sorted(runs):
        folder = evidence / run
        plan, report = folder / "plan.json", folder / "report.json"
        require(all(p.resolve() == p for p in (plan, report)), "external evidence path")
        total += check(plan, report, inventory)
        data = load(plan)
        # Both SHAs have already been verified as lowercase 40-hex strings.
        base, candidate = data["base"], data["candidate"]
        for before, after in [(base, candidate), (candidate, "HEAD")]:
            subprocess.run(["git", "merge-base", "--is-ancestor", before, after], cwd=ROOT, check=True)
        locked = subprocess.check_output(
            ["git", "show", f"{base}:roadmap/1to1/workloads/{run}.json"], cwd=ROOT
        )
        require(json.loads(locked, object_pairs_hook=unique) == data["cells"], run + " changed workload")
        paths = subprocess.check_output(
            ["git", "diff", "--no-renames", "--name-only", "-z", candidate, "HEAD", "--"],
            cwd=ROOT,
        ).decode("utf-8")
        check_revision(filter(None, paths.split("\0")))
        summaries = load(report)["cells"]
        for cell, planned in data["cells"].items():
            replay(folder, cell, planned, summaries[cell])
    return len(tasks), len(runs), total


if __name__ == "__main__":
    tasks, runs, cells = verify()
    print(f"{tasks} work items, {runs} registered packets, {cells} cells for review. All ceilings OPEN.")
