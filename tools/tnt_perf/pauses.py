"""Bracket slow presented frames against the adjacent probes in a Horizon TNT replay.

Read-only. The game samples presentation intervals at the *start* of the
frame but records CPU at the end of that frame. For an ordinary real-time
run the preceding CPU sample is the one inside that presentation interval.
Never append unmeasured time for the last CPU sample.
"""
from bisect import bisect_left
from pathlib import Path
import argparse
import json
import math
import statistics


def distribution(values):
    values = sorted(values)
    if not values:
        return None
    n = len(values)
    mean = statistics.mean(values)
    return dict(n=n, mean_ms=mean, fps=1000 / mean, worst_ms=values[-1], over_100_ms=sum(v > 100 for v in values),
                over_1_s=sum(v > 1000 for v in values),
                worst_percent_mean_ms=statistics.mean(values[-math.ceil(n / 100):]))


def inspect(folder, observer=False):
    def read(name):
        return json.loads((folder / name).read_text(encoding="utf-8"))
    info = read("report.json")
    if info["mode"] != "realtime":
        raise ValueError("requires a real-time flight")
    view = info["observer"] if observer else info
    raw = read("observer/stats.json" if observer else "stats.json")
    wall, cpu = raw["frame_ms"], raw["cpu_ms"]
    if not 1 < len(wall) == len(cpu) < (1 << 20):
        raise ValueError("incomplete frame series")
    if any(x <= 0 or not math.isfinite(x) for x in wall) or any(
            x < 0 or not math.isfinite(x) for x in cpu):
        raise ValueError("invalid frame times")
    samples = read("samples.json")
    views = [x["observer"] for x in samples] if observer else samples
    at = [v["recorded"] for v in views]
    if not at or not 0 <= at[0] <= at[-1] <= len(wall) or at != sorted(at):
        raise ValueError("nonmonotone frame cursor")
    if len({v["frame"] - v["recorded"] for v in views}) != 1:
        raise ValueError("discontinuous frame clock")
    bad = sum(u > v + .05 for u, v in zip(cpu[:-1], wall[1:]))
    if bad:
        raise ValueError(f"{bad} intervals cannot be matched to CPU work")

    def details(i):
        a = samples[i]
        v = views[i]
        return [round(v["t"], 4), a["ticks"], v["tracked"],
                v.get("expired_waiting"), v.get("progress_ids"), v.get("queued_events")]

    keys = ("before_first_probe", "after_last_probe", "more_expired_waiting",
            "fewer_expired_waiting", "other")
    groups = {k: [] for k in keys}
    slowest = []
    for i in sorted((i for i in range(1, len(wall)) if wall[i] > 100),
                    key=wall.__getitem__, reverse=True):
        j = bisect_left(at, i)
        if j == len(at):
            group = keys[1]
        elif j == 0:
            group = keys[0]
        else:
            a, b = (v.get("expired_waiting", 0) for v in views[j-1:j+1])
            group = keys[2 if a < b else 3 if a > b else 4]
        groups[group].append(wall[i])
        if len(slowest) < 8:
            slowest.append(dict(wall_index=i, wall_ms=wall[i], preceding_cpu_ms=cpu[i-1],
                                before=details(j-1) if j else None,
                                after=details(j) if j < len(at) else None))
    busy = view["busy"]
    left, right = busy["first_frame"], busy["end_frame"]
    if not 0 <= left <= right <= len(wall) or right - left != busy["frame_ms"].get("n", 0):
        raise ValueError("inconsistent busy window")
    n = sum(len(s) for s in groups.values())
    if n + (wall[0] > 100) != sum(x > 100 for x in wall):
        raise ValueError("incomplete intervals")
    return dict(path=str(folder), observer=observer, binary=info["binary"],
                cpu_start=left, cpu_end_exclusive=right,
                reported_busy=busy["frame_ms"], following_intervals=distribution(wall[left+1:right+1]),
                missing_last_busy_interval=bool(right == len(wall) and left != right),
                whole=distribution(wall), first_interval_ms=wall[0], last_cpu_ms=cpu[-1],
                last_cpu_has_following_interval=False,
                over_100_by_adjacent_observations={k: distribution(v) for k, v in groups.items()},
                probe_fields=["seconds", "server_tick", "tracked", "expired_waiting",
                              "progress_ids", "queued_events"], slowest=slowest)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", type=Path, nargs="+")
    parser.add_argument("--observer", action="store_true")
    args = parser.parse_args()
    print(json.dumps([inspect(path, args.observer) for path in args.runs], indent=2,
                     allow_nan=False))
