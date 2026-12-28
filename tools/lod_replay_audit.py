#!/usr/bin/env python3
"""Compare externally recorded gameplay with LOD off, LOD on and pinned Java events.

    python3 tools/lod_replay_audit.py save CLOSED_WORLD
    python3 tools/lod_replay_audit.py check PROTECTED_PLAN.json CAPTURES

Use a separately reviewed plan with schema "lod-replay-1", reference_sha256
(SHA-256 of research-lock.json), workload_sha256 (inputs, initial world and
common settings), candidate_sha256, first_tick, ticks (at least two), framebuffer
[width,height], and two maps keyed by integrated, lan and dedicated. vanilla_sha256
pins each independently captured Java JSONL. lod pins each enabled route's
distance, effective_distance and source. Keep these pins external.

CAPTURES/<route>/<mode>/events.jsonl has a first line with schema, route, mode
(vanilla, off or on), unique run ID "run", reference_sha256 and workload_sha256.
Both Horizon modes also carry candidate_sha256 and their route's vanilla_sha256.
Following lines contain zero-based seq, tick, kind and sha256 of the exact
observation. Preserve order, encode numeric bits losslessly, and include all
inputs and logical messages (also in-process). A tick begins with "tick" and
includes at least one "visual". Cover tick, input, rng, collision, interaction,
light, chunk, network, save, reopen and visual. Each Horizon tick row additionally
carries "lod" with the five status.lod fields distance, effective_distance, source,
active_tiles and resident_quads. These settings are checked separately from the
shared simulation digest. Capture loaded gameplay, including active terrain.

Beside events.jsonl, visual-<seq>.rgba holds raw full-size RGBA8. save-<seq>/
holds a closed save. Use the save command to compute its byte-exact tree hash.
A later reopen event hashes the independently observed loaded state. No fields
or pixels are masked. Container or timestamp differences also remain visible.
This compares submitted evidence. It cannot establish recorder completeness,
execution of a particular binary, or equivalence outside those observations.
"""
import argparse
from collections import Counter
from contextlib import nullcontext
import hashlib
from itertools import zip_longest
import json
from pathlib import Path
import re
import sqlite3
import sys

if __package__:
    from . import world_lod_audit
    from .horizon_proof.workload import fields, file_hash, fingerprint, integer, local, name, parse, require
else:
    import world_lod_audit
    from horizon_proof.workload import fields, file_hash, fingerprint, integer, local, name, parse, require

ROOT = Path(__file__).resolve().parents[1]
ROUTES = ("integrated", "lan", "dedicated")
MODES = ("vanilla", "off", "on")
KINDS = set("tick input rng collision interaction light chunk network save reopen visual".split())
SCHEMA = "lod-replay-1"
OFF = dict(distance=0, effective_distance=0, source="none")
SOURCES = {"integrated": ("integrated",), "lan": ("integrated", "server", "server-terrain"),
           "dedicated": ("server", "server-terrain")}


def sha(value, where):
    require(type(value) is str and re.fullmatch("[0-9a-f]{64}", value) and len(set(value)) > 1
            and value != hashlib.sha256(b"").hexdigest(), f"invalid SHA-256 at {where}")


def snapshot(folder):
    """Hash every file in a frozen tree and check region allocation independently."""
    require(folder.is_dir() and not folder.is_symlink(), f"bad save {folder}")
    level = local(folder, "level.dat")
    require(level.is_file() and level.stat().st_size, f"missing level data in {folder}")
    tree = fingerprint(folder.parent, folder.name, directory=True)
    inventory = world_lod_audit.audit(folder)
    require(inventory["ok"], f"invalid Anvil regions in {folder} {inventory['errors']}")
    counts = ("generation_statuses", "status_errors", "full_chunks", "proto_chunks", "unknown_status_chunks")
    return dict(sha256=tree, chunks=inventory["structural"], anvil_sha256=inventory["manifest_sha256"],
                **{key: inventory[key] for key in counts})


