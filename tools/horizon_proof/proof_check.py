"""Reject incomplete evidence summaries. This tool cannot certify a performance ceiling.
Usage: python3 proof_check.py protected-plan.json candidate-report.json
Use a separately trusted plan and independently derived metrics. See CODEX.md.
"""

from pathlib import Path
import hashlib
import json
import re
import sys

ZERO = """parity_diffs missing_cells unknown_cells stale_cells invented_cells
multiple_owners wrong_reductions wrong_visual_samples deferred_required_jobs
trace_losses generated_frames duplicates incorrect_frames missed_deadlines
missed_ticks lost_inputs avoidable_delay_ns dropped_required_presents
mixed_updates lost_settings lost_saves unapproved_actions terminal_steps
unexplained_bytes""".split()
TRUE = """exact_source materialized durable_reopen quality_match full_resolution
visible_handoff clock_verified input_to_photon_verified measured_device_residency
native_window simultaneous_load rollback_verified""".split()
UPPER = dict(
    map_ns_upper=9_999_999_999,
    combined_peak_bytes_upper=511_999_999,
    max_gap_ns_upper=50_000,
    update_actions=1,
    undo_actions=1,
)
LOWER = dict(min_rolling_native_frames_lower=20_000, observed_ns=1_000_000_000)
POSITIVE = """allocated_lod_bytes temp_disk_peak_bytes host_peak_bytes device_peak_bytes
cpu_core_ns gpu_busy_ns energy_uj native_frames input_to_photon_max_ns""".split()
EVIDENCE = """authority parity mapping storage native_frames presentation input
residency compute mods comparisons bound_review counterexample_search""".split()
IDENTITY = "device workload settings reference".split()


def require(ok, what):
    if not ok:
        raise ValueError(what)


def unique(pairs):
    result = {}
    for key, val in pairs:
        require(key not in result, "duplicate JSON key " + key)
        result[key] = val
    return result


def load(path):
    return json.loads(
        path.read_text(encoding="utf-8"),
        object_pairs_hook=unique,
        parse_constant=lambda x: require(False, "nonfinite number " + x),
    )


def digest(file):
    h = hashlib.sha256()
    with file.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def frame_trace(lines, duration, window=1_000_000_000, *, timeline=None):
    """Input CSV: increasing frame ID, completion time in ns relative to start.
    Include one guard completion on each side of the measured interval (0, duration].
    Between consecutive events a rolling count can only fall. Its minimum in
    that gap is just before the next event, or at the interval end.
    """
    from collections import deque

    require(duration >= window > 0, "invalid rolling window")
    previous = None
    recent = deque()
    observed = worst = 0
    smallest = None
    for line in lines:
        parts = line.strip().split(",")
        require(
            len(parts) == 2 and all(re.fullmatch("-?[0-9]+", p) for p in parts),
            "malformed native frame trace",
        )
        frame, t = map(int, parts)
        require(frame >= 0, "invalid frame ID")
        if previous is None:
            require(t <= 0, "missing initial guard")
        else:
            fid, last = previous
            require(
                frame == fid + 1 and t > last and last <= duration and t > 0,
                "missing, repeated, unordered or out-of-window frame",
            )
            worst = max(worst, t - last)
            right = min(duration, t - 1)
            while recent and recent[0] <= right - window:
                recent.popleft()
            if right >= window:
                smallest = len(recent) if smallest is None else min(smallest, len(recent))
            if t <= duration:
                if timeline is not None:
                    # Independent of names, frame IDs, line endings and guard records.
                    timeline.update(f"{t}\n".encode("ascii"))
                recent.append(t)
                observed += 1
        previous = (frame, t)
    require(previous is not None and previous[1] > duration and smallest is not None, "missing final guard")
    return observed, smallest, worst


class Inventory:
    """One inventory across all cells and all packets in a review."""

    def __init__(self):
        self.roles = {}
        self.timelines = set()

    def artifact(self, checksum, role):
        require(self.roles.setdefault(checksum, role) == role, "artifact used for multiple roles")

    def frames(self, fingerprint):
        require(fingerprint not in self.timelines, "reused native completion timeline")
        self.timelines.add(fingerprint)


