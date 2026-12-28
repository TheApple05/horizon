"""Fail closed on incomplete task inventories and undocumented 1:1+ claims."""

import graphlib
import json
import os
from pathlib import Path
import re
import subprocess
from . import packet_files, transcript
from .captures import replay
from .review_receipts import replay as review_receipts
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


def markdown_lines(lines):
    """Keep the register's plain Markdown, with breaks at examples and comments."""
    fence = None
    comment = False
    for line in lines:
        if fence:
            end = re.fullmatch(r" {0,3}(`{3,}|~{3,})\s*", line)
            if end and end[1].startswith(fence):
                fence = None
        elif not comment and re.match(r" {0,3}<(?:/?[A-Za-z][^>]*|[!?](?!--))", line):
            # This register uses plain Markdown. Raw HTML can hide an entire
            # following table or heading even across intervening blank lines.
            raise ValueError("raw HTML in plain Markdown evidence")
        elif comment or "<!--" in line:
            for marker in re.findall(r"<!--|-->", line):
                comment = marker == "<!--"
        else:
            marker = re.match(r" {0,3}(`{3,}|~{3,})", line)
            if not marker:
                yield line
                continue
            fence = marker[1]
        yield ""


def table_rows(path, width):
    """Only accept contiguous rows following a header and matching separator."""
    header = active = False
    for line in markdown_lines(path.read_text(encoding="utf-8").splitlines()):
        if not (line.startswith("|") and line.endswith("|")):
            header = active = False
        elif active:
            yield line
        else:
            cells = [s.strip() for s in line.split("|")[1:-1]]
            active = header and len(cells) == width and all(re.fullmatch(r":?-{3,}:?", c) for c in cells)
            header = len(cells) == width and all(cells)


def section_exists(target, fragment):
    """Resolve the register's plain Markdown headings and source line ranges."""
    if not fragment:
        return False
    lines = target.read_text(encoding="utf-8").splitlines()
    span = re.fullmatch(r"L([1-9][0-9]*)(?:-L([1-9][0-9]*))?", fragment)
    if span:
        return int(span[1]) <= int(span[2] or span[1]) <= len(lines)
    if target.suffix.lower() != ".md":
        return False
    for line in markdown_lines(lines):
        title = re.match(r" {0,3}#{1,6}[ \t]+(.+)", line)
        if title:
            text = re.sub(r"\s+#+\s*$", "", title[1]).strip().lower()
            if re.sub(r"[^\w -]", "", text).replace(" ", "-") == fragment:
                return True
    return False


def implementation_ids():
    # Only explicit implementation table entries count. The task list, the
    # roadmap itself and mentions in adjacent prose cannot provide evidence.
    path = PLAN / "implementation.md"
    require(path.resolve() == path and path.is_file(), "missing implementation table")
    ids = set()
    listings = {}
    for line in table_rows(path, 3):
        if not re.match(r"^\| [A-Z][0-9]{2}\b", line):
            continue
        fields = line.split("|")
        require(len(fields) == 5 and fields[3].strip(), "missing implementation challenge")
        names = fields[1].strip().split(", ")
        prose = re.sub(r"(`+).*?\1", " ", fields[2])
        links = re.findall(r"(?<![!\\])\[(?=\S)[^\[\]]+\]\(([^)]+)\)", prose)
        require(links and set(names) <= IDS, "missing implementation link or unknown task")
        for link in links:
            resource, marker, fragment = link.partition("#")
            target = (PLAN / resource).resolve()
            require(ROOT in target.parents and target.is_file() and target not in
                    {path, PLAN / "tasks.json", PLAN / "README.md", PLAN / "claims.json"},
                    "bad implementation link " + link)
            # A link that resolves locally on a case-insensitive volume can still break on GitHub.
            local = Path(os.path.abspath(PLAN / resource))
            require(ROOT in local.parents, "bad implementation path " + link)
            parent = ROOT
            for part in local.relative_to(ROOT).parts:
                if parent not in listings:
                    listings[parent] = set(os.listdir(parent))
                require(part in listings[parent], "bad implementation spelling " + link)
                parent /= part
            if marker:
                require(section_exists(target, fragment), "bad implementation section " + link)
        ids.update(names)
    return ids


def validate_tasks(tasks, claims=None):
    contracts = set(table_rows(PLAN / "README.md", 4))
    records = implementation_ids()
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
        entry = ROOT / row["entry_point"]
        require(entry.resolve() == entry and ROOT in entry.parents and entry.is_file()
                and row["url"].endswith("/" + row["entry_point"]), name + " missing source")
        if row["status"] != "OPEN":
            require(row.get("record") == "implementation.md" and name in records,
                    name + " missing implementation record")
        if row["status"] == "MEASURED":
            require(claims and all(row.get("run") in claims[t]["packets"] for t in row["targets"]),
                    name + " no registered measurement for all targets")
        else:
            require("run" not in row, name + " unexpected measurement")
        require(
            isinstance(row["requires"], list) and set(row["requires"]) <= IDS, name + " bad prerequisite"
        )
        require(row["targets"] and set(row["targets"]) <= TARGETS, name + " unknown target")
        # A JSON-only change must never weaken the reviewed dependency graph
        # or acceptance test. Keep the human contract and machine input paired.
        expected = ("| [{id}]({url}) · **{title}** · {qs} | {deps} | {deliverable} | {acceptance} |"
                    .format(**row, qs=", ".join(row["targets"]), deps=", ".join(row["requires"]) or "Start"))
        require(expected in contracts, name + " differs from the roadmap")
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
            path.startswith("roadmap/1to1/evidence/")
            # docs/ also contains a compiled mod table and launcher images.
            or (path.endswith(".md") and ("/" not in path or path.startswith(("docs/", "roadmap/1to1/"))))
            or path in ("roadmap/1to1/claims.json", "roadmap/1to1/tasks.json"),
            "withdraw stale review after change to " + path,
        )


def verify():
    claims = load(PLAN / "claims.json")
    runs = registered(claims)
    tasks = validate_tasks(load(PLAN / "tasks.json"), claims)
    evidence = PLAN / "evidence"
    require(not evidence.is_symlink(), "linked evidence directory")
    if evidence.exists():
        require(
            evidence.resolve() == evidence and {p.name for p in evidence.iterdir()} == runs,
            "unregistered or missing evidence",
        )
    total = 0
    inventory = Inventory()
    for run in sorted(runs):
        folder = evidence / run
        packet_files.directory(folder)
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
            replay(folder, cell, planned, summaries[cell], client=data["binary_sha256"],
                   candidate=candidate, inventory=inventory)
            review_receipts(folder, cell, planned, summaries[cell],
                            candidate=candidate, client=data["binary_sha256"], inventory=inventory)
            transcript.registered(folder, cell, planned, summaries[cell], data["binary_sha256"], candidate)
    return len(tasks), len(runs), total


if __name__ == "__main__":
    tasks, runs, cells = verify()
    print(f"{tasks} work items, {runs} registered packets, {cells} cells for review. All ceilings OPEN.")