def plan_data(raw):
    plan = parse(raw)
    fields(plan, "schema reference_sha256 workload_sha256 candidate_sha256 first_tick ticks framebuffer vanilla_sha256 lod")
    require(plan["schema"] == SCHEMA, "wrong replay schema")
    require(plan["reference_sha256"] == file_hash(ROOT / "research-lock.json"), "stale research-lock reference")
    fields(plan["vanilla_sha256"], " ".join(ROUTES))
    fields(plan["lod"], " ".join(ROUTES))
    for route, lod in plan["lod"].items():
        fields(lod, "distance effective_distance source")
        require(lod["source"] in SOURCES[route] and
                integer(lod["effective_distance"], 1) <= integer(lod["distance"], 1), f"bad LOD plan for {route}")
    pins = [plan["workload_sha256"], plan["candidate_sha256"], *plan["vanilla_sha256"].values()]
    for pin in pins:
        sha(pin, "plan")
    require(len(set(pins + [plan["reference_sha256"]])) == len(pins) + 1, "reused evidence digest")
    require(integer(plan["first_tick"]) + integer(plan["ticks"], 2) <= 2**64, "tick overflow")
    size = plan["framebuffer"]
    require(type(size) is list and len(size) == 2, "bad framebuffer")
    for dimension in size:
        integer(dimension, 1)
    return plan


def trace(root, route, mode, plan, runs, summaries, *, commitments=None):
    """Export verified digest rows with raw evidence, or inspect public commitments with root=None."""
    require(root is not None or commitments is not None, "missing evidence")
    folder = local(root, f"{route}/{mode}") if root is not None else None
    path = local(folder, "events.jsonl") if folder else f"{route}/{mode} commitments"
    require(folder is None or path.is_file(), f"bad trace {path}")
    checksum = hashlib.sha256()
    counts = Counter()
    start = plan["first_tick"]
    current = start - 1
    visual = False
    saved = None
    active_ticks = 0
    with path.open("rb") if folder else nullcontext(commitments) as stream:
        def row():
            line = stream.readline(65537)
            if folder is None:
                require(line, "truncated commitments")
                if line == b"\n":
                    return None
            if not line:
                if commitments is not None:
                    commitments.write(b"\n")
                return None
            require(len(line) <= 65536, f"oversized row in {path}")
            checksum.update(line)
            data = parse(line)
            require(type(data) is dict, f"expected JSON object in {path}")
            if commitments is not None:
                canonical = json.dumps(data, sort_keys=True, separators=(",", ":")).encode("ascii") + b"\n"
                require(line == canonical, "noncanonical commitment")
                if folder:
                    commitments.write(line)
            return data

        header = row()
        expected = {k: plan[k] for k in ("schema", "reference_sha256", "workload_sha256")}
        expected.update(route=route, mode=mode)
        if mode != "vanilla":
            expected.update(candidate_sha256=plan["candidate_sha256"], vanilla_sha256=plan["vanilla_sha256"][route])
        require(header and "run" in header, f"missing header in {path}")
        run = header.pop("run")
        name(run)
        if commitments is not None:
            sha(run, "public run token")
        require(run not in runs and header == expected, f"reused run or wrong replay pins in {path}")
        runs.add(run)
        seq = 0
        while (event := row()) is not None:
            where = f"{route}/{mode} event {seq}"
            if mode != "vanilla" and event.get("kind") == "tick":
                lod = event.pop("lod", None)
                fields(lod, "distance effective_distance source active_tiles resident_quads")
                tiles = integer(lod.pop("active_tiles"))
                quads = integer(lod.pop("resident_quads"))
                integer(lod["distance"])
                integer(lod["effective_distance"])
                expected_lod = OFF if mode == "off" else plan["lod"][route]
                require(lod == expected_lod and (mode == "on" or tiles == quads == 0), f"wrong LOD at {where}")
                active_ticks += int(tiles > 0 and quads > 0)
            fields(event, "seq tick kind sha256")
            require(integer(event["seq"]) == seq, f"sequence gap at {where}")
            tick = integer(event["tick"])
            kind = event["kind"]
            require(type(kind) is str and kind in KINDS, f"unknown kind at {where}")
            sha(event["sha256"], where)
            if kind == "tick":
                require(current < start or visual, f"missing visual at {where} tick {current}")
                current += 1
                tick_start = seq
                visual = False
            require(start <= current == tick < start + plan["ticks"], f"wrong tick {tick} at {where}")
            event["in_tick"] = seq - tick_start
            if kind == "save":
                require(saved is None, f"save never reopened before {where}")
                if folder:
                    evidence = snapshot(local(folder, f"save-{seq}"))
                    require(evidence["sha256"] == event["sha256"], f"save digest mismatch at {where}")
                saved = tick
            elif kind == "reopen":
                require(saved is not None and tick > saved, f"reopen without a prior save at {where}")
                saved = None
            elif kind == "visual":
                if folder:
                    pixels = local(folder, f"visual-{seq}.rgba")
                    w, h = plan["framebuffer"]
                    require(pixels.stat().st_size == w * h * 4 and file_hash(pixels) == event["sha256"],
                            f"missing pixels or visual digest mismatch at {where}")
                visual = True
            if commitments is not None and mode != "vanilla" and kind == "tick":
                event["status"] = dict(lod, active_tiles=tiles, resident_quads=quads)
            counts[kind] += 1
            seq += 1
            yield event
    require(current == start + plan["ticks"] - 1 and visual, f"truncated ticks or visual in {path}")
    require(saved is None, f"save never reopened in {path}")
    missing = sorted(KINDS - counts.keys())
    require(not missing, f"missing coverage {missing} in {path}")
    require(mode != "on" or active_ticks, f"no active LOD geometry in {path}")
    digest = checksum.hexdigest()
    if mode == "vanilla":
        require(digest == plan["vanilla_sha256"][route], f"unpinned vanilla trace {path}")
    summaries[mode] = dict(run=run, sha256=digest, events=seq, counts=dict(counts), active_ticks=active_ticks)


