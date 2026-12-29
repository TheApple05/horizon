#!/usr/bin/env python3
"""Replay TNT against a --features testing binary in a disposable, isolated world.

Example: python tools/tnt_load.py --client target/fast/horizon-client --scene chain --side 10
         --detail audit --out /tmp/chain-10
Counts are emitted by the integrated server. Frame metrics cover the complete
observation interval. Run audit, profile, flight and captures separately from
plain timings. A sprint advances a fixed number of game ticks and is not FPS.
"""
import argparse
from contextlib import ExitStack, contextmanager
import hashlib
import json
import math
import mmap
import os
from pathlib import Path
import shutil
import struct
import statistics
import subprocess
import sys
import tempfile
import threading
import time

if __package__:
    from . import lab, perf_bench as bench, tnt_chain_bench as chain
else:
    import lab
    import perf_bench as bench
    import tnt_chain_bench as chain


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, allow_nan=False) + "\n", encoding="utf-8")


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def distribution(ms):
    ms = sorted(ms)
    n = len(ms)
    if not n:
        return {}
    return dict(n=n, avg=statistics.mean(ms), p50=statistics.median(ms),
                p95=ms[math.ceil(n * .95) - 1], p99=ms[math.ceil(n * .99) - 1],
                worst=ms[-1], worst_1pct_mean=statistics.mean(ms[-math.ceil(n / 100):]),
                over_50=sum(v > 50 for v in ms), over_100=sum(v > 100 for v in ms))


def read_areas(ctl, prefix, boxes):
    """Queue a few read-only queries at a time after the game is frozen.

    Each request retains the normal 32k volume limit and authentication.
    Consume in box order, independent of the order the replies become ready.
    No command that changes the level is pipelined.
    """
    lines = [prefix + " ".join(map(str, box)) for box in boxes]
    connection = getattr(ctl, "control", None)
    if connection is None or len(lines) < 3:
        for line in lines:
            yield ctl(line, timeout=60)
        return
    for i in range(0, len(lines), 6):
        with ExitStack() as stack:
            requests = []
            for line in lines[i:i+6]:
                socket = stack.enter_context(connection.connect(timeout=60))
                socket.sendall((line + "\n").encode())
                requests.append((socket, line))
            for socket, line in requests:
                reply = json.loads(bench.read_line(socket))
                if "error" in reply:
                    raise RuntimeError(f"{line}: {reply['error']}")
                yield reply


def state(ctl, boxes, client=False):
    """Include coordinates and block states, so equal totals alone cannot pass."""
    sha = hashlib.sha256()
    counts = {}
    for data in read_areas(ctl, "blocks " if client else "simulation blocks ", boxes):
        sha.update(json.dumps(data["blocks"], separators=(",", ":")).encode())
        for name, n in data["counts"].items():
            counts[name] = counts.get(name, 0) + n
    return dict(counts=counts, digest=sha.hexdigest())


def differences(ctl, affected, guest=None):
    """On failure, recheck the frozen blocks and keep actual coordinates
    and states. An empty recheck suggests a late update, still a failure."""
    count = 0
    first = []
    for box in affected:
        a, = read_areas(ctl, "simulation blocks ", [box])
        b, = read_areas(guest or ctl, "blocks ", [box])
        if a["blocks"] == b["blocks"]:
            continue
        have = {tuple(v[:3]): v[3] for v in a["blocks"]}
        seen = {tuple(v[:3]): v[3] for v in b["blocks"]}
        for pos in sorted(have.keys() | seen.keys()):
            if have.get(pos) != seen.get(pos):
                count += 1
                if len(first) < 16:
                    first.append([pos, have.get(pos), seen.get(pos)])
    return dict(count=count, first=first)


def check_audience(report, rows):
    """The blast count includes TNT that flew out of range before expiring."""
    if not rows or any("audience" not in (row.get("audit") or {}) for row in rows):
        return
    start, end = report["effects_start"], report["effects_end"]
    if start.get("viewer") is None or start["viewer"] != end.get("viewer"):
        raise RuntimeError("changed or missing explosion viewer")
    viewer = str(start["viewer"])
    expected = sum(row["audit"]["audience"].get(viewer, 0) for row in rows)
    sound = "minecraft:entity.generic.explode"
    heard = end["heard"].get(sound, 0) - start["heard"].get(sound, 0)
    emitters = end["particles"].get("explosion_emitter", 0) - start["particles"].get("explosion_emitter", 0)
    report["audience"] = dict(viewer=viewer, in_range=expected, sounds=heard, emitters=emitters)
    if heard != expected or emitters != expected:
        raise RuntimeError(f"expected {expected} blasts in range, got {heard} sounds and {emitters} emitters")


