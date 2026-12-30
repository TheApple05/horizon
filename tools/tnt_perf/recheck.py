"""Recount the recorded server ticks and the client's receipt without the launch harness."""
import argparse
from collections import Counter
from hashlib import sha256
from pathlib import Path
import json
import sys


def check(ok, msg):
    if not ok:
        raise ValueError(msg)


def terrain_check(folder, report, read):
    if "terrain" not in report:
        return "no hit sections"
    if report["terrain"] == report["client_terrain"]:
        return "exact"
    check(not report.get("terrain_errors") and report.get("completed"), "unresolved terrain")
    empty = sha256(b"[]").hexdigest()
    affected = {tuple(box) for box in read("affected.json")}
    check(len(affected) == report["hit_sections"], "missing hit sections")
    outer = {tuple(box):(x, y) for box, x, y in report.get("outer_sections", [])}
    inside = {tuple(box) for box in report.get("mismatch_sections", [])}
    check(outer.keys() <= affected and inside <= affected and not inside & outer.keys(), "section accounting")
    distinct = set()
    for group in report.get("outer_checks", []):
        for i, box in enumerate(group["sections"]):
            k = tuple(box)
            check(k in outer and k not in distinct, "unknown out-of-range section")
            distinct.add(k)
            before, old = outer[k]
            check(before == old or old == empty, "different visible section")
            if "server" in group:
                current = group["server"][i]
                check(current == group["client"][i], "returned view differs")
                check(before == empty or before == current, "section changed while frozen")
            elif len(group["sections"]) == 1:
                check(before == empty or before == group["terrain"]["digest"], "revisited terrain changed")
    check(distinct == set(outer), "missing return to section")
    if (folder/"sections.json").is_file():
        logs = read("sections.json")
        check(len(logs) == len(affected) and {tuple(l['box']) for l in logs} == affected, "incomplete per-section data")
        for row in logs:
            key = tuple(row["box"])
            if key in outer:
                check((row["server"],row["client"]) == outer[key], "outer section hash changed")
            else:
                check((row["server"] != row["client"]) == (key in inside), "unaccounted difference")
    entries = report["terrain_recheck"]
    check(entries["count"] == len(entries["first"]), "truncated block differences")
    touched = set()
    for pos, a, b in entries["first"]:
        lo = tuple(x//16*16 for x in pos)
        touched.add(lo + tuple(x+15 for x in lo))
        import re
        check(all(re.fullmatch(r"minecraft:sugar_cane\[age=([0-9]|1[0-5])\]", s) for s in (a,b)), "unexplained block change")
        check([pos,a] in report["quiet_cells_saved"], "wrong age on disk")
        check(any(q == pos and state for q,state in report["reloaded_quiet_cells"]), "no age reload proof")
    check(touched == inside and (inside or outer), "different sections after recovery")
    return "outer return or server-only age checked" + ("" if (folder/"sections.json").is_file() else " (launch log only)")


def visits_check(report, read, ticks, live):
    def snapshot(file):
        rows = read(file)
        uuids = {tuple(t["uuid"]): t["fuse"] for t in rows}
        check(len(uuids) == len(rows) and all(u > 0 for u in uuids.values()), "reused or expired identity saved")
        return uuids

    for item in report.get("closed_snapshots",[]):
        key = item["label"]
        held = snapshot(key+"-held.json")
        closed = snapshot(key+"-closed.json")
        check(held.items() <= closed.items() and len(held) == item["held"], "held identities changed")
        check(len(closed) == item["terminal"] == item["expected"] and item["reopened"], "failed durable snapshot")
    current = snapshot("saved-tnt.json")
    check(len(current) == live == report["saved_count"], "incorrect number of live charges")
    time = ticks[-1]["game_time"]
    counts = Counter()
    for i, turn in enumerate(report["visits"], 1):
        extra = read(f"resume-{i}-ticks.json")
        check(extra and turn["before"] == len(current), "missing restart point")
        for row in extra:
            time += 1
            check(row["game_time"] == time and not row["primed"], "return skipped a turn or added TNT")
            check(all(row[k] == row["audit"]["distinct_"+k] for k in ("blasts","moved")), "duplicate visit event")
            counts.update(blasts=row["blasts"], moved=row["moved"], contacts=row["audit"]["contacts"],
                          hits=row["block_hits"], pre_hook_drop_items=row["audit"]["drop_items"])
        blasts = sum(row["blasts"] for row in extra)
        a = turn["audience"]
        expected = sum(row["audit"]["audience"].get(a["viewer"], 0) for row in extra)
        check(a["in_range"] == a["emitters"] == a["sounds"] == expected, "wrong audience on return")
        check(blasts == turn["blasts"] > 0 and extra[-1]["live"] == turn["loaded_at_end"], "incorrect visit count")
        remaining = snapshot(f"saved-{i}-tnt.json")
        movement = sum(row["moved"] for row in extra)
        check(sum(current.values()) - sum(remaining.values()) == movement, "return lost or added fuse ticks")
        check(len(remaining) == turn["all_saved"] == turn["unique"] == len(current)-blasts, "missing saved charge")
        check(all(uid in current and current[uid]>=f for uid, f in remaining.items()), "new identity or larger fuse")
        current = remaining
    check(not current and counts["blasts"] == live and not report["remaining_on_disk"], "unfinished fuses")
    check(counts["blasts"] + report["blasts"] == report["blasts_with_returns"] == report["primed"], "wrong total")
    return dict(visits=len(report["visits"]), totals=dict(counts), all_blasts=report["blasts_with_returns"])


def no_pending(view):
    check(view["tracked"] == view["expired_waiting"] == 0, "pending client entities")
    # The reference predates the retained flash list. It supplies the
    # ordinary discard counter only. Do not manufacture a flash reading.
    if "terminal_poses" in view or "holding" in view or "cached_poses" in view:
        check(view["terminal_poses"] == 0, "pending terminal poses")


def verify(folder):
    def read(name):
        return json.loads((folder / name).read_bytes())

    report = read("report.json")
    ticks = read("ticks.json")
    size = report["side"] ** 3
    scene = report["scene"]
    check(report["completed"] and report["exit"] == 0, "incomplete process")
    check(report["start"]["audit"] and ticks, "no audited ticks")
    joined = report["before"]["counts"].get("minecraft:tnt", 0)
    initial = report["start"]["initial_live"]
    check((joined, initial) == ((size, 0) if scene == "chain" else (0, size)), "wrong starting population")
    counts = Counter()
    live = 0
    first, last = None, None
    for i, row in enumerate(ticks, 1):
        check(row["index"] == i, f"missing turn {i}")
        audit = row["audit"]
        for key in ("moved", "blasts"):
            check(row[key] == audit["distinct_" + key], f"repeated {key} on turn {i}")
        if row["blasts"]:
            first = first or i
            last = i
        live += row["primed"] - row["blasts"]
        check(live == row["live"], f"unexplained count change on turn {i}")
        counts.update(primed=row["primed"], blasts=row["blasts"], moved=row["moved"],
                      contacts=audit["contacts"], hits=row["block_hits"],
                      pre_hook_drop_items=audit["drop_items"])
    for key in ("primed", "blasts", "contacts", "hits", "pre_hook_drop_items"):
        check(counts[key] == report[key], f"{key} summary disagrees with server turns")
    check(live == report["final_live"] and report["remaining"] + live + counts["blasts"] == size, "incomplete census")
    check(not report["end_view"]["overflow"], "truncated client history")
    if scene == "burst":
        check(first == last == 20 and counts["blasts"] == size, "fuses were not simultaneous")
        check(all(r["moved"] == size for r in ticks[:20]), "missing initial movement")
    if scene == "live":
        check(ticks[0]["moved"] == size and not ticks[0]["blasts"], "no full live turn before first blast")
    final_view = report["end_view"]
    if not live and not report["remaining"]:
        no_pending(final_view)
    terrain = terrain_check(folder, report, read)
    resumed = visits_check(report, read, ticks, live) if "visits" in report else None
    # One unit of fuse burns per entity movement, including the blast tick.
    # A closed fixture can be checked against its constructor without relying
    # on entity ids surviving a save, a restart or a return to a chunk.
    fuse_ticks = None
    if scene in ("live", "burst") and (not live or resumed is not None):
        fuse_ticks = size * 20
        if scene == "live":
            full, tail = divmod(size, 20)
            fuse_ticks = size * 80 + full * sum(range(20)) + sum(range(tail))
        used = counts["moved"] + (resumed["totals"].get("moved", 0) if resumed else 0)
        check(used == fuse_ticks, f"expected {fuse_ticks} movement ticks, found {used}")
    if report.get("motion_only"):
        check(all(row["moved"] == size and not row["blasts"] for row in ticks), "motion census changed")
    if "through_exit_s" in report:
        check(0 <= report.get("until_delivery_s",0) <= report["through_recovery_s"] <= report["through_exit_s"],
              "delivery, verification and exit clocks disagree")
    views = [report]
    if report.get("lan"):
        other = report["observer"]
        check(other.get("exit") == 0 and not report.get("movement_corrections"), "guest exit or correction")
        check(other["after"] == report["after"] and other.get("terrain") == report.get("terrain"), "different guest terrain")
        views.append(other)
    receipts = []
    for view in views:
        delivery = view.get("delivery", {})
        end = delivery.get("end", {})
        if "freeze_receipt" in delivery and report["mode"] == "realtime":
            check(delivery["freeze_receipt"] and end["client_frozen"]
                  and not end["queued_events"] and not end["client_backlog"], "unfinished turn delivery")
        if end and not live and not report["remaining"]:
            no_pending(end)
        if "fuses" in view:
            f = view["fuses"]
            check(not (f["unexpected"] or f["duplicate"] or f["expired_waiting"] or f["first_mismatch"]),
                  "invalid fuse state")
            check(f["tracked"] == f["matches"] + f["one_ahead"] == end["tracked"] <= size, "fuse total")
            if report.get("view") == "close":
                check(f["tracked"] == size, "missing close-range charge")
        if "audience" in view:
            a = view["audience"]
            expected = sum(row["audit"]["audience"].get(a["viewer"], 0) for row in ticks)
            heard = view["effects_end"]["heard"].get("minecraft:entity.generic.explode", 0)
            emitters = view["effects_end"]["particles"].get("explosion_emitter", 0)
            check(expected == a["in_range"] == a["emitters"] == a["sounds"] == heard == emitters, "blast event count changed")
        receipts.append(dict(frozen=delivery.get("freeze_receipt"), fuses=view.get("fuses"), audience=view.get("audience")))
    result = dict(folder=folder.name, scene=scene, initial=size, ticks=len(ticks), fuse_ticks=fuse_ticks, terrain=terrain, resumed=resumed, **counts,
                  first_blast_tick=first, last_blast_tick=last, live=live, blocks_left=report["remaining"],
                  expired_waiting=final_view["expired_waiting"], terminal_poses=final_view.get("terminal_poses"),
                  slowest_tick_ms=max(r["world_ms"] for r in ticks),
                  through_recovery_s=report["through_recovery_s"], events=report.get("audience"), receipts=receipts,
                  through_exit_s=report.get("through_exit_s"),
                  sha256={n: sha256((folder / n).read_bytes()).hexdigest() for n in ("report.json", "ticks.json")})
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runs", type=Path, nargs="+")
    args = parser.parse_args()
    ok = True
    for path in args.runs:
        try:
            print(json.dumps(verify(path)))
        except (OSError, KeyError, ValueError, TypeError) as error:
            print(f"{path.name} failed with {error}", file=sys.stderr)
            ok = False
    sys.exit(0 if ok else 1)