def audit(plan_path, captures):
    raw = plan_path.read_bytes()
    plan = plan_data(raw)
    root = captures.resolve(strict=True)
    runs = set()
    routes = {}
    mismatches = []
    for route in ROUTES:
        summary = routes[route] = {}
        streams = [trace(root, route, mode, plan, runs, summary) for mode in MODES]
        pairs = {(0, 1): None, (0, 2): None, (1, 2): None}
        for seq, rows in enumerate(zip_longest(*streams)):
            for (a, b), previous in pairs.items():
                if previous is None and rows[a] != rows[b]:
                    tick, offset = min((e["tick"], e["in_tick"]) for e in (rows[a], rows[b]) if e is not None)
                    pairs[a, b] = dict(route=route, tick=tick, in_tick=offset, seq=seq, left=MODES[a], right=MODES[b],
                                       expected=rows[a], observed=rows[b])
        mismatches.extend(item for item in pairs.values() if item is not None)
    mismatches.sort(key=lambda item: (item["tick"], item["in_tick"]))
    return dict(schema=SCHEMA, scope="submitted events and artifact bytes only",
                plan_sha256=hashlib.sha256(raw).hexdigest(), reference_sha256=plan["reference_sha256"],
                routes=routes, pairs_checked=len(ROUTES) * 3, matched=not mismatches,
                first_mismatch=mismatches[0] if mismatches else None, first_per_failed_pair=mismatches)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = cli.add_subparsers(dest="command", required=True)
    commands.add_parser("save").add_argument("world", type=Path)
    check = commands.add_parser("check")
    check.add_argument("plan", type=Path)
    check.add_argument("captures", type=Path)
    args = cli.parse_args(argv)
    try:
        report = snapshot(args.world.absolute()) if args.command == "save" else audit(args.plan, args.captures)
    except (ValueError, OSError, sqlite3.Error) as error:
        cli.error(str(error))
    print(json.dumps(report, sort_keys=True, indent=2))
    return 0 if report.get("matched", True) else 1


if __name__ == "__main__":
    sys.exit(main())
