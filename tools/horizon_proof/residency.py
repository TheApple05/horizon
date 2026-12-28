"""Reduce a physical-residency event stream. See roadmap/1to1/residency.md."""

import argparse
from collections import Counter, deque
import hashlib
import json
from pathlib import Path
import re
import sys

LIMIT = 512_000_000


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON field")
    return obj


def parse(line):
    require(len(line) <= 65536, "oversized record")
    return json.loads(line, object_pairs_hook=unique)


def number(n, minimum=0):
    require(type(n) is int and minimum <= n < 2**64, "invalid integer")
    return n


def fields(row, expected):
    require(type(row) is dict and set(row) == set(expected.split()), f"expected {expected}")


def identity(name):
    require(type(name) is str and name.isascii() and name.isprintable()
            and name == name.strip() and 0 < len(name) <= 128, "invalid name")


def profile_hash(profile):
    data = json.dumps(profile, sort_keys=True, separators=(",", ":")).encode("ascii")
    return hashlib.sha256(data).hexdigest()


def inventory(profile):
    extra = " gameplay" if type(profile) is dict and "gameplay" in profile else ""
    fields(profile, "schema run kind duration_ns clock_error_ns counter_error_bytes processes" + extra)
    require(profile["schema"] == "horizon-residency-1", "wrong schema")
    require(profile["kind"] in ("capture", "synthetic"), "invalid source")
    identity(profile["run"])
    number(profile["duration_ns"], 1)
    number(profile["clock_error_ns"])
    number(profile["counter_error_bytes"])
    processes = profile["processes"]
    require(type(processes) is dict and processes, "empty process tree")
    lanes = set()
    for process, owners in processes.items():
        identity(process)
        require(type(owners) is dict and owners, "empty owner inventory")
        for owner, spaces in owners.items():
            identity(owner)
            require(type(spaces) is list and spaces, "missing memory spaces")
            for space in spaces:
                lane = process, owner, space
                require(space in ("host", "device") and lane not in lanes, "invalid memory space")
                lanes.add(lane)
    require({space for _, _, space in lanes} == {"host", "device"}, "need host and device")
    if extra:
        window = profile["gameplay"]
        fields(window, "start_ns duration_ns host device workload_sha256")
        end = number(window["start_ns"]) + number(window["duration_ns"], 1)
        require(end <= profile["duration_ns"], "gameplay outside trace")
        for space in ("host", "device"):
            require(any(p == window[space] and s == space for p, _, s in lanes),
                    "missing gameplay process for " + space)
        lock = window["workload_sha256"]
        require(type(lock) is str and re.fullmatch("[0-9a-f]{64}", lock) and len(set(lock)) > 1,
                "invalid gameplay lock")
    return lanes


class Ledger:
    """Each metric charges a backing on its first reference and drops it on its last."""

    def __init__(self):
        self.refs = Counter()
        self.current = Counter()
        self.peaks = Counter()

    def update(self, mapping, delta):
        backing, size, process, owner, space = mapping
        groups = ["combined", space, "process:" + process, (process, owner)]
        if backing > 0:
            groups.append("known")
            if owner != "unknown":
                groups.append(("resident", process, space))
        if backing < 0 or owner == "unknown":
            groups.append("unknown")
        for group in groups:
            k = group, backing
            if not self.refs[k]:
                self.current[group] += size
                self.peaks[group] = max(self.peaks[group], self.current[group])
            self.refs[k] += delta
            if not self.refs[k]:
                self.current[group] -= size
                del self.refs[k]


EXTRA = {
    "start": "profile_sha256",
    "map": "id process owner space backing bytes",
    "retire": "id",
    "unmap": "id",
    "swap": "bytes",
    "steady": "",
    "end": "lost_events swap_out_bytes",
}


