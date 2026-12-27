"""Replay a measured service-time trace on a bounded worker pool. A model only.

python3 -m tools.horizon_proof.worker_sweep jobs.json
"""

import argparse
import heapq
import json
from pathlib import Path

from .proof_check import load, require

STAGES = ("sample_ns", "mesh_ns", "store_ns")


def validate(rows, budget):
    require(type(budget) is int and budget > 0 and rows, "empty inventory or budget")
    keys = set()
    for row in rows:
        require(set(row) == {"id", "arrival_ns", "priority", "reserve_bytes", *STAGES}, "bad job fields")
        name = row["id"]
        require(isinstance(name, str) and name and name not in keys, "duplicate or missing ID")
        keys.add(name)
        for k in ("arrival_ns", "priority", "reserve_bytes", *STAGES):
            require(type(row[k]) is int and row[k] >= 0, "bad " + k)
        require(all(row[k] for k in STAGES) and 0 < row["reserve_bytes"] <= budget, "unserviceable job")


def simulate(rows, budget, cores, foreground, caps, age_ns):
    """Reserve each job's peak through store completion. Idle dispatch can borrow
    a free slot from another stage, up to its own cap. Aged work goes first.
    """
    validate(rows, budget)
    workers = cores - foreground
    require(
        0 < foreground < cores and len(caps) == 3 and min(caps) > 0 and age_ns > 0, "bad scheduling policy"
    )
    waiting = []
    pending = [(job["arrival_ns"], i) for i, job in enumerate(rows)]
    heapq.heapify(pending)
    busy = []
    active = [0, 0, 0]
    last = peak = reserved = max_age = 0
    worst = None
    done = 0
    first = pending[0][0]
    while pending or busy or waiting:
        candidates = [q[0][0] for q in (pending, busy) if q]
        require(candidates, "deadlock")
        last = min(candidates)
        while pending and pending[0][0] == last:
            now, i = heapq.heappop(pending)
            waiting.append((now, i, 0))
        while busy and busy[0][0] == last:
            _, i, stage = heapq.heappop(busy)
            active[stage] -= 1
            if stage == 2:
                reserved -= rows[i]["reserve_bytes"]
                done += 1
                final = rows[i]["id"]
            else:
                waiting.append((last, i, stage + 1))

        def rank(item):
            since, i, stage = item
            age = last - since
            # Once aging fires, stop favoring near jobs. Break ties by arrival
            # and stable input position to keep the replay deterministic.
            if age >= age_ns:
                return 0, since, 0, i
            return 1, rows[i]["priority"], -stage, i

        deferred = []
        hold = False
        for since, i, stage in sorted(waiting, key=rank):
            job = rows[i]
            size = job["reserve_bytes"]
            if len(busy) == workers or active[stage] >= caps[stage]:
                deferred.append((since, i, stage))
                continue
            if stage == 0:
                if hold or reserved + size > budget:
                    hold |= last - since >= age_ns
                    deferred.append((since, i, stage))
                    continue
                reserved += size
                peak = max(peak, reserved)
            if worst is None or last - since > max_age:
                worst = [job["id"], STAGES[stage]]
                max_age = last - since
            active[stage] += 1
            heapq.heappush(busy, (last + job[STAGES[stage]], i, stage))
        waiting = deferred
    require(done == len(rows) and reserved == 0, "unretired work")
    return dict(
        cores=cores,
        foreground=foreground,
        caps=caps,
        completed=done,
        model_elapsed_ns=last - first,
        final_job=final,
        peak_reserved_bytes=peak,
        max_stage_wait_ns=max_age,
        worst_wait=worst,
    )


def sweep(plan):
    rows, budget, age = plan["jobs"], plan["budget_bytes"], plan["age_ns"]
    validate(rows, budget)
    for cores in (2, 4, 8, 12, 16):
        n = cores - 1
        for sample in sorted({1, max(1, n // 2), n}):
            for mesh in sorted({1, max(1, n // 2), n}):
                for io in sorted({1, min(n, 2)}):
                    yield simulate(rows, budget, cores, 1, (sample, mesh, io), age)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plan", type=Path)
    for row in sweep(load(parser.parse_args().plan)):
        print(json.dumps(row))
