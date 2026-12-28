#!/usr/bin/env python3
"""Exercise gameplay alongside TNT with the same launcher and server trace as tnt_load.py.

Plain runs sprint a fixed number of ticks. Audits step one tick at a time, sampling
the level thread between steps. Never compare their wall times. Chunk flights
measure cold generation and a warm revisit separately. Each run owns one save.
"""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import time

if __package__:
    from . import stress_scenes as scenes, tnt_load as load
else:
    import stress_scenes as scenes
    import tnt_load as load

bench = load.bench
Y, Z = 195, -24


def items(*stacks):
    return "{Items:[" + ",".join(
        f'{{Slot:{slot}b,id:"minecraft:{name}",count:{n}}}' for slot, (name, n) in enumerate(stacks)) + "]}"


def sorter(x, y=Y, z=Z):
    """A 41+4 filter. Signal 3 unlocks the lower hopper. Signal 2 locks it."""
    blocks = [
        (0, -1, "obsidian"), (0, 0, "obsidian"), (0, 1, "obsidian"), (0, 2, "obsidian"),
        (0, 3, "obsidian"), (0, 4, "obsidian"), (1, 2, "obsidian"), (1, 4, "obsidian"),
        (1, 3, "repeater[facing=south]"), (1, 1, "redstone_wall_torch[facing=north]"),
        (2, -1, "barrel"), (2, 0, "hopper[facing=north]"),
        (2, 1, "obsidian"), (2, 2, "obsidian"), (2, 3, "obsidian"),
        (3, 0, "hopper[facing=north]" + items(("iron_ingot", 41), ("diorite", 1),
                                          ("granite", 1), ("andesite", 1), ("tuff", 1))),
        (3, 1, "comparator[facing=north]"), (3, 2, "redstone_wire"),
        (3, 3, "redstone_wire"), (2, 4, "redstone_wire"),
        (4, 0, "barrel" + items(("iron_ingot", 32), ("cobblestone", 16))),
    ]
    return [f"setblock {x} {y + dy} {z + dz} {state}" for dy, dz, state in blocks]


def machines(scene, n):
    commands = [f"fill -16 {Y} -18 16 {Y + 10} -17 obsidian"]
    if scene == "mixed":
        # A single wall does not stop a charge launched over or around it.
        # Put the protective shell outside the inspected volume. Its clear
        # sides and roof keep every moving block visible from the same camera.
        commands.insert(0, "fill -16 194 -37 17 206 -18 barrier outline")
    for i in range(n):
        commands.extend(sorter(-12 + 3 * i))
    if scene == "farms":
        commands += ["fill -14 195 -35 14 195 -27 obsidian", "fill -12 196 -33 12 196 -32 barrel",
                     "fill -12 197 -33 12 197 -32 hopper[facing=down]"]
        for i in range(32 * n):
            x = i % 25 - 11.5
            z = -32.5 + i // 25 % 2
            commands.append(f'summon item {x} 198.3 {z} {{Item:{{id:"minecraft:wheat",count:3}}}}')
            commands.append(f"summon experience_orb {x} 199 {z} {{Value:3s}}")
    else:
        commands += ["fill -14 195 -35 14 195 -27 obsidian"]
        for i in range(n):
            x = -12 + 3*i
            for dz, state in [(-34, "redstone_lamp"), (-33, "observer[facing=south]"),
                              (-32, "observer[facing=north]"), (-31, "sticky_piston[facing=south]"),
                              (-30, "stone")]:
                commands.append(f"setblock {x} 196 {dz} {state}")
    return commands, (-15, 195, -36, 15, 205, -19), (0.5, 204, -47.5, 24)


