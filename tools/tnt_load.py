#!/usr/bin/env python3
"""Replay TNT against a --features testing binary in a disposable, isolated world.

Example: python tools/tnt_load.py --client target/fast/horizon-client --scene chain --side 10
         --detail audit --out /tmp/chain-10
Counts are emitted by the integrated server. Frame metrics cover the complete
observation interval. Run audit, profile, flight and captures separately from
plain timings. A sprint advances a fixed number of game ticks and is not FPS.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path
import statistics
import subprocess
import tempfile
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


def state(ctl, boxes, client=False):
    """Include coordinates and block states, so equal totals alone cannot pass."""
    sha = hashlib.sha256()
    counts = {}
    for box in boxes:
        data = ctl(("blocks " if client else "simulation blocks ") + " ".join(map(str, box)), timeout=60)
        sha.update(json.dumps(data["blocks"], separators=(",", ":")).encode())
        for name, n in data["counts"].items():
            counts[name] = counts.get(name, 0) + n
    return dict(counts=counts, digest=sha.hexdigest())


def boxes(side, floor):
    yield from chain.slabs(side)
    edge = -(side // 2)
    extent = edge + side - 1
    yield (0, 200, extent + 1, 0, 200, extent + 1)
    if floor:
        yield (edge, 200 + edge - 3, edge, extent, 200 + edge - 1, extent)


def stage(args, ctl, report):
    side = args.side
    lo = -(side // 2)
    hi = lo + side - 1
    z = max(28, hi + 18) if args.view == "close" else 96
    chunks = bench.view_chunks(12)
    bench.wait_loaded(ctl, lambda p: True, 180, chunks)
    ctl(f"setblock 0 198 {z} obsidian")
    ctl(f"tp 0.5 199 {z + .5}")
    ctl("look-at 0 200 0")
    bench.wait_loaded(ctl, lambda p: abs(p[2] - z - .5) < 1, 180, chunks)
    if args.flight == "spectator":
        ctl("command gamemode spectator")
    elif args.flight == "creative":
        # Hold the player in creative flight, then use ordinary inputs.
        ctl(f"fly 0.5 201 {z + .5} 0.5 201 {z + .5} 0.25 0")
        ctl("look-at 0 200 0")
    status = ctl("status")
    report.update(renderer=status["renderer"], distance=status["render_distance"], viewpoint=z)
    if args.floor:
        ctl(f"fill {lo} {200 + lo - 3} {lo} {hi} {200 + lo - 1} {hi} stone", timeout=45)
    if args.scene == "chain":
        placed = sum(ctl("fill " + " ".join(map(str, box)) + " tnt", timeout=45)["count"]
                     for box in chain.slabs(side))
        if placed != side**3:
            raise RuntimeError(f"only placed {placed} of {side**3} TNT")
    time.sleep(1)
    ctl("command tick freeze")
    report["before"] = state(ctl, boxes(side, args.floor))
    if report["before"]["counts"].get("minecraft:tnt", 0) != (side**3 if args.scene == "chain" else 0):
        raise RuntimeError("incorrect initial TNT volume")
    suffix = " " + args.detail if args.detail != "plain" else ""
    report["start"] = ctl(f"tnt-bench start {args.scene} {side}{suffix}", timeout=30)
    if report["start"]["initial_live"] != (0 if args.scene == "chain" else side**3):
        raise RuntimeError("incorrect initial entity count")
    time.sleep(.6)
    if args.shots:
        ctl(f"screenshot {args.out / 'before.png'}", timeout=30)
    ctl("stats reset")
    if args.scene == "chain":
        ctl(f"setblock 0 200 {hi + 1} redstone_block")


def observe(args, ctl, report, proc):
    actions = [(0, "key d down"), (.65, "key space down"), (1, "turn 24 19"),
               (1.35, "key d up"), (1.4, "key a down"), (1.75, "key space up"),
               (2, "turn -45 -10"), (2.6, "key a up"), (2.7, "turn 21 0")]
    if args.flight == "still":
        actions.clear()
    rows, samples = [], []
    seen, peak, next_shot = 0, 0, 0
    start = time.monotonic()
    deadline = start + args.timeout
    ctl(f"command tick sprint {args.ticks}" if args.mode == "sprint" else "command tick unfreeze",
        timeout=args.timeout)
    with (args.out / "progress.jsonl").open("w", encoding="utf-8") as log:
        while True:
            now = time.monotonic()
            left = deadline - now
            if left < 0:
                raise TimeoutError(f"budget exceeded after {len(rows)} observed ticks")
            if proc.poll() is not None:
                raise RuntimeError(f"game exited with {proc.returncode}")
            while actions and actions[0][0] <= now - start:
                due, command = actions.pop(0)
                before = time.monotonic()
                ctl(command, timeout=left)
                report.setdefault("input", []).append(dict(command=command, due=due, sent=before-start,
                                                          reply_ms=(time.monotonic()-before)*1e3))
            before = time.monotonic()
            sample = ctl("tnt-bench read", timeout=left)
            sample.update(t=time.monotonic()-start, reply_ms=(time.monotonic()-before)*1e3)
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
            if args.mode == "realtime" and seen and len(rows) >= 20 and not actions:
                if all(not r["live"] and not r["blasts"] for r in rows[-20:]):
                    break
            time.sleep(.08 if args.flight != "still" else .2)
    report.update(observed_s=time.monotonic()-start, peak_live_end_tick=peak, input_samples=len(samples))
    raw = ctl("stats raw", timeout=30)
    write_json(args.out / "stats.json", raw)
    for key in ("frame_ms", "cpu_ms", "gpu_ms"):
        report[key] = distribution(raw.get(key, []))
    if not 0 < len(raw["frame_ms"]) < 1 << 20 or min(raw["frame_ms"]) <= 0:
        raise RuntimeError("empty, invalid or truncated frame series")
    report["rendered_fps"] = 1e3 / report["frame_ms"]["avg"]
    if args.mode == "realtime":
        ctl("command tick freeze")
        rows.extend(ctl("tnt-bench read")["rows"])
    elif len(rows) != args.ticks:
        raise RuntimeError(f"expected {args.ticks} ticks, observed {len(rows)}")
    write_json(args.out / "ticks.json", rows)
    write_json(args.out / "samples.json", samples)
    return rows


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
    if args.scene == "burst" and report["max_blasts"] != args.side ** 3:
        raise RuntimeError("the synchronized detonation did not complete in a single tick")
    if args.scene == "live" and window[0]["moved"] != args.side ** 3:
        raise RuntimeError("some initial fuses did not advance")
    if args.scene == "chain" and report["primed"] <= 1:
        raise RuntimeError("chain never propagated")
    if report["primed"] != report["blasts"] + report["final_live"]:
        raise RuntimeError("unexplained loss or extra priming")


def run(args):
    args.out = args.out.resolve()
    args.out.mkdir(parents=True)
    report = dict(scene=args.scene, side=args.side, count=args.side**3, mode=args.mode,
                  detail=args.detail, flight=args.flight, view=args.view, floor=args.floor,
                  shots=args.shots, seed=42, size=[args.width, args.height], offscreen=True,
                  binary=args.client.name, sha256=digest(args.client), completed=False)
    with tempfile.TemporaryDirectory(prefix="tnt-load-") as temp:
        root = Path(temp)
        sock = root / ("ctl" + bench.control_path().suffix)
        report["options"] = bench.write_options(root, 12)
        env = lab.game_env(HORIZON_HOME=root / "home", HORIZON_LAUNCHER_HOME=root / "launcher",
                           XDG_CONFIG_HOME=root / "config", XDG_DATA_HOME=root / "data",
                           HORIZON_TEST_LOOPBACK=1)
        cmd = [str(args.client.resolve()), "--resources", str(args.resources.resolve()), "--game-dir", temp,
               "--control-socket", str(sock), "--world", "Load", "--creative", "--seed", "42",
               "--no-pause", "--weather", "clear", "--time", "6000", "--render-distance", "12",
               "--offscreen", "--width", str(args.width), "--height", str(args.height)]
        with (args.out / "client.log").open("w", encoding="utf-8") as log:
            proc = subprocess.Popen(cmd, cwd=root, env=env, stdout=log, stderr=subprocess.STDOUT)
            control = bench.Control(sock)
            sampler = bench.Sampler(proc.pid)
            sampler.start()
            def ctl(line, timeout=30):
                if proc.poll() is not None:
                    raise RuntimeError(f"game exited {proc.returncode} during {line}")
                return control(line, timeout=timeout)
            try:
                stage(args, ctl, report)
                began = time.time()
                rows = observe(args, ctl, report, proc)
                ended = time.time()
                report.update(sampler.summary([(began, ended)]))
                summarize(args, rows, report)
                report["after"] = state(ctl, boxes(args.side, args.floor))
                time.sleep(.6)
                report["client_after"] = state(ctl, boxes(args.side, args.floor), client=True)
                report["remaining"] = report["after"]["counts"].get("minecraft:tnt", 0)
                if args.shots:
                    ctl(f"screenshot {args.out / 'after.png'}")
                if args.reload:
                    then = time.monotonic()
                    ctl("save-all", timeout=90)
                    report["save_s"] = time.monotonic() - then
                    ctl("disconnect")
                    ctl("open Load")
                    bench.wait_loaded(ctl, lambda p: True, 180, bench.view_chunks(12))
                    report["reloaded"] = state(ctl, boxes(args.side, args.floor))
                    if report["reloaded"] != report["after"]:
                        raise RuntimeError("scene changed across save/reload")
                report["completed"] = True
            except Exception as exc:
                report["error"] = str(exc)
                raise
            finally:
                sampler.stop.set()
                sampler.join(timeout=3)
                if proc.poll() is None:
                    try:
                        control("quit", timeout=5)
                        proc.wait(timeout=20)
                    except (OSError, ValueError, RuntimeError, subprocess.TimeoutExpired):
                        if proc.poll() is None:
                            proc.kill()
                            proc.wait()
                report["exit"] = proc.returncode
                write_json(args.out / "report.json", report)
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
    p.add_argument("--flight", choices=("still", "creative", "spectator"), default="still")
    p.add_argument("--view", choices=("close", "wide"), default="close")
    p.add_argument("--floor", action="store_true")
    p.add_argument("--reload", action="store_true")
    p.add_argument("--shots", action="store_true")
    p.add_argument("--timeout", type=int, default=120)
    p.add_argument("--ticks", type=int)
    p.add_argument("--width", type=int, default=1920)
    p.add_argument("--height", type=int, default=1080)
    args = p.parse_args()
    if not 1 <= args.side <= 100:
        p.error("side must be in 1..100")
    if args.flight != "still" and args.mode != "realtime":
        p.error("flight requires realtime mode")
    if args.ticks is None:
        args.ticks = dict(chain=400, live=120, burst=40)[args.scene]
    run(args)


if __name__ == "__main__":
    main()
