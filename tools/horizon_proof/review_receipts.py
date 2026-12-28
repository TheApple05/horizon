"""Check arithmetic and coverage of the three frontier review attachments.

The independent reviewer still establishes source and device provenance.
"""

from pathlib import Path
import re

from . import frontier
from .proof_check import digest, load, require

METRIC = dict(map_ns="map_ns_upper", gap_ns="max_gap_ns_upper",
              latency_ns="input_to_photon_max_ns", peak_bytes="combined_peak_bytes_upper",
              lod_bytes="allocated_lod_bytes", cpu_ns="cpu_core_ns",
              gpu_ns="gpu_busy_ns", energy_uj="energy_uj")


def fields(value, names):
    require(type(value) is dict and set(value) == set(names.split()), "wrong review fields")


def sha(value):
    require(type(value) is str and re.fullmatch("[a-f0-9]{64}", value)
            and len(set(value)) > 1, "invalid review digest")


def within(root, ref):
    path = (root / ref["file"]).resolve()
    require(root in path.parents and path.is_file() and digest(path) == ref["sha256"],
            "missing or changed review attachment")
    return path


def sibling(root, parent, name):
    path = parent.with_name(name)
    require(root in path.resolve().parents and path.resolve() == path and path.is_file(),
            "review side file escaped packet")
    return path


def replay(root: Path, cell, planned, summary, *, candidate, client, inventory):
    locked = planned.get("frontier_review")
    sha(locked)
    refs = summary["evidence"]
    comparison_file = within(root, refs["comparisons"])
    profile_file = sibling(root, comparison_file, "review-profile.json")
    require(digest(profile_file) == locked, "review profile changed after freeze")
    profile = load(profile_file)
    fields(profile, "schema cell identity baseline_binary baseline_capture bounds challenges")
    identity = {k: planned[k] for k in ("device", "workload", "settings", "reference")}
    require(profile["schema"] == "horizon-frontier-review-1" and profile["cell"] == cell
            and profile["identity"] == identity, "wrong comparison scope")
    sha(profile["baseline_binary"])
    sha(profile["baseline_capture"])
    require(profile["baseline_binary"] != client, "same build in comparison")
    baseline = sibling(root, comparison_file, "baseline-observations.json")
    require(digest(baseline) == profile["baseline_capture"], "unfrozen baseline")
    comparison = load(comparison_file)
    fields(comparison, "schema profile_sha256 candidate_commit candidate_binary baseline_sha256 rows")
    require(comparison["schema"] == "horizon-frontier-result-1"
            and comparison["profile_sha256"] == locked
            and comparison["candidate_commit"] == candidate
            and comparison["candidate_binary"] == client
            and comparison["baseline_sha256"] == profile["baseline_capture"],
            "foreign comparison")
    bounds = load(within(root, refs["bound_review"]))
    fields(bounds, "schema profile_sha256 lower")
    require(bounds["schema"] == "horizon-frontier-bound-1"
            and bounds["profile_sha256"] == locked
            and set(bounds["lower"]) == set(frontier.COSTS)
            and set(profile["bounds"]) == set(frontier.COSTS), "incomplete bounds")
    for key, witness in profile["bounds"].items():
        value = bounds["lower"][key]
        if witness is None:
            require(value is None, "unsupported lower bound")
            continue
        require(key.endswith("_ns"), "rate witness has the wrong units for " + key)
        fields(witness, "mandatory_work max_rate_per_second source_sha256")
        sha(witness["source_sha256"])
        source = sibling(root, comparison_file, "bound-source-" + key + ".json")
        require(digest(source) == witness["source_sha256"], "bound source changed")
        work, rate = witness["mandatory_work"], witness["max_rate_per_second"]
        require(type(work) is int and work >= 0 and type(rate) is int and rate > 0,
                "invalid bound witness")
        require(value == (work * 1_000_000_000 + rate - 1) // rate,
                "wrong lower bound arithmetic")
    rows = comparison["rows"]
    require(type(rows) is list and len(rows) == 2, "need both designs")
    require(rows[0] == load(baseline) and rows[0].get("design") == "baseline",
            "baseline changed after freeze")
    priced = frontier.compare(dict(builds={"baseline": profile["baseline_binary"],
                                         "candidate": client}, cells={cell: identity},
                                   bounds={cell: bounds["lower"]}), rows)
    require(priced["ceiling"] == "OPEN" and not priced["missing"]
            and not priced["invalid_bounds"], "incomplete comparison")
    candidate_row = rows[1]
    require(candidate_row["design"] == "candidate", "missing candidate")
    for key, actual in METRIC.items():
        require(candidate_row["costs"][key][1] == summary[actual],
                "candidate cost differs from reduced capture " + key)
    challenges = load(within(root, refs["counterexample_search"]))
    fields(challenges, "schema profile_sha256 attempts")
    require(challenges["schema"] == "horizon-frontier-challenges-1"
            and challenges["profile_sha256"] == locked
            and type(profile["challenges"]) is dict and profile["challenges"],
            "wrong challenge plan")
    attempts = challenges["attempts"]
    require(type(attempts) is list and len(attempts) == len(profile["challenges"]),
            "missing challenge")
    seen = set()
    for attempt in attempts:
        fields(attempt, "id outcome note")
        ident = attempt["id"]
        require(ident in profile["challenges"] and ident not in seen,
                "unplanned or repeated challenge")
        seen.add(ident)
        require(re.fullmatch("[a-z0-9_-]{1,40}", ident), "invalid challenge ID")
        trace = sibling(root, comparison_file, "challenge-" + ident + ".jsonl")
        require(digest(trace) == profile["challenges"][ident],
                "changed challenge input")
        require(attempt["outcome"] in ("rejected", "open")
                and type(attempt["note"]) is str and attempt["note"].strip(),
                "unresolved challenge record")
    require(seen == set(profile["challenges"]), "omitted challenge")
    inventory.artifact(locked, "review profile")
    return priced
