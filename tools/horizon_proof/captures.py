"""Replay the mapping, storage, physical memory, compute, mods, display, input and tick evidence for registered packets."""

from pathlib import Path

from . import compute, frames, mapping, mods, residency, storage
from .proof_check import Inventory, digest, load, require


def inside(root, path):
    require(path.resolve() == path and root in path.parents and path.is_file(), "unsafe capture path")
    return path


def compare(summary, outputs, exact, upper=()):
    for key in exact:
        require(type(outputs[key]) is int and outputs[key] == summary[key], "raw mismatch " + key)
    for key in upper:
        require(type(outputs[key]) is int and outputs[key] <= summary[key], "underreported " + key)


def replay(root: Path, cell, planned, summary, *, client=None, candidate=None, inventory=None):
    # The frozen cell lives at the baseline. Measurements may have different
    # timestamps but cannot pick easier oracles, process inventories or input.
    locked = planned["captures"]
    primary = {"mapping", "residency", "frames", "workload", "compute", "storage", "mods"}
    extra = {"mapping_residency", "mapping_compute"}
    require(set(locked) in (primary, primary | extra), "missing capture locks")
    refs = summary["evidence"]
    require(extra.intersection(refs) == extra.intersection(locked), "missing or unplanned mapping meters")
    separate = extra <= set(locked)
    require(separate == ("mapping_costs" in summary), "missing or unplanned mapping costs")
    inventory = inventory or Inventory()

    def evidence(role):
        ref = refs[role]
        path = inside(root, root / ref["file"])
        require(digest(path) == ref["sha256"], "changed capture " + role)
        inventory.artifact(ref["sha256"], role)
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

    if separate or m["meter_sha256"] is not None:
        require(m["meter_sha256"] == locked["mapping_residency" if separate else "residency"],
                "wrong mapping meter binding")
    storage_events = evidence("storage")
    snapshot = load(profile(storage_events.with_name("storage-profile.json"), "storage"))
    require(type(snapshot) is dict and snapshot.get("run") == cell
            and snapshot.get("device") == planned["device"]
            and snapshot.get("workload_sha256") == locked["workload"], "foreign storage scope")

    def meters(prefix, run):
        key = prefix + "residency"
        events = evidence(key)
        process = load(profile(events.with_name("residency-profile.json"), key))
        require(process["kind"] == "capture" and process["run"] == run, "foreign or synthetic residency")
        window = process.get("gameplay")
        require(type(window) is dict and window.get("workload_sha256") == locked["workload"]
                and (prefix != "" or window.get("duration_ns") == summary["observed_ns"]),
                "wrong gameplay interval or workload")
        with events.open("rb") as data:
            memory = residency.reduce_trace(process, data)
        require(not any(memory["gameplay_gaps_ns"].values()), "incomplete gameplay residency")
        require(memory["status"] == "BELOW_LIMIT", "unresolved residency or memory limit")

        key = prefix + "compute"
        events = evidence(key)
        counters = load(profile(events.with_name("compute-profile.json"), key))
        require(type(counters) is dict and counters.get("run") == run
                and counters.get("device") == planned["device"]
                and counters.get("processes") == sorted(process["processes"])
                and all(counters.get(k) == window[k] for k in ("start_ns", "duration_ns", "workload_sha256")),
                "foreign compute scope")
        with events.open("rb") as data:
            costs = compute.reduce_trace(counters, locked[key], iter(lambda: data.readline(65537), b""))
        return window, memory, costs

    window, gameplay, costs = meters("", cell)
    compare(summary, costs, compute.METRICS)
    measured = [gameplay]
    if separate:
        window, mapped, costs = meters("mapping_", cell + ".mapping")
        measured.append(mapped)
        reported = summary["mapping_costs"]
        require(type(reported) is dict and set(reported) == set(costs)
                and all(type(v) is int for v in reported.values()), "bad mapping costs")
        compare(reported, costs, compute.METRICS)

    # The paid interval includes queueing, both endpoint errors, and any
    # offset before T0. An equal duration with a different origin can miss it.
    start = window["start_ns"]
    end = start + window["duration_ns"]
    require(start <= m["request_ns_lower"] and m["finish_ns_upper"] <= end,
            "mapping interval outside measured load")
    exact = ["host_peak_bytes", "device_peak_bytes", "unexplained_bytes"]
    bound = ["combined_peak_bytes_upper"]
    compare(summary, {k: max(record[k] for record in measured) for k in exact + bound}, exact, bound)

    disk = storage.reduce_image(snapshot, locked["storage"], storage_events, world, m, active_end_ns=end)
    require(all(type(summary.get(k)) is int for k in storage.METRICS), "missing storage metric")
    compare(summary, disk, storage.METRICS)
    storage.check_plans(summary.get("hlp2_plans"), disk["hlp2_plans"])

    events = evidence("mods")
    player = load(profile(events.with_name("mods-profile.json"), "mods"))
    require(type(player) is dict and player.get("run") == cell and player.get("device") == planned["device"]
            and player.get("workload_sha256") == locked["workload"], "foreign mods scope")
    workload = load(lock)
    if candidate is not None and "candidate" in workload["builds"]:
        require(workload["builds"]["candidate"]["commit"] == candidate, "foreign candidate commit")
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