def reduce_trace(profile, lines):
    """Read JSONL once. State scales with live mappings and the clock-error window."""
    expected = inventory(profile)
    window = profile.get("gameplay")
    if window:
        begin = window["start_ns"]
        end = begin + window["duration_ns"]
    gaps = {"host": 0, "device": 0}
    fingerprint = profile_hash(profile)
    error, skew = profile["counter_error_bytes"], profile["clock_error_ns"]
    seen, active, sizes, retiring = set(), {}, {}, {}
    ledger, possible = Ledger(), Ledger()
    delayed = deque()
    seq = -1
    last_ns = last_id = last_backing = swap = max_delay = 0
    unexplained = lower = upper = missing = 0
    peak = witness = None
    ended = False
    steady = low = growth_witness = None
    growth = increase = checkpoints = 0
    digest = hashlib.sha256()
    for seq, line in enumerate(lines):
        require(not ended, "data after end")
        digest.update(line if isinstance(line, bytes) else line.encode("utf-8"))
        row = parse(line)
        require(isinstance(row, dict) and isinstance(row.get("op"), str), "invalid event")
        op = row["op"]
        require(op in EXTRA and (seq == 0) == (op == "start"), "invalid operation or start")
        fields(row, "seq ns op platform_bytes " + EXTRA[op])
        ns = number(row["ns"])
        require(number(row["seq"]) == seq, "lost or repeated event")
        require(last_ns <= ns <= profile["duration_ns"], "invalid event time")
        # The preceding ledger state held throughout [last_ns, ns). An
        # unrelated helper cannot cover a gap in the frozen gameplay process.
        if window and ns > last_ns:
            overlap = min(end, ns) - max(begin, last_ns)
            if overlap > 0:
                for space in gaps:
                    if not ledger.current["resident", window[space], space]:
                        gaps[space] += overlap
        last_ns = ns
        # At an admission at t, an earlier release at r can still overlap if
        # r + skew >= t - skew. The exact trace uses its committed sequence.
        while delayed and delayed[0][0] < ns:
            possible.update(delayed.popleft()[1], -1)
        if op == "start":
            require(ns == 0 and row["profile_sha256"] == fingerprint, "profile mismatch")
        elif op == "map":
            ident = number(row["id"], last_id + 1)
            last_id = ident
            lane = row["process"], row["owner"], row["space"]
            require(all(type(v) is str for v in lane) and lane in expected, "undeclared owner")
            seen.add(lane)
            size = number(row["bytes"], 1)
            # Unknown physical identity cannot prove sharing. Give it its own charge.
            backing = -ident if row["backing"] is None else number(row["backing"], 1)
            if backing in sizes:
                require(sizes[backing] == size, "inconsistent backing size")
            elif backing > 0:
                require(backing > last_backing, "reused physical incarnation")
                last_backing = backing
            sizes[backing] = size
            mapping = active[ident] = (backing, size, *lane)
            ledger.update(mapping, 1)
            possible.update(mapping, 1)
            lower = max(lower, size)
        elif op in ("retire", "unmap"):
            ident = number(row["id"], 1)
            require(ident in active, "unknown or released mapping")
            if op == "retire":
                require(ident not in retiring, "repeated retirement")
                retiring[ident] = ns
            else:
                max_delay = max(max_delay, ns - retiring.pop(ident, ns))
                mapping = active.pop(ident)
                ledger.update(mapping, -1)
                if not ledger.refs["combined", mapping[0]]:
                    del sizes[mapping[0]]
                if skew:
                    delayed.append((ns + 2 * skew, mapping))
                else:
                    possible.update(mapping, -1)
        elif op == "swap":
            swap += number(row["bytes"], 1)
        elif op == "steady":
            total = ledger.current["combined"]
            checkpoints += 1
            if steady is None:
                steady = total
            growth = max(growth, total - steady)
            # The first checkpoint may include allocations that disappear.
            # Keep the largest ordered rise even below that initial value.
            if low is None or total < low["bytes"]:
                low = dict(seq=seq, ns=ns, bytes=total)
            elif total - low["bytes"] > increase:
                increase = total - low["bytes"]
                growth_witness = dict(earlier=low, later=dict(seq=seq, ns=ns, bytes=total))
        elif op == "end":
            require(ns == profile["duration_ns"] and not active, "short trace or live mappings")
            require(number(row["lost_events"]) == 0, "observer loss")
            require(number(row["swap_out_bytes"]) == swap, "swap mismatch")
            require(seen == expected, "missing process, owner or memory space")
            ended = True

        total = ledger.current["combined"]
        known = ledger.current["known"]
        unknown = ledger.current["unknown"]
        if not skew:
            lower = max(lower, known)
        if peak is None or total > peak["bytes"]:
            peak = dict(seq=seq, ns=ns, bytes=total, host=ledger.current["host"],
                        device=ledger.current["device"], unknown=unknown)
        high = possible.current["combined"]
        meter = row["platform_bytes"]
        mismatch = 0
        if meter is None:
            missing += 1
        else:
            number(meter)
            lower = max(lower, meter - error)
            high = max(high, meter + error)
            # Known backings are a floor. Unidentified mappings may alias.
            mismatch = max(0, known - meter - error, meter - error - total)
        unexplained = max(unexplained, unknown + mismatch)
        if witness is None or high > upper:
            upper = high
            witness = dict(seq=seq, ns=ns, bytes=upper, platform_bytes=meter)
    require(ended, "missing end")
    issues = []
    if missing:
        issues.append("missing platform coverage")
    if unexplained:
        issues.append("unexplained bytes")
    if swap:
        issues.append("swap activity")
    if increase:
        issues.append("growth at steady checkpoints")
    if window and (skew or any(gaps.values())):
        issues.append("uncertain or missing gameplay residency")
    if lower >= LIMIT:
        status = "EXCEEDED"
    elif issues or upper >= LIMIT:
        status = "OPEN"
    else:
        status = "BELOW_LIMIT"
    return dict(run=profile["run"], kind=profile["kind"], profile_sha256=fingerprint,
                trace_sha256=digest.hexdigest(), observed_ns=last_ns, events=seq + 1,
                status=status, issues=issues, strict_limit_bytes=LIMIT,
                host_peak_bytes=ledger.peaks["host"], device_peak_bytes=ledger.peaks["device"],
                process_peak_bytes={p: ledger.peaks["process:" + p] for p in profile["processes"]},
                owner_peak_bytes={p: {o: ledger.peaks[p, o] for o in owners}
                                  for p, owners in profile["processes"].items()},
                recorded_peak=peak, upper_witness=witness, combined_peak_bytes_lower=lower,
                combined_peak_bytes_upper=None if missing else upper, unexplained_bytes=unexplained,
                missing_platform_events=missing, swap_out_bytes=swap, max_release_delay_ns=max_delay,
                steady_growth_bytes=growth, steady_checkpoints=checkpoints,
                steady_max_increase_bytes=increase, steady_growth_witness=growth_witness,
                gameplay_gaps_ns=gaps if window else None)


