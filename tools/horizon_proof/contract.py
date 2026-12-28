"""Compare the candidate with the parent contract before accepting evidence for review."""

import json
import re
import subprocess
import sys

from . import proof_check, registry
from .proof_check import require, unique


def task_contract(rows):
    # Status, run receipts and code locations may change as work progresses.
    # Compare obligations independently of the ordering of the JSON records.
    result = {}
    for row in rows:
        task = row["id"]
        require(task not in result, "repeated task " + task)
        result[task] = {k: row[k] for k in ("title", "deliverable", "acceptance", "targets", "requires")}
    require(set(result) == registry.IDS, "incomplete proof contract")
    return result


def target_contract(text):
    lines = list(registry.markdown_lines(text.splitlines()))
    titles = [i for i, line in enumerate(lines) if line.startswith("## 02 · ")]
    require(len(titles) == 1, "missing or repeated target section")
    start = titles[0]
    stop = next((i for i in range(start + 1, len(lines)) if lines[i].startswith("## ")), len(lines))
    targets = {}
    for i, line in enumerate(lines):
        match = re.match(r"^\|\s*(Q\d+)\s*\|", line)
        if match:
            name = match[1]
            require(start < i < stop and name not in targets, "unexpected target " + name)
            targets[name] = line
    require(set(targets) == registry.TARGETS, "incomplete target table")
    # Include the units, scope, table headings and rules about evidence gaps.
    return tuple(line.rstrip() for line in lines[start:stop] if line.strip())


def check_limits():
    # Test the verifier's actual cutoffs even with zero registered captures.
    for actual, limits in (
        (proof_check.UPPER, {"map_ns_upper": 9_999_999_999, "combined_peak_bytes_upper": 511_999_999,
                             "max_gap_ns_upper": 50_000, "update_actions": 1, "undo_actions": 1}),
        (proof_check.LOWER, {"min_rolling_native_frames_lower": 20_000, "observed_ns": 1_000_000_000}),
    ):
        for key, value in limits.items():
            require(type(actual.get(key)) is int and actual[key] == value, "changed limit " + key)


def check_contract(reference):
    require(re.fullmatch(r"[0-9a-f]{40}", reference) and reference != "0" * 40, "invalid proof base")

    def at_base(name):
        return subprocess.check_output(
            ["git", "show", f"{reference}:roadmap/1to1/{name}"], cwd=registry.ROOT
        ).decode("utf-8")

    frozen = task_contract(json.loads(at_base("tasks.json"), object_pairs_hook=unique))
    current = task_contract(proof_check.load(registry.PLAN / "tasks.json"))
    for name in sorted(frozen):
        for field, value in frozen[name].items():
            require(current[name][field] == value, f"changed {name} {field} since {reference}")
    require(
        target_contract(at_base("README.md")) ==
        target_contract((registry.PLAN / "README.md").read_text(encoding="utf-8")),
        "changed target definitions since " + reference,
    )
    check_limits()


def main(reference):
    check_contract(reference)
    tasks, runs, cells = registry.verify()
    print(f"Checked {tasks} tasks and 9 target definitions against {reference}.")
    print(f"Replayed {runs} registered packets covering {cells} cells. All ceilings remain open.")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("Usage: python -m tools.horizon_proof.contract <base commit SHA>")
    main(sys.argv[1])