def check(plan_file, report_file, inventory=None):
    if inventory is None:
        inventory = Inventory()
    plan, report = load(plan_file), load(report_file)
    require(isinstance(plan, dict) and isinstance(report, dict), "expected two objects")
    require(plan.get("schema") == report.get("schema") == "horizon-review-1", "wrong schema")
    require(report.get("plan_sha256") == digest(plan_file), "wrong plan digest")
    for key, length in [("base", 40), ("candidate", 40), ("binary_sha256", 64), ("verifier_sha256", 64)]:
        val = plan.get(key)
        require(
            isinstance(val, str)
            and bool(re.fullmatch("[a-f0-9]{" + str(length) + "}", val))
            and len(set(val)) > 1
            and report.get(key) == val,
            "invalid or mismatched " + key,
        )
    require(plan["base"] != plan["candidate"], "need distinct baseline and candidate")
    require(plan["verifier_sha256"] == digest(Path(__file__)), "checker is different from trusted version")
    for obj in [plan, report]:
        require(isinstance(obj.get("cells"), dict) and obj["cells"], "missing test inventory")
    require(set(plan["cells"]) == set(report["cells"]), "missing or extra cells")
    root = report_file.resolve().parent
    for cell, want in plan["cells"].items():
        row = report["cells"][cell]
        require(isinstance(row, dict) and isinstance(want, dict) and cell.strip(), "bad cell")
        for key in IDENTITY:
            val = want.get(key)
            require(isinstance(val, str) and val.strip() and row.get(key) == val, cell + " mismatch " + key)
        require(
            type(want.get("duration_ns")) is int and want["duration_ns"] >= LOWER["observed_ns"],
            cell + " missing planned duration",
        )
        require(row.get("observed_ns") == want["duration_ns"], cell + " wrong duration")
        for name in ZERO + POSITIVE + list(UPPER) + list(LOWER):
            value = row.get(name)
            require(type(value) is int and value >= 0, cell + " invalid " + name)
            if name in ZERO:
                require(value == 0, cell + " violation " + name)
            else:
                require(value >= LOWER.get(name, 1), cell + " low " + name)
            if name in UPPER:
                require(value <= UPPER[name], cell + " high " + name)
        for name in TRUE:
            require(row.get(name) is True, cell + " missing confirmation " + name)
        require(
            max(row["host_peak_bytes"], row["device_peak_bytes"]) <= row["combined_peak_bytes_upper"],
            cell + " inconsistent peak",
        )
        require(
            row["native_frames"] >= row["min_rolling_native_frames_lower"] * (row["observed_ns"] // 10**9),
            cell + " inconsistent frame count",
        )
        require(row.get("ceiling") == "OPEN", cell + " ceiling requires independent review")
        require(
            isinstance(row.get("next_test"), str) and row["next_test"].strip(), cell + " missing challenge"
        )
        refs = row.get("evidence")
        require(isinstance(refs, dict), cell + " evidence missing")
        for key in EVIDENCE:
            ref = refs.get(key)
            require(isinstance(ref, dict) and isinstance(ref.get("file"), str), cell + " missing " + key)
            p = (root / ref["file"]).resolve()
            require(
                root in p.parents
                and p.is_file()
                and p.stat().st_size > 0
                and digest(p) == ref.get("sha256"),
                cell + " bad artifact " + key,
            )
            inventory.artifact(ref["sha256"], key)
            if key == "native_frames":
                timeline = hashlib.sha256()
                with p.open(encoding="ascii") as data:
                    count, minimum, worst = frame_trace(data, row["observed_ns"], timeline=timeline)
                inventory.frames(timeline.digest())
                require(row["native_frames"] == count, cell + " raw frame count mismatch")
                require(
                    row["min_rolling_native_frames_lower"] <= minimum, cell + " raw rolling rate too low"
                )
                require(row["max_gap_ns_upper"] >= worst, cell + " raw completion gap exceeds report")
    return len(plan["cells"])


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    try:
        count = check(Path(sys.argv[1]), Path(sys.argv[2]))
    except (OSError, ValueError, TypeError, KeyError, RuntimeError) as error:
        sys.exit("REJECTED  " + str(error))
    print(
        f"READY FOR INDEPENDENT REVIEW  {count} declared cells. Universal and ceiling claims remain OPEN."
    )