def demo():
    profile = dict(schema="horizon-residency-1", kind="synthetic", run="shared-transfer",
                   duration_ns=10, clock_error_ns=0, counter_error_bytes=0,
                   processes={"game": {"terrain": ["host", "device"]}, "helper": {"jobs": ["host"]}})
    rows = []

    def add(ns, op, meter, **data):
        rows.append(dict(seq=len(rows), ns=ns, op=op, platform_bytes=meter, **data))

    add(0, "start", 0, profile_sha256=profile_hash(profile))
    add(1, "map", 300000000, id=1, process="game", owner="terrain", space="host",
        backing=1, bytes=300000000)
    add(2, "map", 300000000, id=2, process="game", owner="terrain", space="device",
        backing=1, bytes=300000000)
    add(3, "unmap", 300000000, id=1)
    add(4, "retire", 300000000, id=2)
    add(5, "map", 512000000, id=3, process="helper", owner="jobs", space="host",
        backing=2, bytes=212000000)
    add(6, "unmap", 300000000, id=3)
    add(7, "unmap", 0, id=2)
    add(10, "end", 0, lost_events=0, swap_out_bytes=0)
    return profile, rows


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", type=Path, nargs="?")
    parser.add_argument("trace", type=Path, nargs="?")
    parser.add_argument("--demo", action="store_true", help="exercise the exact boundary with synthetic events")
    args = parser.parse_args(argv)
    try:
        if args.demo and not (args.profile or args.trace):
            profile, rows = demo()
            result = reduce_trace(profile, (json.dumps(row) + "\n" for row in rows))
            require(result["status"] == "EXCEEDED", "missed boundary in demo")
        elif not args.demo and args.profile and args.trace:
            with args.profile.open("rb") as stream:
                profile = parse(stream.read(65537))
            with args.trace.open("rb") as stream:
                result = reduce_trace(profile, iter(lambda: stream.readline(65537), b""))
        else:
            parser.error("use --demo or PROFILE.json TRACE.jsonl")
    except (ValueError, OSError, RecursionError) as exc:
        parser.error(str(exc))
    print(json.dumps(result, indent=2))
    return 0 if args.demo or result["status"] == "BELOW_LIMIT" else 1


if __name__ == "__main__":
    sys.exit(main())