def boxes(side, floor):
    yield from chain.slabs(side)
    edge = -(side // 2)
    extent = edge + side - 1
    yield (0, 200, extent + 1, 0, 200, extent + 1)
    if floor:
        yield (edge, 200 + edge - 3, edge, extent, 200 + edge - 1, extent)


def effects(ctl, report, when):
    snapshot = ctl("tnt-bench effects")
    report["effects_" + when] = snapshot
    if report.get("mix"):
        speaker = ctl("audio status")
        if not speaker["live"] or not snapshot["sounds"].get("silent_sink"):
            raise RuntimeError("the full mixer is not running with a silent test sink")
        report["audio_format"] = speaker["output"]
        if when == "end":
            n = snapshot["sounds"]["output_frames"] - report["effects_start"]["sounds"]["output_frames"]
            if n <= 0:
                raise RuntimeError("no live mixer output during the scene")
            report["mixed_frames"] = n


def affected_sections(rows):
    """Every full 16-cube reached by a non-air blast hit, including terrain
    outside the original fixture. Each inspection stays under the box limit."""
    touched = {tuple(s) for row in rows for s in (row.get("audit") or {}).get("hit_sections", [])}
    return [(16*x,16*y,16*z,16*x+15,16*y+15,16*z+15) for x,y,z in sorted(touched)]


def synchronize(ctl, report):
    """Start generated entity IDs and per-entity randoms at the same point in
    replay runs. The testing seed switch alone starts at process creation,
    before terrain and background entities have finished loading."""
    if report.get("start_frozen") and report.get("repeat_unseeded_rng"):
        value = "424243 100000 42"
        if "digest-sync done" not in json.dumps(ctl("command digest-sync " + value)):
            raise RuntimeError("failed to synchronize level and entity randoms")
        report["sync"] = value


def loot_area(side):
    # Include the platform and ground below it after a synchronized blast,
    # and the adjacent section in each horizontal direction.
    edge = -(side // 2)
    high = edge + side - 1
    return (edge-16, 200+edge-35, edge-16, high+16, 200+high+16, high+16)


def stacks(rows):
    # Canonical order is independent of region iteration and entity IDs.
    return sorted(rows, key=lambda v: json.dumps(v, sort_keys=True))


def inspect_loot(ctl, area, side=None):
    x0, y0, z0, x1, y1, z1 = area
    boxes = ((x, y, z, min(x+31, x1), min(y+31, y1), min(z+31, z1))
             for y in range(y0, y1+1, 32)
             for z in range(z0, z1+1, 32)
             for x in range(x0, x1+1, 32))
    rows = []
    if side is not None:
        data = ctl(f"tnt-bench loot {side}", timeout=60)
        if tuple(data["lo"] + data["hi"]) != tuple(area):
            raise RuntimeError("loot sampling bounds differ")
        samples = [data]
    else:
        samples = read_areas(ctl, "tnt-bench inspect ", boxes)
    for data in samples:
        for e in data["entities"]:
            if e["type"] == "minecraft:item":
                s = e["stack"]
                rows.append([e["p"], s["item"], s["count"]])
            elif e["type"] == "minecraft:experience_orb":
                rows.append([e["p"], "xp", e["xp"]])
    return stacks(rows)


def saved_loot(world, area, *, census=None):
    """Read actual records on disk after disconnect, before gravity resumes."""
    if __package__:
        from . import anvil_dump as nbt
    else:
        import anvil_dump as nbt
    files = list(world.rglob("entities/r.*.*.mca"))
    if not files and not (world / "level.dat").is_file():
        raise RuntimeError("missing saved world")
    # An empty frozen world can have no entity regions at all. The caller
    # checks this result against the live level and the reopened one.
    rows, ids = [], set()
    for file in files:
        if "dimensions" in file.parts and "overworld" not in file.parts:
            continue
        rx, rz = map(int, file.stem.split(".")[1:])
        for (cx,cz), payload in nbt.region_payloads(file):
            x, z = cx+32*rx, cz+32*rz
            if census is None and not (area[0]//16 <= x <= area[3]//16 and area[2]//16 <= z <= area[5]//16):
                continue
            chunk = nbt.plain(nbt.read_named(payload), full=True)
            for e in chunk["Entities"]:
                if e["id"] not in ("minecraft:item", "minecraft:experience_orb"):
                    continue
                uid = tuple(e["UUID"])
                if uid in ids:
                    raise RuntimeError("duplicate saved drop UUID")
                ids.add(uid)
                if e["id"] == "minecraft:item":
                    item = e["Item"]
                    stack = [e["Pos"], item["id"], item.get("count", 1)]
                else:
                    stack = [e["Pos"], "xp", e["Value"] * e.get("Count", 1)]
                # After a long recovery, even valid survivors can have fallen
                # below the blast volume. Include ambient drops in a separate
                # record so a difference can be located without guessing.
                if census is not None:
                    census.append([*stack, e.get("Motion"), e.get("Age")])
                if all(lo <= v < hi+1 for v, lo, hi in zip(e["Pos"], area[:3], area[3:])):
                    rows.append(stack)
    return stacks(rows)


def wait_ticks(ctl, rows, goal, deadline, steps=False):
    while len(rows) < goal:
        left = deadline - time.monotonic()
        if left <= 0:
            raise TimeoutError(f"no completion after {len(rows)} ticks")
        sample = ctl("tnt-bench read", timeout=left)
        if sample["overflow"]:
            raise RuntimeError("incomplete level trace")
        rows.extend(sample["rows"])
        if len(rows) < goal:
            time.sleep(.01 if steps else .1)
    if len(rows) != goal:
        raise RuntimeError("unexpected extra simulation ticks")


def warmup(ctl, args, report):
    # Explicitly advance an empty level to a known turn before staging a
    # fixture. Keep all warmup rows separate from the workload's clock.
    ctl("tnt-bench start track 1")
    ctl(f"command tick sprint {args.warmup}")
    rows = []
    wait_ticks(ctl, rows, args.warmup, time.monotonic() + args.timeout)
    if any(row["game_time"] != i + 1 for i, row in enumerate(rows)):
        raise RuntimeError("the warmup did not start at game time zero")
    report["warmup_ticks"] = len(rows)
    write_json(args.out / "warmup.json", rows)


def stage(args, ctl, report):
    side = args.side
    lo = -(side // 2)
    hi = lo + side - 1
    z = max(28, hi + 18) if args.view == "close" else 96
    chunks = bench.view_chunks(12)
    bench.wait_loaded(ctl, lambda p: True, 180, chunks)
    if getattr(args, "warmup", 0):
        warmup(ctl, args, report)
    effects(ctl, report, "start")
    ctl(f"setblock 0 198 {z} obsidian")
    ctl(f"tp 0.5 199 {z + .5}")
    ctl("look-at 0 200 0")
    bench.wait_loaded(ctl, lambda p: abs(p[2] - z - .5) < 1, 180, chunks)
    # A Creative player can be pushed even with no steering input. In a
    # sprint the reply reaches the server on a different tick each run.
    # A fixed Spectator avoids changing later blast exposure via that path.
    role = "spectator" if getattr(args, "fixed_spectator", False) else args.flight
    if role == "spectator":
        ctl("command gamemode spectator")
    elif role == "creative":
        # The benchmark camera's fly command alone only changes local
        # state. Enter Creative in midair from Spectator so the server
        # also knows this player is flying. Then use ordinary inputs.
        ctl("command gamemode spectator")
        # The server cancels flight within one block of the ground when
        # leaving Spectator. Clear the platform before changing mode.
        ctl(f"tp 0.5 201 {z + .5}")
        bench.wait_loaded(ctl, lambda p: abs(p[1] - 201) < .1, 90, chunks)
        ctl("command gamemode creative")
        ctl("look-at 0 200 0")
    status = ctl("status")
    report.update(renderer=status["renderer"], distance=status["render_distance"], viewpoint=z,
                  view_height=status["player"]["position"][1])
    if args.floor:
        ctl(f"fill {lo} {200 + lo - 3} {lo} {hi} {200 + lo - 1} {hi} stone", timeout=45)
    if args.scene == "chain":
        placed = sum(ctl("fill " + " ".join(map(str, box)) + " tnt", timeout=45)["count"]
                     for box in chain.slabs(side))
        if placed != side**3:
            raise RuntimeError(f"only placed {placed} of {side**3} TNT")
    time.sleep(1)
    ctl("command tick freeze")
    synchronize(ctl, report)
    report["before"] = state(ctl, boxes(side, args.floor))
    if report["before"]["counts"].get("minecraft:tnt", 0) != (side**3 if args.scene == "chain" else 0):
        raise RuntimeError("incorrect initial TNT volume")
    suffix = " " + args.detail if args.detail != "plain" else ""
    report["start"] = ctl(f"tnt-bench start {args.scene} {side}{suffix}", timeout=30)
    if role in ("creative", "spectator") and "owner_flight" in report["start"]:
        flight = report["start"]["owner_flight"]
        if not flight or not flight["flying"] or not flight[role]:
            raise RuntimeError(f"server did not confirm {role} flight: {flight}")
    if report["start"]["initial_live"] != (0 if args.scene == "chain" else side**3):
        raise RuntimeError("incorrect initial entity count")
    time.sleep(.6)
    if args.shots:
        ctl(f"screenshot {args.out / 'before.png'}", timeout=30)
    ctl("stats reset")
    if args.scene == "chain":
        ctl(f"setblock 0 200 {hi + 1} redstone_block")


def finish_clip(ctl, report, folder):
    clip = report["clip"]
    clip.update(ctl("tnt-bench clip finish", timeout=30))
    if report.get("showcase"):
        # Keep the real mixer running past the last picture's complete
        # 1/60 s slot, even if the final readback needed no wait. Trim
        # with the recorded sample cursor, never fill with silent audio.
        time.sleep(.1)
        take = ctl("audio record stop", timeout=30)
        if (not take["frames_written"] or take["failed"] or take["active"]
                or take["finalizing"] or take["frames_written"] != take["frames_pushed"]):
            raise RuntimeError("incomplete game mix")
        if not 0 <= clip["audio_frame"] < clip["audio_end_frame"] <= take["frames_written"]:
            raise RuntimeError("invalid sample range")
        clip["audio"] = take
    width, height = clip["size"]
    size = width * height * 3 + 4
    path = folder / "live.rgb"
    if not clip["frames"] or path.stat().st_size != clip["frames"] * size:
        raise RuntimeError("partial live capture")
    with path.open("rb") as source:
        times = []
        for n in range(clip["frames"]):
            source.seek(n * size)
            times.append(struct.unpack("<I", source.read(4))[0])
    slots = [v * 60 // 1_000_000 for v in times]
    if any(a >= b for a,b in zip(slots, slots[1:])):
        raise RuntimeError("unordered live frame timestamps")
    clip["sampled_span_us"] = times[-1] - times[0]
    clip["gaps_ms"] = distribution((b-a)*.001 for a,b in zip(times,times[1:]))
    clip["empty_slots"] = slots[-1] + 1 - len(slots)
    clip["time_limit_reached"] = clip["elapsed_us"] > 15_000_000
    write_json(folder / "clip.json", dict(clip, timestamps_us=times))


def flight_stats(views):
    """Player motion and responsiveness, independently of fuse progress."""
    poses = [v["pose"] for v in views if v.get("pose")]
    if len(poses) < 2:
        raise RuntimeError("no continuous flight sample")
    points = [p["position"] for p in poses]
    heading = math.radians(poses[0]["yaw"])
    lateral = [-(p[0]-points[0][0])*math.cos(heading) - (p[2]-points[0][2])*math.sin(heading)
               for p in points]
    yaw = [(p["yaw"]-poses[0]["yaw"]+180) % 360-180 for p in poses]
    height = [p[1] for p in points]
    legs = [math.dist(a,b) for a,b in zip(points, points[1:])]
    turn = lateral.index(max(lateral))
    return dict(samples=len(points), start=points[0], end=points[-1],
                path=sum(legs), largest_step=max(legs), rise=max(height)-height[0],
                descent=height[0]-min(height), right=max(lateral),
                reversal=max(lateral)-min(lateral[turn:]), yaw_range=max(yaw)-min(yaw),
                flying_samples=sum(p["flying"] for p in poses))


def active_flight(samples, turns):
    """Bound controls by observed changes in this client's blast count."""
    receipts = [i for i, s in enumerate(samples)
                if s["explosion_sounds"] > (samples[i-1]["explosion_sounds"] if i else 0)]
    if len(receipts) < 2:
        return None
    active = samples[receipts[0]:receipts[-1]+1]
    start, end = active[0]["t"], active[-1]["t"]
    observed = [t["observed_ms"] for t in turns if "observed_ms" in t and
                t["sent"] >= start and t["sent"] + t["observed_ms"] / 1000 <= end]
    return dict(first_s=start, last_s=end, changes=len(receipts),
                motion=flight_stats(active), turn_ms=distribution(observed),
                control_ms=distribution(s["reply_ms"] for s in active))


def turn_observations(inputs, views, *, observer=False):
    """Bound time from a relative turn to the first sampled changed pose.
    Multiple overdue commands can land between samples. Keep those unmatched
    instead of treating their acknowledgements as proof of a rendered turn.
    """
    turns = []
    for event in inputs:
        if not event["command"].startswith("turn "):
            continue
        sent = event["observer_sent"] if observer else event["sent"]
        delta = float(event["command"].split()[1])
        i = next((i for i, sample in enumerate(views) if sample["t"] >= sent), None)
        observation = dict(sent=sent, degrees=delta)
        if i and views[i].get("pose") and views[i-1].get("pose"):
            a, b = views[i-1], views[i]
            observed = (b["pose"]["yaw"] - a["pose"]["yaw"] + 180) % 360 - 180
            observation.update(observed=observed, intervening_frames=b["frame"]-a["frame"])
            if abs(observed-delta) < .01:
                observation["observed_ms"] = (b["t"]-sent)*1e3
        turns.append(observation)
    return turns


def opposite(command):
    """The second player trades height with the first and keeps looking in."""
    if command.startswith("turn "):
        _, yaw, pitch = command.split()
        return f"turn {yaw} {-float(pitch)}"
    return command.replace("space", "shift")


def converge(players, height, output):
    """Use ordinary vertical flight to end at a shared viewing altitude."""
    held = {}
    deadline = time.perf_counter() + 15
    try:
        while time.perf_counter() < deadline:
            views = [player("tnt-bench view")["pose"] for player in players]
            if not all(views):
                raise RuntimeError("lost a player over the crater")
            output.write(json.dumps(views) + "\n")
            if not held and all(abs(height - v["position"][1]) <= 1.5 for v in views):
                return
            for i, (view, player) in enumerate(zip(views, players)):
                delta = height - view["position"][1]
                key = None if abs(delta) <= 1 else "space" if delta > 0 else "shift"
                if held.get(i) == key:
                    continue
                if i in held:
                    player(f"key {held.pop(i)} up")
                if key:
                    held[i] = key
                    player(f"key {key} down")
            time.sleep(.06)
    finally:
        for i, key in held.items():
            players[i](f"key {key} up")
    raise RuntimeError("players did not reach the common viewing altitude")


def meet(players, level, out, *, exchange=False):
    """Use player inputs to approach a common view once the timed interval
    and the final block checks have ended. Never move the players by teleport."""
    deadline = time.perf_counter() + 12
    active = set(range(len(players)))
    poses = []
    with out.open("w", encoding="utf-8") as f:
        try:
            for view in players:
                view(f"look-at 0 {level} 0")
                view("key w down")
            while active and time.perf_counter() < deadline:
                poses = [c("tnt-bench view")["pose"] for c in players]
                if not all(poses):
                    raise RuntimeError("lost a player during approach")
                f.write(json.dumps(poses) + "\n")
                for i in list(active):
                    x,y,z = poses[i]["position"]
                    if math.hypot(x,z) <= 6:
                        players[i]("key w up")
                        active.remove(i)
                    else:
                        # Travel horizontally. Re-aim as momentum changes.
                        players[i](f"look-at 0 {y+1.62} 0")
                if active:
                    time.sleep(.08)
        finally:
            for i in active:
                players[i]("key w up")
        if exchange and not active:
            converge(players, level + 12, f)
    if active:
        raise RuntimeError("players did not meet at the crater")
    time.sleep(.35)
    for c in players:
        c(f"look-at 0 {level} 0")
    poses = [c("tnt-bench view")["pose"] for c in players]
    if exchange and any(math.dist(pose["position"], (0, level + 12, 0)) > 6 for pose in poses):
        raise RuntimeError("players drifted away from the common crater view")
    return poses


def maneuvers():
    return [(0, "key d down"), (.65, "key space down"), (1, "turn -24 19"),
            (1.35, "key d up"), (1.4, "key a down"), (1.75, "key space up"),
            (2, "turn 45 -10"), (2.6, "key a up"), (2.7, "turn -21 -9")]


def exchange_moves(height):
    # At the default Spectator speed both players move about 7.5
    # blocks per second vertically. Keep the same turns and reversal,
    # but let each reach the other player's starting height.
    moves = [(t, key) for t, key in maneuvers() if not key.startswith("key space ")]
    release = .1 + abs(height) / 7.5
    moves.extend([(.1, "key space down"), (release, "key space up"),
                  (max(3, release + .25), "look-at 0 200 0")])
    return sorted(moves)


def showcase_moves():
    # Keep the subject in the frame. Stress runs still use the sharp
    # reversals above and measure input delay separately.
    return [(0, "key d down"), (.46, "key d up"), (.7, "key space down"),
            (1, "key space up"), (1.27, "key a down"), (2.21, "key a up"),
            (3.15, "key d down"), (3.62, "key d up")]


def observe(args, ctl, report, proc, observer=None):
    actions = []
    # Begin at the same approach to ignition on both builds, including
    # when it takes much longer than four seconds to reach game tick 64.
    stop_after = getattr(args, "stop_after", None)
    if stop_after:
        report["motion_only"] = True
        report["requested_ticks"] = stop_after
    # A large spawn may still be travelling to the client after several
    # server ticks. A turn during that wait is not evidence of loaded flight.
    loaded = getattr(args, "flight_loaded", False)
    approach = 0 if stop_after else 6 if args.scene == "burst" else 64
    during_blast = getattr(args, "during_blast", False)
    exchanging = getattr(args, "exchange", False)
    if exchanging and args.scene == "burst":
        # With up to 8,000 simultaneous charges the effect can finish
        # before the guest completes a half crossing from turn three.
        # Start both flyers at ignition. Keep the same destinations and
        # require actual overlap with effects on the two views.
        approach = 0 if args.side <= 20 else 3
    descending = False
    maneuver = args.flight != "still"
    next_pan = math.inf
    rows, samples = [], []
    seen, peak, next_shot = 0, 0, 0
    start = time.perf_counter()
    deadline = start + args.timeout
    ctl(f"command tick sprint {args.ticks}" if args.mode == "sprint" else "command tick unfreeze",
        timeout=args.timeout)
    with (args.out / "progress.jsonl").open("w", encoding="utf-8") as log:
        while True:
            now = time.perf_counter()
            left = deadline - now
            if left < 0:
                raise TimeoutError(f"budget exceeded after {len(rows)} observed ticks")
            if proc.poll() is not None:
                raise RuntimeError(f"game exited with {proc.returncode}")
            if args.clip and "clip" not in report and (len(rows) >= approach or seen):
                if report.get("showcase"):
                    ctl(f"audio record start {args.out / 'game.wav'}")
                report["clip"] = ctl("tnt-bench clip start")
                report["clip"].update(tick=len(rows), started_s=now-start)
            ready = not loaded or (samples and rows and samples[-1]["tracked"] == report["count"])
            # In a long turn all three maneuvers can finish before the first
            # detonation. Wait for the client's own first blast receipt in
            # this separate test. A finished server row alone cannot prove
            # the camera moved while effects were still being received.
            if during_blast and maneuver:
                ready = samples and samples[-1]["explosion_sounds"] > 0
                if not ready and seen and not rows[-1]["live"]:
                    ready = True
            if maneuver and ready and (during_blast or len(rows) >= approach or seen):
                if loaded:
                    report["flight_loaded"] = dict(
                        sample=len(samples)-1, tracked=samples[-1]["tracked"], tick=len(rows),
                        time=samples[-1]["t"])
                turn_start = now - start
                if observer and not stop_after and args.flight == "spectator":
                    height = report["observer"]["start"]["pose"]["position"][1]
                    moves = exchange_moves(height - report["view_height"])
                else:
                    moves = showcase_moves() if report.get("showcase") else maneuvers()
                actions = [(turn_start + t, key) for t, key in moves]
                report["turn_start_tick"] = len(rows)
                maneuver = False
                if not report.get("showcase"):
                    next_pan = turn_start + 3.25
            if not actions and now - start >= next_pan and rows and (rows[-1]["live"] or not seen):
                # Continue steering during long turns. Issue no burst of overdue
                # commands if the previous frame stalled.
                due = now - start
                actions = [(due, "look-at 0 200 0"), (due + .6, "turn -13 3"), (due + 1.2, "turn 13 -3")]
                next_pan = due + 2.5
            while actions and actions[0][0] <= now - start:
                due, command = actions.pop(0)
                before = time.perf_counter()
                ctl(command, timeout=left)
                replied = time.perf_counter()
                event = dict(command=command, due=due, sent=before-start, host_reply_ms=(replied-before)*1e3)
                if observer:
                    # In the exchange test let the descending player finish
                    # the same distance even if its flight clock slows down.
                    if exchanging and command == "key space down":
                        descending = True
                    if not exchanging or command != "key space up":
                        guest_start = time.perf_counter()
                        observer(command, left)
                        replied = time.perf_counter()
                        event.update(observer_sent=guest_start-start, observer_reply_ms=(replied-guest_start)*1e3)
                # Preserve the round trip for both commands as a separate measure.
                event["reply_ms"] = (replied-before)*1e3
                report.setdefault("input", []).append(event)
            before = time.perf_counter()
            sample = ctl("tnt-bench read", timeout=left)
            sample.update(t=time.perf_counter()-start, reply_ms=(time.perf_counter()-before)*1e3)
            if getattr(args, "watch_effects", False):
                # A producer count on its own does not prove a particle
                # reached the screen. Keep the costs of this extra poll
                # out of timing comparisons.
                particles = ctl("tnt-bench effects", timeout=left)["particles"]
                sample.update(emitters=particles.get("explosion_emitter", 0),
                              sprites=particles.get("explosion", 0),
                              effects_at=time.perf_counter()-start)
            if observer:
                sample["observer"] = observer(None, left)
                sample["observer"]["t"] = time.perf_counter() - start
                if descending and sample["observer"]["pose"]["position"][1] <= report["view_height"] + .75:
                    observer("key space up", left)
                    descending = False
                    report["released_descent_s"] = time.perf_counter() - start
            log.write(json.dumps(sample) + "\n")
            log.flush()
            if sample["overflow"]:
                raise RuntimeError("incomplete server trace")
            for row in sample.pop("rows"):
                if row["index"] != len(rows) + 1:
                    raise RuntimeError("server tick gap")
                rows.append(row)
                seen += row["blasts"]
                peak = max(peak, row["live"])
            sample.update(ticks=len(rows), blasts=seen)
            samples.append(sample)
            if args.shots and now >= next_shot and len(samples) < 400:
                ctl(f"screenshot {args.out / f'frame-{len(samples):04}.png'}", timeout=30)
                next_shot = now + .25
            if args.mode == "sprint" and len(rows) >= args.ticks:
                break
            if stop_after and len(rows) >= stop_after:
                # Complete the server turn already under way. A freeze
                # request cannot interrupt it. Report any extra ticks.
                ctl("command tick freeze", timeout=left)
                if args.flight != "still":
                    for key in ("a", "d", "space"):
                        ctl(f"key {key} up", timeout=left)
                        if observer:
                            observer(f"key {key} up", left)
                break
            if (args.mode == "realtime" and seen and len(rows) >= 20
                    and not actions and not maneuver and not descending):
                if all(not r["live"] and not r["blasts"] for r in rows[-20:]):
                    break
                # Fuses outside entity-ticking chunks stop until a player
                # returns. Record an unfinished scene after two seconds of
                # inactive game ticks. Do not force a ticket or count a hit.
                if rows[-1]["live"] and len(rows) >= 40 and all(
                    not (r["moved"] or r["blasts"] or r["primed"]) for r in rows[-40:]
                ):
                    report["inactive_from_tick"] = rows[-40]["index"]
                    break
            # Avoid rounding a turn or a reversal to the next 80 ms poll.
            # Keep the deadline independent of time spent waiting on a frame.
            delay = .04 if args.flight != "still" else .2
            if actions:
                delay = min(delay, actions[0][0] + start - time.perf_counter())
            if delay > 0:
                time.sleep(delay)
    report.update(observed_s=time.perf_counter()-start, peak_live_end_tick=peak, input_samples=len(samples))
    raw = ctl("stats raw", timeout=30)
    write_json(args.out / "stats.json", raw)
    for key in ("frame_ms", "cpu_ms", "gpu_ms"):
        report[key] = distribution(raw.get(key, []))
    if not 0 < len(raw["frame_ms"]) < 1 << 20 or min(raw["frame_ms"]) <= 0:
        raise RuntimeError("empty, invalid or truncated frame series")
    report["rendered_fps"] = 1e3 / report["frame_ms"]["avg"]
    if args.clip:
        if "clip" not in report:
            raise RuntimeError("no live clip started")
        finish_clip(ctl, report, args.out)
    if args.mode == "realtime":
        if not stop_after:
            ctl("command tick freeze", timeout=args.timeout)
        tail = ctl("tnt-bench read", timeout=args.timeout)
        if tail["overflow"]:
            raise RuntimeError("incomplete final server trace")
        rows.extend(tail["rows"])
        if any(row["index"] != i for i, row in enumerate(rows, 1)):
            raise RuntimeError("server tick gap at freeze")
        if stop_after:
            report["extra_ticks"] = len(rows) - stop_after
    elif len(rows) != args.ticks:
        raise RuntimeError(f"expected {args.ticks} ticks, observed {len(rows)}")
    write_json(args.out / "ticks.json", rows)
    write_json(args.out / "samples.json", samples)
    if loaded and "flight_loaded" not in report:
        raise RuntimeError("no flight sample after the full cohort reached this client")
    busy_frames(samples, rows, raw, report)
    if args.scene in ("burst", "live"):
        report["fully_tracked"] = fully_tracked(samples, raw, report["count"])
    if args.mode == "realtime":
        report["saw_running"] = any(s.get("client_frozen") is False for s in samples)
        if observer:
            report["observer"]["saw_running"] = any(
                s["observer"].get("client_frozen") is False for s in samples
            )
    if args.flight != "still":
        report["motion"] = flight_stats(samples)
        report["turns"] = turn_observations(report.get("input", []), samples)
        if during_blast:
            report["during_blast"] = active_flight(samples, report["turns"])
        if observer:
            views = [s["observer"] for s in samples]
            report["observer"]["motion"] = flight_stats(views)
            report["observer"]["turns"] = turn_observations(report.get("input", []), views, observer=True)
            crossing = next((s for s in samples
                             if s.get("pose") and s["observer"].get("pose")
                             and s["pose"]["position"][1] >= s["observer"]["pose"]["position"][1]), None)
            report["overtook"] = crossing is not None
            if crossing:
                report["crossing"] = {key: crossing[key] for key in ("t", "ticks", "blasts")}
            if exchanging:
                final = samples[-1]
                high = report["observer"]["start"]["pose"]["position"][1]
                low = report["view_height"]
                report["exchange_errors"] = [
                    abs(final["pose"]["position"][1] - high),
                    abs(final["observer"]["pose"]["position"][1] - low)]
                report["crossed_during_effects"] = False
                if crossing:
                    first, last = (sum(x["explosion_sounds"] for x in (record, record["observer"]))
                                   for record in (crossing, final))
                    report["crossed_during_effects"] = 0 < first < last
    return rows


def submitted_motion(views):
    """Follow the same drawn TNT across samples from different frames, in world coordinates.

    Restrict this to the loaded, moving interval. The last tick can be
    presenting confirmed explosions even before its server record arrives.
    A still interval means all shared probes were still. Skip reused frames and
    never bridge missing views or an entirely different set of models.
    """
    previous = None
    steps, gaps = [], []
    longest, held = 0., {}
    for view in views:
        if view.get("progress_ids") or view.get("explosion_sounds"):
            break
        points = {p["id"]: p["center"] for p in view.get("prepared_sample", [])}
        if not points or view.get("client_frozen"):
            previous, held = None, {}
            continue
        if previous and previous[0] == view["frame"]:
            continue
        now = view["t"]
        if previous:
            _, then, old = previous
            common = old.keys() & points.keys()
            if common:
                steps.append(max(math.dist(old[i], points[i]) for i in common))
                gaps.append(1000 * (now - then))
                # Camera-relative f32 origins introduce a few ulps of error.
                # Compare to the start, not just the last tiny displacement.
                held = {i: held.get(i, (then, old[i])) for i in common}
                if any(math.dist(p, points[i]) > 4e-5 for i, (_, p) in held.items()):
                    held.clear()
                else:
                    longest = max(longest, now - min(t for t, _ in held.values()))
            else:
                held.clear()
        previous = view["frame"], now, points
    if not steps:
        return None
    return dict(pairs=len(steps), moved_pairs=sum(d > 4e-5 for d in steps),
                max_sampled_hold_ms=longest * 1000, gap_ms=distribution(gaps),
                max_step_blocks=max(steps), median_step_blocks=statistics.median(steps))


def fully_tracked(samples, raw, expected, other=False):
    """First unbroken interval with the entire moving load before any blast.

    Keep both the renderer's frame series and independent observation times.
    They need not have identical endpoints when a long frame is in progress.
    """
    views = []
    for sample in samples:
        if sample["blasts"]:
            break
        view = sample["observer"] if other else sample
        if view["tracked"] == expected:
            views.append(view)
        elif views:
            break
    if len(views) < 2:
        return None
    start, end = views[0], views[-1]
    left, right = start["recorded"], end["recorded"]
    frames = raw["frame_ms"][left:right]
    return dict(tracked=expected, samples=len(views), first_frame=left, end_frame=right,
                submitted_motion=submitted_motion(views),
                frame_ms=distribution(frames), fps=1000 / statistics.mean(frames) if frames else None,
                observed_s=end["t"] - start["t"], redraws=end["frame"] - start["frame"],
                held_samples=sum(bool(v.get("holding")) for v in views),
                control_ms=distribution(v["reply_ms"] for v in views))


def busy_frames(samples, rows, raw, report, other=False):
    """Include every observed frame enclosing the highest-density blast ticks.

    Bracket each boundary by a control sample. A single long server tick
    contributes its entire render interval. Never infer FPS from game time.
    """
    peak = max((row["blasts"] for row in rows), default=0)
    busy = [r["index"] for r in rows if r["blasts"] * 10 >= peak and (peak or r["moved"])]
    if not busy or not samples:
        return
    # During one long tick, many samples have the same completed index.
    # Go back before that run of samples, and through the following update.
    start = max((i for i, sample in enumerate(samples) if sample["ticks"] < busy[0] - 1), default=-1)
    end = next((i for i, sample in enumerate(samples) if sample["ticks"] > busy[-1]), len(samples)-1)

    def viewpoint(sample):
        return sample["observer"] if other else sample

    left = viewpoint(samples[start])["recorded"] if start >= 0 else 0
    right = viewpoint(samples[end])["recorded"]
    frames = raw["frame_ms"][left:right]
    report["busy"] = dict(start_tick=busy[0], end_tick=busy[-1], first_frame=left, end_frame=right,
                          frame_ms=distribution(frames), fps=1000/statistics.mean(frames) if frames else None)
    # Movement before detonation can cost more than the burst. Split only
    # at observed boundaries. Never assign an interpolated time to a tick.
    all_views = [viewpoint(s) for s in samples]
    report["all_control_ms"] = distribution(v["reply_ms"] for v in all_views)
    if peak:
        first = next(r["index"] for r in rows if r["blasts"])
        last = max(r["index"] for r in rows if r["blasts"])
        burning = [viewpoint(s) for s in samples if s["ticks"] < first]
        if burning:
            report["before_first_blast_ms"] = distribution(raw["frame_ms"][:burning[-1]["recorded"]])
        settled = next((viewpoint(s) for s in samples if s["ticks"] >= last and not viewpoint(s)["tracked"]
                        and not viewpoint(s).get("expired_waiting")), None)
        if settled is not None:
            report["after_removal_ms"] = distribution(raw["frame_ms"][settled["recorded"]:])
    views = all_views[max(start,0):end+1]
    report["control_ms"] = distribution(v["reply_ms"] for v in views)
    report["sample_gaps_ms"] = distribution(
        (b["t"] - a["t"]) * 1e3 for a, b in zip(views, views[1:]))
    report["tracked_peak_busy"] = max((v["tracked"] for v in views), default=0)
    report["peak_terminal_poses"] = max((v.get("terminal_poses", 0) for v in views), default=0)
    # Terminal poses are retained candidates. A negotiated completion
    # can retire their drawing before the ordinary removal arrives. The
    # last gather and latest receipt need not belong to the same frame.
    if all_views and "progress_ids" in all_views[0]:
        report["draw_progress"] = dict(
            peak_confirmed=max(v["progress_ids"] for v in all_views),
            peak_retired_in_gather=max(v["gathered_finished"] for v in all_views),
            peak_prepared_models=max(v["gathered_models"] for v in all_views),
            peak_cached_poses=max(v["cached_poses"] for v in all_views),
            sampled_retirements=len({v["gathered_finished"] for v in all_views if v["gathered_finished"]}),
        )
    report["peak_waiting_for_removal"] = max((v.get("expired_waiting", 0) for v in views), default=0)
    report["external_markers"] = max((v.get("external_markers", 0) for v in views), default=0)
    report["held_samples"] = sum(bool(v.get("holding")) for v in views)
    report["blast_sounds"] = max((v.get("explosion_sounds", 0) for v in views), default=0)
    # Conservative lower bound between observed window samples. The packet
    # may clear anywhere between the last positive and first negative sample.
    began = None
    longest = 0
    for sample in samples:
        current = viewpoint(sample)
        if current.get("expired_waiting", 0) and current["tracked"] == 0:
            if began is None:
                began = sample["t"]
            longest = max(longest, sample["t"] - began)
        else:
            began = None
    report["all_expired_waiting_ms"] = longest * 1000
    # A pose can still be submitted after client-side expiry. Count these
    # separately from moving entities. The actual picture needs a capture.
    missing = [viewpoint(s) for s in samples
               if viewpoint(s).get("expired_waiting", 0) > viewpoint(s).get("terminal_poses", 0)
               and not viewpoint(s)["tracked"]]
    report["expired_without_pose_samples"] = len(missing)
    report["expired_without_pose_before_sound"] = sum(not v.get("explosion_sounds", 0) for v in missing)
    report["terminal_poses_at_end"] = viewpoint(samples[-1]).get("terminal_poses", 0)
    if not other and samples and "effects_at" in samples[0]:
        report["effect_samples"] = {
            k: dict(first=next((s[clock] for s in samples if s[k] > 0), None),
                    updates=sum(a[k] != b[k] for a, b in zip(samples, samples[1:])),
                    peak=max(s[k] for s in samples),
                    while_held=max((s[k] for s in samples if s.get("holding")), default=0))
            for k, clock in (("emitters", "effects_at"), ("sprites", "effects_at"), ("explosion_sounds", "t"))
        }
    if not other:
        report["visible_gaps_to_check"] = [
            s["t"] for s in samples if 0 < s["ticks"] <= len(rows)
            and rows[s["ticks"]-1]["live"] > 0 and s["tracked"] == 0]
        if report.get("input"):
            report["command_ms"] = distribution(item["reply_ms"] for item in report["input"])
            report["max_command_lateness_ms"] = max((v["sent"]-v["due"])*1000 for v in report["input"])


def summarize(args, rows, report):
    if not rows:
        raise RuntimeError("no completed server ticks")
    if any(b["game_time"] - a["game_time"] != 1 for a, b in zip(rows, rows[1:])):
        raise RuntimeError("game clock advanced without a corresponding trace row")
    window = [r for r in rows if r["moved"] or r["blasts"]]
    if not window:
        raise RuntimeError("no fuses advanced")
    times = [r["world_ms"] for r in window]
    report.update(ticks=len(rows), world_ms=distribution(times), total_world_ms=sum(times),
                  active_tick_count=len(window), first_blast=next((r["index"] for r in rows if r["blasts"]), None),
                  primed=sum(r["primed"] for r in rows), blasts=sum(r["blasts"] for r in rows),
                  max_blasts=max(r["blasts"] for r in rows), max_moved=max(r["moved"] for r in rows),
                  hits=sum(r["block_hits"] for r in rows), final_live=rows[-1]["live"],
                  first_active=window[0]["index"], last_active=window[-1]["index"])
    cycles = [b["end_ms"] - a["end_ms"] for a, b in zip(rows, rows[1:]) if b['moved'] or b['blasts']]
    report["server_intervals_ms"] = distribution(cycles)
    report["network_ms"] = distribution(r["network_ms"] for r in window)
    report["total_network_ms"] = sum(r["network_ms"] for r in window)
    if cycles:
        report["observed_tps"] = 1000 / statistics.mean(cycles)
    if args.detail == "profile":
        report["stage_totals_ms"] = dict(zip(("movement", "rays", "entities", "blocks", "effects"),
                                               map(sum, zip(*(r["stage_ms"] for r in window)))))
    if args.detail == "audit":
        for r in rows:
            if r["moved"] != r["audit"]["distinct_moved"] or r["blasts"] != r["audit"]["distinct_blasts"]:
                raise RuntimeError(f"duplicate entity in tick {r['index']}")
        report["max_distinct_live_before_blast"] = max(
            (r["audit"]["distinct_moved"] for r in rows if not report["first_blast"] or r["index"] < report["first_blast"]),
            default=0)
        report["max_distinct_blasts"] = max(r["audit"]["distinct_blasts"] for r in rows)
        report["contacts"] = sum(r["audit"]["contacts"] for r in rows)
        report["pre_hook_drop_items"] = sum(r["audit"]["drop_items"] for r in rows)
    if args.scene == "burst" and report["max_blasts"] != args.side ** 3:
        raise RuntimeError("the synchronized detonation did not complete in a single tick")
    if args.scene == "live" and window[0]["moved"] != args.side ** 3:
        raise RuntimeError("some initial fuses did not advance")
    if args.scene == "chain" and report["primed"] < min(2, args.side**3):
        raise RuntimeError("chain never propagated")
    if report["primed"] != report["blasts"] + report["final_live"]:
        raise RuntimeError("unexplained loss or extra priming")
    report["all_primed_detonated"] = report["final_live"] == 0
    if report.get("motion_only"):
        if len(rows) < report["requested_ticks"] or report["blasts"]:
            raise RuntimeError("requested live interval missed or ran through a detonation")
        if any(r["moved"] != report["count"] for r in rows):
            raise RuntimeError("not all fuses advanced throughout the motion trial")
    elif args.mode == "realtime" and report["final_live"]:
        report["unfinished"] = True


def memory_available():
    """Physical and commit headroom on a shared Windows host."""
    if sys.platform == "win32":
        import ctypes

        class Status(ctypes.Structure):
            _fields_ = [("length", ctypes.c_uint32), ("load", ctypes.c_uint32)] + [
                (key, ctypes.c_uint64) for key in ("total", "available", "commit", "free_commit",
                                                 "virtual", "free_virtual", "extended")]

        status = Status(length=ctypes.sizeof(Status))
        if ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
            return min(status.available, status.free_commit), status.total
    if sys.platform == "linux":
        data = Path("/proc/meminfo")
        if data.exists():
            fields = {k: int(v.split()[0])*1024 for k, v in
                      (line.split(":", 1) for line in data.read_text().splitlines())}
            if "MemAvailable" in fields:
                return fields["MemAvailable"], fields["MemTotal"]
    return None


RESERVE_MB = int(os.environ.get("HORIZON_BENCH_RESERVE_MIB", "0"))


def guard(proc, stop, report):
    # Every process here owns only a temporary save. Keep the machine
    # usable even during an unresponsive spawn, render, save or long tick.
    while not stop.wait(.5):
        if proc.poll() is not None:
            return
        reading = memory_available()
        if reading is not None:
            available, total = reading
            floor = max(RESERVE_MB * 2**20, min(6 * 2**30, total // 8))
            report["min_free_mb"] = min(report.get("min_free_mb", float("inf")), available / 2**20)
            if available < floor:
                report["memory_stop"] = dict(floor_mb=floor / 2**20, available_mb=available / 2**20)
                proc.kill()
                return


def copy_level(source, destination):
    """Use a private copy of the same closed save, including terrain and mobs."""
    if not (source / "level.dat").is_file():
        raise ValueError(f"missing level.dat in {source}")

    def ignore(root, names):
        for name in names:
            path = Path(root) / name
            if path.is_symlink() or getattr(path, "is_junction", lambda: False)():
                raise ValueError(f"linked path in replay world: {name}")
        return {"session.lock"}

    shutil.copytree(source, destination, ignore=ignore)
    files = [[path.relative_to(destination).as_posix(), digest(path)]
             for path in sorted(destination.rglob("*")) if path.is_file()]
    return hashlib.sha256(json.dumps(files).encode()).hexdigest()


def save_base(args, ctl, proc, report):
    """Prepare both camera areas once. Generation can populate different
    background animals before the first tick, even with a fixed world seed."""
    count = bench.view_chunks(12)
    bench.wait_loaded(ctl, lambda p: True, 180, count)
    for z in (96, 28):
        ctl(f"tp 0.5 199 {z + .5}")
        bench.wait_loaded(ctl, lambda p: abs(p[2] - z - .5) < 1, 180, count)
    ctl("save-all", timeout=90)
    ctl("quit", timeout=30)
    if proc.wait(timeout=45):
        raise RuntimeError("failed to close the source world")
    report["base_sha256"] = copy_level(ctl.world, args.out / "base")
    report["completed"] = True


@contextmanager
def session(args, report, world="Load"):
    """One window with its own launcher home, save directory and control socket."""
    with tempfile.TemporaryDirectory(prefix="tnt-load-") as temp:
        root = Path(temp)
        if world and getattr(args, "base_world", None):
            report["base_sha256"] = copy_level(args.base_world, root / "saves" / world)
        sock = root / ("ctl" + bench.control_path().suffix)
        report["options"] = bench.write_options(root, 12)
        env = lab.game_env(HORIZON_HOME=root / "home", HORIZON_LAUNCHER_HOME=root / "launcher",
                           XDG_CONFIG_HOME=root / "config", XDG_DATA_HOME=root / "data",
                           HORIZON_TEST_LOOPBACK=1)
        if getattr(args, "clip", False) and world:
            if shutil.disk_usage(args.out).free < 12 * 2**30:
                raise RuntimeError("insufficient space for the live clip")
            env["HORIZON_TEST_FRAME_FILE"] = str(args.out / "live.rgb")
        env.pop("HORIZON_TEST_TNT_TRACE", None)
        if world and getattr(args, "trace_from", None) is not None:
            if args.detail != "audit" or args.trace_from < 1:
                raise ValueError("--trace-from requires an audit and a positive tick")
            report["trace_from"] = args.trace_from
            env["HORIZON_TEST_TNT_TRACE"] = str(args.trace_from)
        report["mix"] = getattr(args, "mix", False)
        if report["mix"]:
            # Never enable speakers on a regular binary. Only our instrumented
            # test driver consumes this marker after running the full mixer.
            with args.client.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as exe:
                if exe.find(b"HORIZON_TEST_SILENT_SINK") < 0:
                    raise RuntimeError("test output support missing from this binary")
            env.pop("HORIZON_NO_AUDIO", None)
            env["HORIZON_TEST_SILENT_SINK"] = "1"
            report["options"] = report["options"].replace("soundCategory_master:0.0", "soundCategory_master:1.0")
            if getattr(args, "showcase", False):
                # Only the isolated capture instance. Keep normal game
                # effects and the live mix, excluding background music.
                report["options"] += "\nsoundCategory_music:0.0\nsoundCategory_record:0.0\n"
            (root / "options.txt").write_text(report["options"])
        report["start_frozen"] = bool(world and getattr(args, "start_frozen", False))
        if report["start_frozen"]:
            # The state-digest build supports a frozen start *before* the
            # first world turn. All game rules and graphics remain unchanged.
            with args.client.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as exe:
                if exe.find(b"HORIZON_STATE_DIGEST_FREEZE") < 0:
                    raise RuntimeError("--start-frozen needs --features testing,horizon-client/state-digest")
            env["HORIZON_STATE_DIGEST_FREEZE"] = "1"
        # Timed TNT replays need the same contacts and block order as audits.
        # Keep timing the ordinary parallel mob path in the other plain scenes.
        if (args.detail == "audit" or getattr(args, "lock_seeds", False)
                or (report["start_frozen"] and args.scene in ("live", "burst", "chain"))):
            env["HORIZON_TEST_SEEDS"] = "1"
            report["repeat_unseeded_rng"] = True
        cmd = [str(args.client.resolve()), "--resources", str(args.resources.resolve()), "--game-dir", temp,
               "--control-socket", str(sock),
               "--no-pause", "--weather", "clear", "--time", "6000", "--render-distance", "12",
               "--offscreen", "--width", str(args.width), "--height", str(args.height)]
        # Keep the offline UUID and the source world's saved player identical
        # across launches. A generated name would create a different guest.
        cmd.extend(["--name", "LabHost" if world else "Observer"])
        if world:
            cmd.extend(["--world", world, "--creative", "--seed", "42"])
        with (args.out / "client.log").open("w", encoding="utf-8") as log:
            proc = subprocess.Popen(cmd, cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT)
            control = bench.Control(sock)
            sampler = bench.Sampler(proc.pid)
            sampler.start()
            watchdog = threading.Thread(target=guard, args=(proc, sampler.stop, report), daemon=True)
            watchdog.start()

            def ctl(line, timeout=30):
                if proc.poll() is not None:
                    # The loader retries transient socket and command errors.
                    # A dead process cannot answer even if the port reopens.
                    reason = exit_failure({**report, "exit": proc.returncode})
                    raise subprocess.SubprocessError(reason or f"game exited during {line}")
                return control(line, timeout=timeout)
            try:
                ctl.control = control
                ctl.world = root / "saves" / world if world else None
                yield ctl, proc, sampler
            except Exception as exc:
                report["error"] = str(exc)
                raise
            finally:
                report.update({k: v for k, v in sampler.summary([]).items() if k not in report})
                close_start = time.perf_counter()
                active_samples = len(sampler.samples)
                if proc.poll() is None:
                    try:
                        control("quit", timeout=max(5, min(args.timeout, 60)) if getattr(args, "side", 0) >= 64 else 5)
                        proc.wait(timeout=max(20, args.timeout) if getattr(args, "side", 0) >= 64 else 20)
                    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired):
                        if proc.poll() is None:
                            report["forced_stop"] = True
                            proc.kill()
                            proc.wait()
                stopped = time.perf_counter()
                report["shutdown_s"] = stopped - close_start
                if hasattr(ctl, "work_started"):
                    # Include queued work, checks, recovery and the terminal save.
                    report["through_exit_s"] = stopped - ctl.work_started
                sampler.stop.set()
                sampler.join(timeout=3)
                watchdog.join(timeout=3)
                # Preserve the gameplay peak separately. Saving a large live
                # crowd on exit may require more memory than ticking it did.
                closing = [rss for _, rss in sampler.samples[active_samples:]]
                report["shutdown_peak_mb"] = max(closing) / 2**20 if closing else None
                report["through_exit_peak_mb"] = sampler.summary([]).get("rss_peak_mb")
                report["exit"] = proc.returncode
                if report.get("lan") and report.get("flight") != "still":
                    # A server correction can be followed by a successful
                    # reunion and a matching crater. Check it independently.
                    with (args.out / "client.log").open(encoding="utf-8", errors="replace") as lines:
                        report["movement_corrections"] = sum(
                            "Observer moved too quickly!" in line for line in lines
                        )
                failure = exit_failure(report)
                if failure:
                    report["completed"] = False
                    report.setdefault("error", failure)
                write_json(args.out / "report.json", report)
            if failure:
                raise RuntimeError(failure)


def exit_failure(report):
    """Keep shutdown failures separate from the TNT still present at a motion checkpoint."""
    if stop := report.get("memory_stop"):
        return (f'memory guard stopped private world at {stop["available_mb"]:.0f} MiB free '
                f'(reserve {stop["floor_mb"]:.0f} MiB)')
    if report.get("forced_stop"):
        return "client did not exit cleanly before the shutdown deadline"
    if report["exit"] != 0:
        return f'client exited with status {report["exit"]}'
    if report.get("movement_corrections"):
        return f'observer movement corrections during flight: {report["movement_corrections"]}'
    return None


def connection(ctl):
    data = ctl("tnt-bench wire")["connections"]
    return next((entry for entry in data if entry["name"] == "Observer"), None)


def guest_controls(guest, shots):
    """Descend while the near player climbs. Record both poses on the same clock."""
    n = 0

    def handle(command, left):
        nonlocal n
        if command:
            guest(opposite(command), timeout=left)
            return None
        start = time.perf_counter()
        view = guest("tnt-bench view", timeout=left)
        view["reply_ms"] = (time.perf_counter() - start) * 1000
        if not view.get("pose"):
            raise RuntimeError("lost the observing player")
        n += 1
        if shots and n % 4 == 1 and n < 400:
            guest(f"screenshot {shots / f'frame-{n:04}.png'}")
        return view

    return handle


@contextmanager
def other_player(args, host, report):
    if not args.lan:
        yield None
        return
    from copy import copy
    bench.wait_loaded(host, lambda p: True, 180, bench.view_chunks(12))
    port = host("lan open 0 commands")["port"]
    if not port:
        raise RuntimeError("no LAN port")
    other = copy(args)
    other.out = args.out / "observer"
    other.out.mkdir()
    info = report["observer"] = {}
    with session(other, info, world=None) as (guest, _, sampler):
        bench.poll(lambda _, timeout: guest("screen", timeout), lambda s: s.get("screen") == "title", 180)
        guest(f"connect 127.0.0.1:{port} Observer")
        bench.poll(guest, lambda s: (s.get("server") or {}).get("joined") and s.get("player"), 120)
        host("command gamemode spectator Observer")
        z = -max(28, (args.side-1)//2 + 18)
        y = max(217, 200+args.side//2+12)
        host(f"command tp Observer 0.5 {y} {z+.5}")
        bench.wait_loaded(guest, lambda p: abs(p[2]-z-.5) < 2, 180, bench.view_chunks(12))
        guest("look-at 0 200 0")
        info.update(start=guest("tnt-bench view"), renderer=guest("status")["renderer"])
        yield guest, sampler
        guest("disconnect")
    host("lan close")


def delivery(args, ctl, report, folder, *, viewer=None):
    """Record the trailing time separately from the server observation window.

    A view taken at the last server tick can still be behind by entire packet
    batches. Only require a full live count in the stationary close replay,
    where the initial cube lies inside the ordinary tracking volume.
    """
    expected = None
    if not report["final_live"] and report["blasts"]:
        expected = 0
    elif (args.scene == "live" and args.mode == "sprint" and args.ticks <= 3
          and args.flight == "still" and args.view == "close"):
        expected = report["count"]
    start = time.perf_counter()
    initial = None
    samples = 0
    with (folder / "delivery.jsonl").open("w", encoding="utf-8") as output:
        while True:
            left = args.timeout - (time.perf_counter() - start)
            if left <= 0:
                raise TimeoutError("client did not catch up with the level")
            view = ctl("tnt-bench view", timeout=left)
            view["elapsed_s"] = time.perf_counter() - start
            output.write(json.dumps(view) + "\n")
            output.flush()
            if initial is None:
                initial = view
            samples += 1
            # Even a correct final count can precede several complete
            # turns in the transport. Wait for the last real-time freeze
            # and both local queues. Older probes cannot give a receipt.
            receipt = None
            if args.mode == "realtime" and "client_frozen" in view:
                owner = report if viewer is None else viewer
                if not view["client_frozen"]:
                    owner["saw_running"] = True
                if (not view["client_frozen"] or view["queued_events"] or view["client_backlog"]):
                    time.sleep(.05)
                    continue
                receipt = bool(owner.get("saw_running"))
            if expected is None or (view["tracked"] == expected and not view["expired_waiting"]):
                return dict(expected=expected, initial=initial, end=view, sample_count=samples,
                            freeze_receipt=receipt,
                            motion_receipt=receipt if report.get("motion_only") else None)
            time.sleep(.05)


def run(args):
    args.out = args.out.resolve()
    args.out.mkdir(parents=True)
    report = dict(scene=args.scene, side=args.side, count=args.side**3, mode=args.mode,
                  detail=args.detail, flight="fixed-spectator" if getattr(args, "fixed_spectator", False) else args.flight,
                  view=args.view, floor=args.floor,
                  shots=args.shots, lan=args.lan, seed=42, size=[args.width, args.height], offscreen=True,
                  binary=args.client.name, sha256=digest(args.client), completed=False)
    with session(args, report) as (ctl, proc, sampler):
        if args.save_base:
            report["scene"] = "prepare"
            save_base(args, ctl, proc, report)
            return
        with other_player(args, ctl, report) as other:
            stage(args, ctl, report)
            if args.showcase:
                muted = ("soundCategory_music", "soundCategory_record")
                levels = ctl("options-get " + " ".join(muted))["options"]
                if any(float(levels[k]["value"]) != 0.0 for k in muted):
                    raise RuntimeError("showcase requires music and jukebox levels at zero")
                report["showcase"] = True
                ctl("key f1 tap")
                aim = 200 if args.scene == "chain" else 200 - args.side // 2
                ctl(f"look-at 0 {aim} 0")
            handler = None
            if other:
                guest, guest_memory = other
                info = report["observer"]
                effects(guest, info, "start")
                info["wire_start"] = connection(ctl)
                guest("stats reset")
                handler = guest_controls(guest, args.out / "observer" if args.shots else None)
                ctl("stats reset")
            began = time.time()
            ctl.work_started = wall_start = time.perf_counter()
            rows = observe(args, ctl, report, proc, handler)
            ended = time.time()
            report.update(sampler.summary([(began, ended)]))
            summarize(args, rows, report)
            if other:
                raw = guest("stats raw")
                write_json(args.out / "observer/stats.json", raw)
                info.update(frame_ms=distribution(raw["frame_ms"]), **guest_memory.summary([(began, ended)]))
                info["end"] = guest("tnt-bench view")
                samples = json.loads((args.out / "samples.json").read_text())
                busy_frames(samples, rows, raw, info, other=True)
                if args.scene in ("burst", "live"):
                    info["fully_tracked"] = fully_tracked(samples, raw, report["count"], other=True)
            report["delivery"] = delivery(args, ctl, report, args.out)
            if other and (args.mode == "realtime" or report["delivery"]["expected"] == 0):
                info["delivery"] = delivery(args, guest, report, args.out / "observer", viewer=info)
            # Include any long frame finishing between the last server
            # sample and receipt of frame statistics. This is an upper
            # bound with observation overhead, never a pure server time.
            report["until_delivery_s"] = time.perf_counter() - wall_start
            if (getattr(args, "stop_after", None) and "start_id" in report["start"] and len(rows) < 80
                    and rows and all(row["moved"] == report["count"] for row in rows)):
                # A client can have made one ordinary prediction after
                # authoritative data. Show it separately from exact matches.
                command = f'tnt-bench fuses {report["start"]["start_id"]} {report["count"]} {len(rows)}'
                report["fuses"] = ctl(command, timeout=args.timeout)
                if other:
                    info["fuses"] = guest(command, args.timeout)
                for view in (report, info) if other else (report,):
                    fuses = view["fuses"]
                    if (report["view"] == "close" and args.scene == "live"
                            and fuses["tracked"] != report["count"]):
                        raise RuntimeError(f"incomplete close-range fuse census {fuses}")
                    if (fuses["duplicate"] or fuses["unexpected"] or fuses["expired_waiting"]
                            or fuses["tracked"] != view["delivery"]["end"]["tracked"]):
                        raise RuntimeError(f"settled fuse state diverged {fuses}")
            report["after"] = state(ctl, boxes(args.side, args.floor))
            report["loot_area"] = loot_area(args.side)
            sample_side = args.side if report["start"].get("loot_census") else None
            report["loot"] = inspect_loot(ctl, report["loot_area"], sample_side)
            affected = affected_sections(rows)
            if affected:
                write_json(args.out / "affected.json", affected)
                report["hit_sections"] = len(affected)
                report["terrain"] = state(ctl, affected)
            time.sleep(.6)
            report["client_after"] = state(ctl, boxes(args.side, args.floor), client=True)
            if affected:
                report["client_terrain"] = state(ctl, affected, client=True)
                if report["client_terrain"] != report["terrain"]:
                    report["terrain_recheck"] = differences(ctl, affected)
                    raise RuntimeError("client differs on blast-affected terrain")
            effects(ctl, report, "end")
            check_audience(report, rows)
            report["remaining"] = report["after"]["counts"].get("minecraft:tnt", 0)
            if args.shots:
                ctl(f"screenshot {args.out / 'after.png'}")
            if other:
                if "delivery" in info:
                    info["settled_view"] = info["delivery"]["end"]
                    if report["delivery"]["expected"] == 0 and info["settled_view"].get("progress_ids"):
                        raise RuntimeError("observer kept stale TNT completion records")
                info["after"] = state(guest, boxes(args.side, args.floor), client=True)
                if affected:
                    info["terrain"] = state(guest, affected, client=True)
                    if info["terrain"] != report["terrain"]:
                        info["terrain_recheck"] = differences(ctl, affected, guest)
                        raise RuntimeError("observer differs on blast-affected terrain")
                effects(guest, info, "end")
                check_audience(info, rows)
                info["wire_end"] = connection(ctl)
                if not info["wire_start"] or not info["wire_end"]:
                    raise RuntimeError("observer disconnected or missing traffic counters")
                info["traffic"] = {k: info["wire_end"][k]-info["wire_start"][k] for k in ("sent", "received")}
                if info["after"] != report["after"] or not info["end"]["pose"]:
                    raise RuntimeError("observer disagrees with level")
                if args.flight != "still":
                    report["meeting"] = meet([ctl, guest], 200-args.side//2, args.out/"meeting.jsonl",
                                             exchange=args.exchange)
                if args.shots:
                    guest(f"screenshot {args.out / 'observer/after.png'}")
            report["end_view"] = ctl("tnt-bench view", timeout=args.timeout)
            expected = report["delivery"]["expected"]
            if expected == 0 and report["end_view"].get("progress_ids"):
                raise RuntimeError("client kept stale TNT completion records")
            if expected is not None and (report["end_view"]["tracked"] != expected or report["end_view"]["expired_waiting"]):
                raise RuntimeError("final client entity count differs")
            report["through_recovery_s"] = time.perf_counter() - wall_start
            if getattr(args, "exchange", False):
                # Keep terrain, effects and delivery evidence even on a failed crossing.
                if not report.get("crossing") or max(report["exchange_errors"]) > 2:
                    raise RuntimeError("players did not exchange flight heights")
                if not report["crossed_during_effects"]:
                    raise RuntimeError("players crossed outside the explosion effects")
            if report["client_after"] != report["after"]:
                raise RuntimeError("displayed blocks do not match the level")
        if args.reload:
            then = time.perf_counter()
            ctl("save-all", timeout=90)
            report["save_s"] = time.perf_counter() - then
            ctl("disconnect")
            census = []
            report["saved_loot"] = saved_loot(ctl.world, report["loot_area"], census=census)
            write_json(args.out / "saved-overworld-stacks.json", stacks(census))
            report["saved_overworld_stacks"] = len(census)
            if report["saved_loot"] != report["loot"]:
                raise RuntimeError("saved stacks, positions or XP differ from final level")
            ctl("open Load")
            bench.wait_loaded(ctl, lambda p: True, 180, bench.view_chunks(12))
            report["reloaded"] = state(ctl, boxes(args.side, args.floor))
            if report["start_frozen"]:
                # The level cannot have taken a gravity, merge or pickup step.
                report["reloaded_loot"] = inspect_loot(ctl, report["loot_area"], sample_side)
                if report["reloaded_loot"] != report["saved_loot"]:
                    raise RuntimeError("reloaded stacks, positions or XP differ from saved data")
            if affected:
                report["saved_terrain"] = state(ctl, affected)
                if report["terrain"] != report["saved_terrain"]:
                    raise RuntimeError("blast-affected terrain changed on reload")
            if report["reloaded"] != report["after"]:
                raise RuntimeError("scene changed across save/reload")
        report["completed"] = not report.get("unfinished", False)
    if not report["completed"]:
        raise RuntimeError(f'{report["final_live"]} primed TNT still live after 40 inactive ticks')
    print(json.dumps({k: v for k, v in report.items() if k not in ("options", "renderer")}, indent=2))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--client", type=Path, required=True)
    p.add_argument("--resources", type=Path, default=Path(".local/horizon-client/26.4.1"))
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--scene", choices=("chain", "live", "burst"), default="chain")
    p.add_argument("--side", type=int, default=10)
    p.add_argument("--mode", choices=("sprint", "realtime"), default="sprint")
    p.add_argument("--detail", choices=("plain", "audit", "profile"), default="plain")
    p.add_argument("--trace-from", type=int, help="log up to 4096 audit events from this tick to client.log")
    p.add_argument("--flight", choices=("still", "creative", "spectator"), default="still")
    p.add_argument("--fixed-spectator", action="store_true",
                   help="stationary reference without Creative knockback")
    p.add_argument("--view", choices=("close", "wide"), default="close")
    p.add_argument("--during-blast", action="store_true",
                   help="start solo maneuvers on the first blast receipt and measure overlap")
    p.add_argument("--flight-loaded", action="store_true",
                   help="delay motion-only flight until this client tracks all live charges")
    p.add_argument("--start-frozen", action="store_true", help="start before tick one and synchronize TNT replay seeds (state-digest feature)")
    p.add_argument("--warmup", type=int, default=0, help="run this many empty ticks before placing TNT")
    copy = p.add_mutually_exclusive_group()
    copy.add_argument("--save-base", action="store_true", help="save a frozen world under OUT/base and exit")
    copy.add_argument("--base-world", type=Path, help="replay from a private copy of a prepared world")
    p.add_argument("--floor", action="store_true")
    p.add_argument("--reload", action="store_true")
    p.add_argument("--clip", action="store_true", help="sample up to 15 s of the live host view at 60 Hz")
    p.add_argument("--showcase", action="store_true",
                   help="take a clean solo clip with gentle steering and game sound effects")
    p.add_argument("--lan", action="store_true", help="second real game, loopback only")
    p.add_argument("--exchange", action="store_true",
                   help="LAN Spectators swap heights with held controls, then meet over the crater")
    p.add_argument("--shots", action="store_true")
    p.add_argument("--mix", action="store_true", help="full mixer with silent device output in testing builds")
    p.add_argument("--timeout", type=int, default=120)
    p.add_argument("--ticks", type=int)
    p.add_argument("--stop-after", type=int,
                   help="motion-only real-time trial, request freeze after N completed live TNT ticks")
    p.add_argument("--watch-effects", action="store_true",
                   help="sample particle creation separately from sound in an untimed functional test")
    p.add_argument("--width", type=int, default=1920)
    p.add_argument("--height", type=int, default=1080)
    args = p.parse_args()
    if (args.save_base or args.base_world) and not args.start_frozen:
        p.error("world preparation and replay require --start-frozen")
    if not 0 <= args.warmup <= 8192 or args.warmup and (not args.start_frozen or args.save_base):
        p.error("--warmup requires a frozen test run and at most 8192 empty ticks")
    if not 1 <= args.side <= 100:
        p.error("side must be in 1..100")
    if min(args.width, args.height, args.timeout) < 1 or args.ticks is not None and not 1 <= args.ticks <= 8192:
        p.error("invalid size, time limit or ticks")
    if args.clip and (args.shots or args.mode != "realtime" or args.width * args.height > 1920 * 1080):
        p.error("take the live clip in a separate real-time run up to 1080p")
    if args.showcase and (not args.clip or not args.mix or args.lan or args.flight == "still"):
        p.error("--showcase requires --clip --mix and solo Creative or Spectator flight")
    if args.during_blast and (args.lan or args.flight == "still" or not args.mix
                              or args.stop_after or args.clip):
        p.error("--during-blast needs solo realtime flight with --mix and no --clip or --stop-after")
    if args.exchange and (not args.lan or args.flight != "spectator" or args.stop_after):
        p.error("--exchange requires a complete LAN Spectator flight")
    if args.fixed_spectator and args.flight != "still":
        p.error("--fixed-spectator needs a stationary camera")
    if args.flight != "still" and args.mode != "realtime":
        p.error("flight requires realtime mode")
    if args.flight_loaded and (args.stop_after is None or args.flight == "still" or args.lan):
        p.error("--flight-loaded requires singleplayer --stop-after and a moving flight path")
    if args.stop_after is not None and (
        args.scene != "live" or args.mode != "realtime" or args.ticks is not None
        or args.clip or not 1 <= args.stop_after < 80
    ):
        p.error("--stop-after needs 1..79 live realtime ticks and no --clip or --ticks")
    if args.ticks is None:
        args.ticks = dict(chain=400, live=120, burst=40)[args.scene]
    run(args)


if __name__ == "__main__":
    main()
