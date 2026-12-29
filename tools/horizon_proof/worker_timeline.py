"""Audit one measured nonpreemptive worker pool on a common relative clock.

python3 -m tools.horizon_proof.worker_timeline plan.json trace.json
"""

import argparse
from collections import defaultdict
import hashlib
import json
from pathlib import Path

from .mapping import integer, name
from .proof_check import require, unique


def decode(data):
    return json.loads(
        data.decode("utf-8"),
        object_pairs_hook=unique,
        parse_constant=lambda value: require(False, "nonfinite number " + value),
    )


def fields(row, expected):
    require(isinstance(row, dict) and set(row) == set(expected.split()), "unexpected fields")


def worst(values):
    # Preserve all ties. The input order reflects log delivery, not completion order.
    duration = max(values.values())
    return dict(ns=duration, jobs=sorted(key for key, value in values.items() if value == duration))


def pressure(changes, workers):
    """Integrate the ready queue and free slots over half-open intervals."""
    last = busy = waiting = queued = opportunity = 0
    max_busy = max_waiting = 0
    for now in sorted(changes):
        dt = now - last
        queued += dt * waiting
        opportunity += dt * min(waiting, workers - busy)
        # Resolve coincident completions, arrivals and starts together.
        waiting += changes[now][0]
        busy += changes[now][1]
        require(waiting >= 0 and 0 <= busy <= workers, "invalid worker occupancy")
        max_waiting = max(max_waiting, waiting)
        max_busy = max(max_busy, busy)
        last = now
    require(waiting == busy == 0, "unfinished intervals")
    return dict(
        peak_active=max_busy,
        peak_waiting=max_waiting,
        queued_job_ns=queued,
        ready_with_free_worker_ns=opportunity,
    )


def replay(plan_bytes, trace_bytes):
    plan = decode(plan_bytes)
    trace = decode(trace_bytes)
    fields(plan, "schema stage workers jobs")
    fields(trace, "schema plan_sha256 drain_ns units_by_worker events")
    require(plan["schema"] == "worker-plan-1" and trace["schema"] == "worker-trace-1", "unknown schema")
    checksum = hashlib.sha256(plan_bytes).hexdigest()
    require(trace["plan_sha256"] == checksum, "changed plan")
    workers, units, drain = plan["workers"], trace["units_by_worker"], trace["drain_ns"]
    require(name(plan["stage"]) and integer(workers) and workers > 0, "invalid pool")
    require(isinstance(units, list) and len(units) == workers and all(map(integer, units)), "worker totals")
    require(integer(drain) and drain > 0, "invalid drain clock")
    require(isinstance(plan["jobs"], list) and plan["jobs"], "missing jobs")
    jobs = {}
    for job in plan["jobs"]:
        fields(job, "id ready_ns units")
        key = job["id"]
        require(name(key) and key not in jobs, "duplicate or missing job ID")
        require(integer(job["ready_ns"]) and integer(job["units"]) and job["units"] > 0, "invalid job")
        jobs[key] = job

    events = trace["events"]
    require(isinstance(events, list) and len(events) == len(jobs), "incomplete job trace")
    by_worker = [[] for _ in units]
    waits, service, finish = {}, {}, {}
    changes = defaultdict(lambda: [0, 0])
    for event in events:
        fields(event, "id worker begin_ns end_ns")
        key, worker = event["id"], event["worker"]
        require(name(key) and key in jobs and key not in finish, "unexpected or repeated completion")
        require(integer(worker) and worker < workers, "unplanned worker")
        a, b = event["begin_ns"], event["end_ns"]
        ready = jobs[key]["ready_ns"]
        require(integer(a) and integer(b) and ready <= a < b <= drain, key + " invalid service interval")
        by_worker[worker].append((a, b, key))
        waits[key], service[key], finish[key] = a - ready, b - a, b
        changes[ready][0] += 1
        changes[a][0] -= 1
        changes[a][1] += 1
        changes[b][1] -= 1

    occupied = []
    for i, work in enumerate(by_worker):
        work.sort()
        require(all(a[1] <= b[0] for a, b in zip(work, work[1:])), f"overlap on worker {i}")
        require(sum(jobs[key]["units"] for _, _, key in work) == units[i], f"wrong units on worker {i}")
        occupied.append(sum(end - start for start, end, _ in work))
    queue = pressure(changes, workers)
    require(queue["queued_job_ns"] == sum(waits.values()), "queue integral differs")
    final = worst(finish)
    return dict(
        stage=plan["stage"],
        plan_sha256=checksum,
        trace_sha256=hashlib.sha256(trace_bytes).hexdigest(),
        jobs=len(jobs),
        units=sum(units),
        workers=workers,
        idle_workers=occupied.count(0),
        occupied_ns=occupied,
        longest_dispatch_delay=worst(waits),
        longest_service=worst(service),
        last_finish=final,
        drain_ns=drain,
        after_last_ns=drain - final["ns"],
        **queue,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plan", type=Path)
    parser.add_argument("trace", type=Path)
    args = parser.parse_args()
    try:
        print(json.dumps(replay(args.plan.read_bytes(), args.trace.read_bytes()), sort_keys=True))
    except (ValueError, OSError) as error:
        parser.error(str(error))
