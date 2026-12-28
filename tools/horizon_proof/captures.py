"""Replay the mapping, storage, physical memory, compute, mods, display, input and tick evidence for registered packets."""

from pathlib import Path

from . import compute, frames, mapping, mods, residency, storage
from .proof_check import digest, load, require


def inside(root, path):
    require(path.resolve() == path and root in path.parents and path.is_file(), "unsafe capture path")
    return path


def compare(summary, outputs, exact, upper=()):
    for key in exact:
        require(type(outputs[key]) is int and outputs[key] == summary[key], "raw mismatch " + key)
    for key in upper:
        require(type(outputs[key]) is int and outputs[key] <= summary[key], "underreported " + key)


def replay(root: Path, cell, planned, summary, *, client=None):
    # The frozen cell lives at the baseline. Measurements may have different
    # timestamps but cannot pick easier oracles, process inventories or input.
    locked = planned["captures"]
    require(set(locked) == {"mapping", "residency", "frames", "workload", "compute", "storage", "mods"},
            "missing capture locks")
    refs = summary["evidence"]

    def evidence(role):
        ref = refs[role]
        path = inside(root, root / ref["file"])
        require(digest(path) == ref["sha256"], "changed capture " + role)
        return path

    def profile(path, key):
        inside(root, path)
        require(digest(path) == locked[key], "changed capture profile " + key)
        return path

    events = evidence("mapping")
    jobs = profile(events.with_name("mapping-plan.jsonl"), "mapping")
    lock = profile(events.with_name("workload-lock.json"), "workload")
    world = inside(root, events.with_name("world-inventory.jsonl"))
    m = mapping.reduce(jobs, events, lock=lock, world=world)
    coverage = m["coverage"]
    require(coverage["cell"] == cell and coverage["duration_ns"] == summary["observed_ns"],
            "foreign mapping cell or duration")
    require(m["scope"]["workload"] == planned["workload"], "wrong mapping workload")
    require(m["under_ten_seconds"], "mapping deadline")
    compare(summary, m, (), ["map_ns_upper"])

    events = evidence("storage")
    snapshot = load(profile(events.with_name("storage-profile.json"), "storage"))
    require(type(snapshot) is dict and snapshot.get("run") == cell
            and snapshot.get("device") == planned["device"]
            and snapshot.get("workload_sha256") == locked["workload"], "foreign storage scope")
    disk = storage.reduce_image(snapshot, locked["storage"], events, world, m)
    require(all(type(summary.get(k)) is int for k in storage.METRICS), "missing storage metric")
    compare(summary, disk, storage.METRICS)
    storage.check_plans(summary.get("hlp2_plans"), disk["hlp2_plans"])

    events = evidence("residency")
    process = load(profile(events.with_name("residency-profile.json"), "residency"))
    require(process["kind"] == "capture" and process["run"] == cell, "foreign or synthetic residency")
    window = process.get("gameplay")
    require(type(window) is dict and window.get("duration_ns") == summary["observed_ns"]
            and window.get("workload_sha256") == locked["workload"], "wrong gameplay interval or workload")
    with events.open("rb") as data:
        r = residency.reduce_trace(process, data)
    require(not any(r["gameplay_gaps_ns"].values()), "incomplete gameplay residency")
    require(r["status"] == "BELOW_LIMIT", "unresolved residency or memory limit")
    compare(
        summary,
        r,
        ["host_peak_bytes", "device_peak_bytes", "unexplained_bytes"],
        ["combined_peak_bytes_upper"],
    )

    events = evidence("compute")
    counters = load(profile(events.with_name("compute-profile.json"), "compute"))
    require(type(counters) is dict and counters.get("run") == cell
            and counters.get("device") == planned["device"]
            and counters.get("processes") == sorted(process["processes"])
            and all(counters.get(k) == window[k] for k in ("start_ns", "duration_ns", "workload_sha256")),
            "foreign compute scope")
    with events.open("rb") as data:
        costs = compute.reduce_trace(counters, locked["compute"], iter(lambda: data.readline(65537), b""))
    compare(summary, costs, compute.METRICS)

    events = evidence("mods")
    player = load(profile(events.with_name("mods-profile.json"), "mods"))
    require(type(player) is dict and player.get("run") == cell and player.get("device") == planned["device"]
            and player.get("workload_sha256") == locked["workload"], "foreign mods scope")
    workload = load(lock)
    with events.open("rb") as data:
        workflow = mods.reduce_trace(player, locked["mods"], iter(lambda: data.readline(65537), b""), workload, client)
    require(summary.get("rollback_verified") is True, "unconfirmed mods recovery")
    for key, value in workflow.items():
        require(type(summary.get(key)) is int and summary[key] == value, "raw mismatch " + key)

    capture = evidence("presentation")
    require(capture.name == "capture.json", "wrong frame metadata")
    folder = capture.parent
    for stream in frames.COLUMNS:
        inside(root, folder / (stream + ".csv"))
    require(evidence("input") == folder / "inputs.csv", "foreign input trace")
    spec = profile(folder / "profile.json", "frames")
    with evidence("native_frames").open(encoding="ascii") as native:
        f = frames.reduce_frames(spec, folder, native_csv=native)
    require(f["workload_sha256"] == locked["workload"], "wrong frame workload")
    require(f["status"] == "WITHIN_TRACE", "incomplete or missed frame, tick or response")
    require(
        f["min_rolling_native_frames_lower"] >= summary["min_rolling_native_frames_lower"],
        "inflated rolling count",
    )
    compare(
        summary,
        f,
        ["observed_ns", "native_frames", "missed_ticks", "input_to_photon_max_ns"],
        ["max_gap_ns_upper"],
    )
    require(f["stream_sha256"] == summary["frame_streams_sha256"], "frame streams changed")