def physics(n):
    commands = ["fill -23 289 -14 23 289 20 stone", "fill -22 304 -7 22 304 -7 stone",
                f"fill -22 305 -7 22 {304+n} -7 sand", "fill -22 304 -7 22 304 -7 air"]
    for i in range(n):
        x = -18 + i * 4
        commands.extend([f"fill {x} 289 -4 {x} 289 10 redstone_block",
                         f"fill {x} 290 -4 {x} 290 10 powered_rail[shape=north_south]",
                         f"fill {x} 290 11 {x} 290 15 rail[shape=north_south]",
                         f"fill {x-2} 290 12 {x-1} 290 12 rail[shape=east_west]",
                         f"setblock {x+1} 290 12 redstone_block",
                         f"summon minecart {x+.5} 290.1 -3.5 {{Motion:[0.0d,0.0d,0.4d]}}",
                         f"summon cow {x+.5} 290 17.5 {{PersistenceRequired:1b}}"])
        for j in range(12):
            commands.append(f"summon arrow {x+.5} {291+.06*j} 12 {{Motion:[0.0d,0.0d,1.5d]}}")
    return commands, (-23, 289, -9, 23, 310, 19), (0.5, 297, -22.5, 14)


def fluids(n):
    commands = ["fill -16 287 -15 36 287 14 stone", "fill -16 288 -15 36 288 -15 stone",
                "fill -16 288 14 36 288 14 stone", "fill -16 288 -14 5 290 13 stone",
                "fill 6 288 -14 10 289 13 stone", "fill 11 288 -14 13 288 13 stone",
                "fill 20 288 -14 33 289 13 stone"]
    for i in range(n):
        z = -13 + 3*i
        commands += [f"setblock 12 289 {z} water", f"setblock 20 290 {z} lava",
                     f"setblock 4 291 {z} water", f"setblock 15 288 {z} cobbled_deepslate"]
    return commands, (-16, 287, -15, 36, 295, 14), (16.5, 301, -24.5, 25)


def crowds(n):
    commands = scenes.floor(0, -19) + scenes.mob_ai(0, -19)[:5 + n * 50]
    for i in range(n):
        x = 2*i - 10
        commands.extend([f"setblock {x} 290 14 composter",
                         f"summon villager {x+.5} 290 9.5 {{PersistenceRequired:1b}}",
                         f"summon husk {x+.5} 290 5.5 {{PersistenceRequired:1b}}"])
    return commands, (-24, 289, -17, 24, 304, 21), (0.5, 298, -19.5, 15)


def effects(n):
    commands = []
    for x in (-32, 0, 32):
        commands += scenes.floor(x, -19)
    commands += scenes.frames(0, -19)[:1 + 50*n] + scenes.signs(-34, -19)
    commands += scenes.chests(34, -19)
    commands += ["fill -48 289 -15 48 289 -15 sea_lantern", "fill -48 289 0 48 289 0 glowstone"]
    rocket = ('{LifeTime:18,FireworksItem:{id:"minecraft:firework_rocket",count:1,'
              'components:{"minecraft:fireworks":{explosions:[{shape:"large_ball",'
              'colors:[I;16711680,65280,255],has_trail:1b}]}}}}')
    for i in range(n * 8):
        commands.append(f"summon firework_rocket {i%45-22} 290 {-14+i//45} {rocket}")
    return commands, (-50, 289, -15, 50, 305, 3), (0.5, 299, -39.5, 7)


def inspect(ctl, area):
    return ctl("tnt-bench inspect " + " ".join(map(str, area)), timeout=90)


def compact(sample):
    rows = sample["entities"]
    return {
        "counts": sample["counts"], "signals": sample["signals"],
        "entities": dict(Counter(row["type"] for row in rows)),
        "paths": sum(bool(row.get("path")) for row in rows),
        "targets": sum(bool(row.get("target")) for row in rows),
        "professions": dict(Counter(row["profession"] for row in rows if row.get("profession"))),
        "ground_xp": sum(row.get("xp", 0) for row in rows),
        "ground_items": sum(row.get("stack", {}).get("count", 0) for row in rows),
        "stored": dict(sum((Counter({s["item"]: s["count"]}) for *_, slots in sample["inventory"]
                             for s in slots if s), Counter())),
        "output_iron": sum(s["count"] for _, y, z, slots in sample["inventory"] if y == Y+2 and z == Z-1
                           for s in slots if s and s["item"] == "minecraft:iron_ingot"),
        "held_iron": sum(s["count"] for _, y, z, slots in sample["inventory"] if y == Y+2 and z == Z
                         for s in slots if s and s["item"] == "minecraft:iron_ingot"),
        "block_digest": fingerprint(sample["blocks"]), "inventory_digest": fingerprint(sample["inventory"]),
    }


def fingerprint(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def tracked(ctl, scene):
    kinds = ("minecart", "arrow", "cow") if scene == "physics" else ("item_frame", "firework_rocket")
    counts = ctl("status")["server"]["entities"]
    return {k: counts.get("minecraft:" + k, 0) for k in kinds}


def check_sorters(layout, scale):
    """A stopped return hopper keeps one item when the filter locks again.
    Check each compartment separately, including spare slots and filler."""
    inventory = {(x, y, z): slots for x, y, z, slots in layout["inventory"]}
    blocks = {(x, y, z): state for x, y, z, state in layout["blocks"]}
    for i in range(scale):
        x = -12 + 3 * i
        for pos, stacks in [
            ((x, Y+2, Z-1), [(0, "iron_ingot", 31)]),
            ((x, Y+2, Z), [(0, "iron_ingot", 1)]),
            ((x, Y+3, Z), [(0, "iron_ingot", 41), (1, "diorite", 1), (2, "granite", 1),
                           (3, "andesite", 1), (4, "tuff", 1)]),
            ((x, Y+4, Z), [(1, "cobblestone", 16)]),
        ]:
            actual = [(slot, value["item"], value["count"])
                      for slot, value in enumerate(inventory.get(pos, [])) if value]
            if actual != [(slot, "minecraft:" + kind, count) for slot, kind, count in stacks]:
                raise RuntimeError(f"wrong sorter contents at {pos} ({actual})")
        hopper = blocks.get((x, Y+2, Z), "")
        if not hopper.startswith("minecraft:hopper[") or "enabled=false" not in hopper:
            raise RuntimeError(f"return hopper at x={x} did not lock")


def check_output(args, report, sample):
    before, after = report["before"], report["after"]
    if args.scene in ("farms", "redstone", "mixed"):
        if len(before["signals"]) != args.scale:
            raise RuntimeError("missing comparator")
        if before["stored"].get("minecraft:iron_ingot") != 73 * args.scale:
            raise RuntimeError("wrong filter or supply inventory")
        if after["stored"].get("minecraft:iron_ingot") != 73 * args.scale:
            raise RuntimeError("iron lost or duplicated")
        if args.ticks >= 320:
            check_sorters(sample, args.scale)
        if args.scene == "farms":
            wheat = after["stored"].get("minecraft:wheat", 0)
            expected = 96 * args.scale
            if before["ground_items"] != expected or not wheat or wheat + after["ground_items"] != expected:
                raise RuntimeError("missing farm production")
            if before["ground_xp"] != expected or after["ground_xp"] != expected:
                raise RuntimeError("incorrect farm XP total")
    elif args.scene == "physics":
        if after["counts"].get("minecraft:sand") != 45 * args.scale:
            raise RuntimeError("wrong landing count")
        if before["entities"].get("minecraft:minecart") != args.scale:
            raise RuntimeError("missing carts")
    elif args.scene == "mobs":
        if sum(before["entities"].values()) < 52 * args.scale:
            raise RuntimeError("incomplete spawn")
    elif args.scene == "fluids":
        if before["block_digest"] == after["block_digest"] or not after["counts"].get("minecraft:water"):
            raise RuntimeError("missing fluid updates")


def collection(ctl, args, report):
    """An isolated player pickup after the farm. A missed pickup must remain on
    the floor, not disappear into a hopper or be counted as a second drop."""
    area = (-2, 199, -66, 2, 203, -62)
    count = 16 * args.scale
    ctl("fill -2 199 -66 2 199 -62 obsidian")
    # A frozen world still ticks players. Stay outside pickup range while
    # creating and counting the stacks, then enter the collection area.
    ctl("tp 0.5 200 -47.5")
    bench.wait_loaded(ctl, lambda p: abs(p[2] + 47.5) < 1, 60, bench.view_chunks(12))

    def carried():
        return {"wheat": ctl("inventory")["counts"].get("minecraft:wheat", 0),
                "xp": ctl("state")["player"]["xp"]["total"]}

    before = carried()
    for _ in range(count):
        ctl('command summon item 0.5 200.2 -63.5 {PickupDelay:0s,Item:{id:"minecraft:wheat",count:2}}')
        ctl('command summon experience_orb 0.5 200.2 -63.5 {Value:3s}')
    raw = inspect(ctl, area)
    load.write_json(args.out / "pickup-before.json", raw)
    initial = report["pickup_setup"] = compact(raw)
    if (initial["ground_items"], initial["ground_xp"]) != (2*count, 3*count):
        raise RuntimeError(f"bad pickup setup ({initial['ground_items']} wheat, {initial['ground_xp']} XP)")
    ctl("tp 0.5 200 -63.5")
    bench.wait_loaded(ctl, lambda p: abs(p[2] + 63.5) < 1, 60, bench.view_chunks(12))
    ctl("tnt-bench start track 1")
    ticks = count * 2 + 40
    data = []
    start = time.monotonic()
    ctl(f"command tick sprint {ticks}", timeout=args.timeout)
    while len(data) < ticks:
        sample = ctl("tnt-bench read")
        if sample["overflow"] or time.monotonic() > start + args.timeout:
            raise RuntimeError("incomplete pickup interval")
        data.extend(sample["rows"])
        if len(data) < ticks:
            time.sleep(.03)
    if len(data) != ticks or any(r["index"] != i+1 for i,r in enumerate(data)):
        raise RuntimeError("pickup step mismatch")
    report["pickup_world_ms"] = load.distribution(row["world_ms"] for row in data)
    load.write_json(args.out / "pickup-ticks.json", data)
    final = compact(inspect(ctl, area))
    time.sleep(.6)
    after = carried()
    result = report["collection"] = {"ticks":ticks, "before":before, "after":after,
        "wheat_remaining":final["ground_items"], "xp_remaining":final["ground_xp"]}
    if (after["wheat"] - before["wheat"] != 2*count or after["xp"] - before["xp"] != 3*count
            or result["wheat_remaining"] or result["xp_remaining"]):
        raise RuntimeError("pickup balance changed or unfinished")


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
    # A command-created test world can start at tick zero, whereas the
    # comparison server is already running when it accepts its first freeze.
    # Advance the empty level only. Never skip a tick of the actual machine.
    ctl("tnt-bench start track 1")
    ctl(f"command tick sprint {args.warmup}")
    rows = []
    wait_ticks(ctl, rows, args.warmup, time.monotonic() + args.timeout)
    if any(row["game_time"] != i + 1 for i, row in enumerate(rows)):
        raise RuntimeError("the warmup did not start at game time zero")
    report["warmup_ticks"] = len(rows)
    load.write_json(args.out / "warmup.json", rows)


def watch(args, ctl, area, report):
    """Lightweight trace in sprints. Sample full machine states only between steps in audits."""
    rows = []
    steps = args.detail == "audit"
    deadline = time.monotonic() + args.timeout
    markers = []
    with (args.out / "steps.jsonl").open("w", encoding="utf-8") as log:
        for goal in range(1, args.ticks + 1) if steps else [args.ticks]:
            ctl("command tick step 1" if steps else f"command tick sprint {goal}", timeout=args.timeout)
            wait_ticks(ctl, rows, goal, deadline, steps)
            if steps:
                state = inspect(ctl, area)
                item = compact(state)
                markers.append([item["block_digest"], item["inventory_digest"], item["signals"]])
                log.write(json.dumps({"tick": goal, "sample": item, "entities": state["entities"]}) + "\n")
                if args.shots and goal in (5, 15, 20, 25, 35, 50, 100, 150, 200, 250):
                    ctl(f"screenshot {args.out / f'step-{goal:04}.png'}")
    if markers:
        report["machine_trace"] = fingerprint(markers)
    if any(r["index"] != i+1 or r["game_time"] != rows[0]["game_time"] + i for i, r in enumerate(rows)):
        raise RuntimeError("missing game tick")
    load.write_json(args.out / "ticks.json", rows)
    report["world_ms"] = load.distribution(r["world_ms"] for r in rows)
    report["network_ms"] = load.distribution(r["network_ms"] for r in rows)
    report["total_world_ms"] = sum(r["world_ms"] for r in rows)
    report["total_network_ms"] = sum(r["network_ms"] for r in rows)
    if not steps:
        report["server_intervals_ms"] = load.distribution(
            b["end_ms"] - a["end_ms"] for a, b in zip(rows, rows[1:]))
    if args.scene == "mixed":
        report["tnt"] = {}
        load.summarize(argparse.Namespace(scene="chain", mode="sprint", detail=args.detail, side=10), rows, report["tnt"])
        if args.ticks >= 320 and (report["tnt"]["blasts"] != 1000 or report["tnt"]["final_live"]):
            raise RuntimeError("incomplete mixed-scene detonation")


def setup(ctl, args, report):
    if args.scene in ("farms", "redstone", "mixed"):
        commands, area, view = machines(args.scene, args.scale)
    else:
        commands, area, view = {"physics": physics, "mobs": crowds, "fluids": fluids,
                                "effects": effects}[args.scene](args.scale)
    x, y, z, pitch = view
    if args.view == "wide":
        z -= 32
        y += 14
    ctl(f"fly {x} {y} {z} {x} {y} {z} 0.1 {pitch}")
    ctl(f"look 0 {pitch}")
    bench.wait_loaded(ctl, lambda p: abs(p[2]-z) < 1, 180, bench.view_chunks(12))
    ctl("command tick freeze")
    load.synchronize(ctl, report)
    report["command_hash"] = fingerprint(commands)
    with (args.out / "commands.jsonl").open("w", encoding="utf-8") as log:
        for command in commands:
            reply = ctl("command " + command)
            log.write(json.dumps([command, reply.get("chat", [])[-1:]]) + "\n")
    if args.scene == "mixed":
        if ctl("fill -5 195 -5 4 204 4 tnt")["count"] != 1000:
            raise RuntimeError("incomplete TNT volume")
    sample = inspect(ctl, area)
    load.write_json(args.out / "before.json", sample)
    report["before"] = compact(sample)
    report["start"] = ctl("tnt-bench start " + ("chain 10" if args.scene == "mixed" else "track 1")
                          + (" audit" if args.detail == "audit" else ""))
    time.sleep(.75)
    if args.shots:
        ctl(f"screenshot {args.out / 'before.png'}")
    if args.scene in ("physics", "effects"):
        # Include actual client tracking in addition to the setup commands.
        # A successful command by itself does not prove the scene was visible.
        report["tracked_before"] = tracked(ctl, args.scene)
    if args.scene == "mixed":
        ctl("setblock 0 200 5 redstone_block")
    return area


def coverage(ctl, z):
    """Inspect every chunk centre in an eleven-chunk disc, plus the final
    draw queue. The light probe returns a dot only at missing columns."""
    width = 2*11*16+1
    samples = {}
    for row in range(-11, 12, 5):
        last = min(row+4, 11)
        plane = ctl(f"light -176 137 {z+16*row} 176 137 {z+16*last}")
        for dz in range(row, last+1):
            for dx in range(-11, 12):
                if dx*dx+dz*dz <= 11**2:
                    i = (dz-row)*16*width + (dx+11)*16
                    samples[f"{dx},{dz}"] = plane["sky"][i] + plane["block"][i]
    if any("." in value for value in samples.values()):
        raise RuntimeError("missing chunks in settled view")
    status = ctl("status")
    renderer = status["renderer"]
    return dict(checked=len(samples), light=fingerprint(samples), chunks=status["chunks"],
                pending=status["pending_chunks"], dirty_light=status["dirty_light"],
                resident=renderer.get("resident_sections"), drawn=renderer.get("drawn_sections"))


def check_edits(ctl):
    # This entity has its own list. The generic nearby mobs/items/orbs
    # query does not include armor stands.
    answer = ctl("command execute if entity @e[type=minecraft:armor_stand,x=0,y=201,z=0,distance=..3]")
    if "test passed" not in json.dumps(answer).lower():
        raise RuntimeError(f"missing saved armor stand ({answer})")
    light = ctl("light -15 200 -15 15 201 15")
    if "." in light["sky"] or light["block"][:961] != "f" * 961 or light["block"][961:] != "e" * 961:
        raise RuntimeError("glowstone light did not settle")
    return dict(stands=answer["chat"], light=fingerprint(light))


def flight(ctl, args, report, sampler):
    """Same start, route, duration, distance and options on the two visits."""
    ctl("fill -15 200 -15 15 200 15 glowstone")
    ctl("command summon armor_stand 0.5 201 0.5 {ShowArms:1b}")
    area = (-15, 200, -15, 15, 201, 15)
    initial = load.state(ctl, [area])
    if initial["counts"].get("minecraft:glowstone") != 961:
        raise RuntimeError("missing edits")
    bench.wait_loaded(ctl, lambda p: True, 180, bench.view_chunks(12))
    report["initial_edits"] = check_edits(ctl)
    route = f"0.5 137 0.5 0.5 137 {64 * args.scale + .5} {args.seconds} 26 raw"
    report["route"] = route
    for visit in ("cold", "warm"):
        ctl("fly 0.5 137 0.5 0.5 137 0.5 0.1 26")
        bench.wait_loaded(ctl, lambda p: abs(p[2]-.5) < 2, 180, bench.view_chunks(12))
        begin = time.time()
        raw = ctl("fly " + route, timeout=args.timeout)
        end = time.time()
        load.write_json(args.out / (visit + ".json"), raw)
        stats = {key: load.distribution(raw[key]) for key in ("frame_ms", "cpu_ms", "gpu_ms") if raw.get(key)}
        stats.update(sampler.summary([(begin, end)]))
        stats["elapsed_s"] = end - begin
        status = ctl("status")
        stats["endpoint"] = {k: status.get(k) for k in ("chunks", "pending_chunks", "meshed_sections",
                                                         "streaming", "generated_chunks", "dirty_light")}
        stats["endpoint"]["position"] = status["player"]["position"]
        if args.shots:
            ctl(f"screenshot {args.out / (visit + '.png')}")
        ready = bench.wait_loaded(ctl, lambda p: abs(p[2]-64*args.scale-.5) < 2, 180, bench.view_chunks(12))
        stats["settle_s"] = max(0, ready - end)
        stats["coverage"] = coverage(ctl, 64*args.scale)
        since = time.monotonic()
        ctl("save-all", timeout=90)
        stats["save_s"] = time.monotonic() - since
        report[visit] = stats
        ctl("disconnect")
        ctl("open Load", timeout=90)
        bench.wait_loaded(ctl, lambda p: True, 180, bench.view_chunks(12))
    ctl("fly 0.5 202 0.5 0.5 202 0.5 0.1 26")
    bench.wait_loaded(ctl, lambda p: abs(p[2]-.5) < 2, 180, bench.view_chunks(12))
    if initial != load.state(ctl, [area]):
        raise RuntimeError("block mismatch after save")
    report["saved_blocks"] = initial
    report["reloaded_edits"] = check_edits(ctl)
    if report["reloaded_edits"] != report["initial_edits"]:
        raise RuntimeError("saved light or armor stand differs")
    if report["cold"]["coverage"]["light"] != report["warm"]["coverage"]["light"]:
        raise RuntimeError("settled terrain differs between visits")


def run(args):
    args.out = args.out.resolve()
    args.out.mkdir(parents=True)
    report = dict(scene=args.scene, scale=args.scale, ticks=args.ticks, detail=args.detail, view=args.view,
                  seed=42, size=[args.width, args.height], shots=args.shots, binary=args.client.name,
                  sha256=load.digest(args.client), completed=False)
    with load.session(args, report) as (ctl, _, sampler):
        bench.wait_loaded(ctl, lambda p: True, 180, bench.view_chunks(12))
        report["renderer"] = ctl("status")["renderer"]
        load.effects(ctl, report, "start")
        if args.scene == "chunks":
            ctl.work_started = time.perf_counter()
            flight(ctl, args, report, sampler)
        else:
            if args.warmup:
                warmup(ctl, args, report)
            area = setup(ctl, args, report)
            ctl("stats reset")
            ctl.work_started = time.perf_counter()
            begin = time.time()
            watch(args, ctl, area, report)
            end = time.time()
            report.update(elapsed_s=end - begin, **sampler.summary([(begin, end)]))
            raw = ctl("stats raw")
            load.write_json(args.out / "stats.json", raw)
            report["frame_ms"] = load.distribution(raw["frame_ms"])
            sample = inspect(ctl, area)
            load.write_json(args.out / "after.json", sample)
            report["after"] = compact(sample)
            if args.scene in ("physics", "effects"):
                report["tracked_after"] = tracked(ctl, args.scene)
            if args.scene == "physics":
                # The wall starts above y=304. Every column should finish on
                # the platform, in the same footprint and with no gaps.
                expected = {(x, y, -7) for x in range(-22, 23) for y in range(290, 290 + args.scale)}
                landed = {(x, y, z) for x, y, z, state in sample["blocks"]
                          if state.split("[")[0] == "minecraft:sand"}
                report["landed"] = len(landed & expected)
                if args.ticks >= 320 and landed != expected:
                    raise RuntimeError("sand did not land on its original footprint")
            if args.shots:
                ctl(f"screenshot {args.out / 'after.png'}")
            check_output(args, report, sample)
            if args.scene == "farms":
                collection(ctl, args, report)
        load.effects(ctl, report, "end")
        report["completed"] = True
    print(json.dumps(report, indent=2))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--client", type=Path, required=True)
    p.add_argument("--resources", type=Path, default=Path(".local/horizon-client/26.4.1"))
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--scene", required=True, choices=("mobs", "physics", "fluids", "effects", "chunks",
                                                       "redstone", "farms", "mixed"))
    p.add_argument("--scale", type=int, default=10, choices=range(1, 11))
    p.add_argument("--ticks", type=int, default=320)
    p.add_argument("--seconds", type=float, default=10)
    p.add_argument("--view", choices=("close", "wide"), default="close")
    p.add_argument("--detail", choices=("plain", "audit"), default="plain")
    p.add_argument("--base-world", type=Path, help="private copy of a prepared world")
    p.add_argument("--start-frozen", action="store_true", help="stage before the first world tick (state-digest feature)")
    p.add_argument("--lock-seeds", action="store_true",
                   help="synchronize test randoms for matched replays (serial mob tick path)")
    p.add_argument("--warmup", type=int, default=0, help="empty ticks before staging, to match a frozen reference clock")
    p.add_argument("--shots", action="store_true")
    p.add_argument("--mix", action="store_true", help="full mixer with silent device output in testing builds")
    p.add_argument("--timeout", type=float, default=180)
    p.add_argument("--width", type=int, default=1920)
    p.add_argument("--height", type=int, default=1080)
    args = p.parse_args()
    if args.base_world and (not args.start_frozen or args.scene == "chunks"):
        p.error("world replay requires --start-frozen and a fixed scene")
    if args.lock_seeds and not args.start_frozen:
        p.error("--lock-seeds needs --start-frozen and state-digest support")
    if args.warmup and (not args.start_frozen or not 1 <= args.warmup <= 8192):
        p.error("--warmup requires --start-frozen and at most 8192 empty ticks")
    if args.start_frozen and args.scene == "chunks":
        p.error("flight coverage must run on an unfrozen level")
    if not 1 <= args.ticks <= 8192 or min(args.width, args.height, args.timeout, args.seconds) <= 0:
        p.error("invalid size, ticks or time limit")
    run(args)


if __name__ == "__main__":
    main()
