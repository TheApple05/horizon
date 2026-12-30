"""Check equivalence before computing any performance differences."""
import json
from pathlib import Path
import argparse


def read(directory, name):
    return json.loads((directory / name).read_text(encoding="utf-8"))


def render_contract(renderer):
    if not isinstance(renderer, dict):
        return renderer
    # Resident and uploaded byte counts are measurements, not graphics options.
    fields = ("backend","device_type","driver","gpu","vendor","gpu_culling","gpu_culling_auto",
              "gpu_culling_mode","gpu_fading","gpu_occluding","dynamic_resolution","msaa_requested",
              "msaa_samples","packed_layout","present_mode","resolution_scale","size")
    return {k:renderer.get(k) for k in fields}


def tick_trace(directory):
    report = read(directory, "report.json")
    players = {}
    for label, info in [("host",report),("guest",report.get("observer",{}))]:
        begin, end = (info.get(key,{}).get("viewer") for key in ("effects_start","effects_end"))
        if begin is not None and str(begin)==str(end):
            if str(begin) in players:
                raise ValueError("two viewpoints claim a single entity")
            players[str(begin)]=label
    for row in read(directory, "ticks.json"):
        audit=row.get("audit")
        if audit and "audience" in audit:
            # Actor IDs can differ at level entry. Only relabel the known
            # players, preserving every per-tick listener and event count.
            audit["audience"] = {players.get(str(k),str(k)):v for k,v in audit["audience"].items()}
        # Frozen replays have a known absolute starting clock. The global
        # drop count is measured separately so a discrepancy survives even
        # when a more local comparison has already found its first mismatch.
        if not report.get("start_frozen"):
            row.pop("game_time", None)
        yield {k: v for k, v in row.items() if k not in ("world_ms", "network_ms", "end_ms", "stage_ms", "drops", "tracking", "outbox_bytes")}


def observed_steps(folder):
    """Submitted commands may allocate absolute IDs after an unrelated chunk
    loads. Give each observed ID its own ordinal for the whole trace. Compare
    order, motion, health, path status, profession, loot and the machine state."""
    ids = {}
    def identity(raw):
        return ids.setdefault(raw["id"], len(ids))
    first, states = read(folder, "before.json"), folder / "steps.jsonl"
    for entity in first["entities"]:
        identity(entity)
    with states.open(encoding="utf-8") as f:
        for index, line in enumerate(f, 1):
            row = json.loads(line)
            if row["tick"] != index:
                raise ValueError(f"missing step {index}")
            for entity in row["entities"]:
                entity["id"] = identity(entity)
            yield row


def compare_steps(base, trial, ticks):
    from itertools import zip_longest
    index = 0
    for index, (a,b) in enumerate(zip_longest(observed_steps(base), observed_steps(trial)), 1):
        if a != b:
            if not a or not b:
                return f"missing inspected state at tick {index}"
            if a["sample"] != b["sample"]:
                changed = [k for k in a["sample"] if a["sample"][k] != b["sample"].get(k)]
                return f"tick {index} changed {', '.join(changed)}"
            for x,y in zip_longest(a["entities"], b["entities"]):
                if x != y:
                    if not x or not y:
                        return f"tick {index} changed entity count"
                    keys = [k for k in x if x[k] != y.get(k)]
                    return f"tick {index} changed {x['type']} ordinal {x['id']} ({', '.join(keys)})"
    if index != ticks:
        return f"inspected {index} of {ticks} ticks"
    return None


def compare(base, trial):
    a, b = (read(folder, "report.json") for folder in (base,trial))
    notes = []
    if any(r.get("error") or not r.get("completed") or r.get("forced_stop") or r.get("exit") for r in (a,b)):
        notes.append("incomplete process")
    checks = ["scene","side","scale","seed","mode","flight","view","detail","size","lan","distance",
              "options","floor","shots","command_hash","offscreen","route","saved_blocks","warmup_ticks","mix","audio_format","repeat_unseeded_rng","sync","start_frozen","base_sha256",
              "showcase","requested_ticks","motion_only"]
    if render_contract(a.get("renderer")) != render_contract(b.get("renderer")):
        notes.append("different renderer settings")
    for key in checks:
        if a.get(key) != b.get(key):
            notes.append(f"different input {key}")
    def moving_window(r):
        if r.get("scene") != "live" or not 0 < r.get("ticks", 0) < 80:
            return False
        if r.get("mode") == "sprint":
            return True
        return (r.get("motion_only") and r.get("mode") == "realtime"
                and 0 < r.get("requested_ticks", 0) <= r["ticks"])
    if bool(a.get("flight_loaded")) != bool(b.get("flight_loaded")):
        notes.append("different onset of control")
    if a["scene"] in ("chain","live","burst"):
        if a.get("start",{}).get("initial_live") != b.get("start",{}).get("initial_live"):
            notes.append("different initial TNT load")
        for k in ("before","after","primed","blasts","remaining","hits","final_live",
                  "first_blast","last_active","max_moved","max_blasts","max_distinct_blasts",
                  "max_distinct_live_before_blast","client_after","reloaded","contacts","pre_hook_drop_items",
                  "terrain","client_terrain","saved_terrain","hit_sections","loot_area","loot","saved_loot","reloaded_loot"):
            if a.get(k) != b.get(k):
                notes.append(f"different outcome {k}")
        for label, outcome in (("before",a),("after",b)):
            if "loot" not in outcome:
                notes.append(label+" missing blast-area loot census")
            moving_only = moving_window(outcome)
            expected = outcome["count"] if moving_only else 0
            if outcome.get("client_after") != outcome.get("after") or outcome.get("final_live") != expected:
                notes.append(label+" client disagreement or unexpected live TNT at end")
            delivery = outcome.get("delivery", {})
            required = delivery.get("expected")
            if required is not None:
                for sample in (delivery.get("end", {}), outcome.get("end_view", {})):
                    if sample.get("tracked") != required or sample.get("expired_waiting") != 0:
                        notes.append(label+" client did not settle")
                        break
            if moving_only and (outcome.get("blasts") or outcome.get("max_moved") != expected):
                notes.append(label+" unverified moving-only load")
            if outcome.get("lan") and outcome.get("observer",{}).get("after") != outcome.get("after"):
                notes.append(label+" guest disagrees")
    elif a["scene"] == "chunks":
        for key in ("initial_edits", "reloaded_edits"):
            if a.get(key) != b.get(key):
                notes.append("different light or saved entity " + key)
        for visit in ("cold", "warm"):
            x = a.get(visit,{}).get("coverage",{})
            y = b.get(visit,{}).get("coverage",{})
            if any(x.get(k)!=y.get(k) for k in ("checked","light")):
                notes.append("different sampled " + visit + " terrain")
    else:
        if a.get("detail") == b.get("detail") == "audit":
            try:
                mismatch = compare_steps(base, trial, a["ticks"])
                if mismatch:
                    notes.append(mismatch)
            except (OSError, ValueError, KeyError) as e:
                notes.append(f"unreadable inspected step ({e})")
        for k in ("ticks","before","after","machine_trace","collection","tracked_before","landed"):
            if a.get(k) != b.get(k):
                notes.append(f"different outcome {k}")
    scope = {}
    if a.get("scene") != "chunks" and (not (base/"ticks.json").is_file() or not (trial/"ticks.json").is_file()):
        notes.append("missing tick trace")
    elif a.get("scene") != "chunks":
        n = 0
        for x,y in zip(tick_trace(base), tick_trace(trial)):
            if a.get("mode") == "realtime" and n >= max(a.get("last_active",0),b.get("last_active",0)):
                break
            n += 1
            if x.get("audit") and y.get("audit"):
                # Older instrumented controls lack per-player feet at each blast.
                # Compare every field both recorded. Receipt checks are also
                # enforced by the game driver when the probe supplies a range.
                if ("audience" in x["audit"]) != ("audience" in y["audit"]):
                    x["audit"].pop("audience",None)
                    y["audit"].pop("audience",None)
            if x != y:
                changed = [key for key in x if x.get(key) != y.get(key)]
                notes.append(f"first tick difference at {n} ({', '.join(changed)})")
                break
        required = max(a.get("last_active",0),b.get("last_active",0)) if a.get("mode") == "realtime" else max(a.get("ticks",0),b.get("ticks",0))
        if n < required or not n:
            if not any("first tick difference" in note for note in notes):
                notes.append("timing trace ended before last active tick")
        if a.get("start_frozen") and b.get("start_frozen"):
            left, right = (read(d, "ticks.json")[:required] for d in (base, trial))
            changed = [(i, x.get("drops"), y.get("drops"))
                       for i, (x, y) in enumerate(zip(left, right), 1) if x.get("drops") != y.get("drops")]
            scope["drop_count_differences"] = len(changed)
            if changed:
                scope["first_difference"] = changed[0]
                scope["last_difference"] = changed[-1]
            if any("drops" not in x or "game_time" not in x for seq in (left,right) for x in seq):
                scope["missing_counts"] = True
            if "saved_overworld_stacks" in a or "saved_overworld_stacks" in b:
                for d, r in ((base,a), (trial,b)):
                    if not (d/"saved-overworld-stacks.json").exists() or len(read(d,"saved-overworld-stacks.json")) != r.get("saved_overworld_stacks"):
                        scope["missing_saved_stacks"] = True
                if not scope.get("missing_saved_stacks"):
                    scope["saved_stacks_match"] = read(base,"saved-overworld-stacks.json") == read(trial,"saved-overworld-stacks.json")
    if a.get("mix") and min(a.get("mixed_frames",0), b.get("mixed_frames",0)) <= 0:
        notes.append("missing sound output")
    if bool(a.get("clip")) != bool(b.get("clip")):
        notes.append("different capture settings")
    if a.get("shots") or a.get("clip") or a.get("detail") != "plain":
        timed = False
    else:
        timed = not notes
    if (moving_window(a) or moving_window(b)) and a.get("ticks") != b.get("ticks"):
        notes.append("different active-fuse duration")
        timed = False
    receipt_issues = []
    for label,report in (("base",a),("trial",b)):
        if report.get("motion_only"):
            for source in ([report,report["observer"]] if report.get("lan") else [report]):
                end = source.get("delivery") or {}
                if end.get("motion_receipt") is not True:
                    receipt_issues.append(label+" lacks confirmation of final freeze and empty queues")
                    break
    workload_match = not notes
    if scope.get("missing_counts") or scope.get("missing_saved_stacks"):
        notes.append("incomplete overworld census")
    if scope.get("drop_count_differences"):
        notes.append("worldwide dropped item count differs")
    if scope.get("saved_stacks_match") is False:
        notes.append("overworld item or XP save records differ")
    timed = timed and not notes
    result = {"workload_match":workload_match, "overworld":scope,
              "moving_only":bool(moving_window(a)), "receipt_issues":receipt_issues,
              "base":base.name,"trial":trial.name,"matched":not notes,"eligible_for_timing":timed and not receipt_issues,"issues":notes}
    def value(report, path):
        for part in path.split("."):
            if isinstance(report,dict):
                report = report.get(part)
            else:
                return None
        return report
    metrics = ["world_ms.avg", "world_ms.worst","total_world_ms", "total_network_ms", "server_intervals_ms.worst",
               "observed_s", "until_delivery_s", "delivery.end.elapsed_s", "through_recovery_s", "through_exit_s", "elapsed_s", "pickup_world_ms.avg", "pickup_world_ms.worst", "rss_peak_mb", "save_s", "shutdown_s", "shutdown_peak_mb", "through_exit_peak_mb", "all_expired_waiting_ms", "frame_ms.p99", "busy.frame_ms.avg","busy.frame_ms.p99",
               "busy.frame_ms.worst_1pct_mean", "busy.frame_ms.worst", "command_ms.worst", "sample_gaps_ms.worst",
               "sample_gaps_ms.p99","control_ms.worst","max_command_lateness_ms","all_control_ms.worst",
               "frame_ms.worst","frame_ms.worst_1pct_mean","before_first_blast_ms.avg",
               "before_first_blast_ms.worst","after_removal_ms.avg","after_removal_ms.worst",
               "observer.busy.frame_ms.avg","observer.busy.frame_ms.worst", "observer.traffic.sent",
               "cold.frame_ms.avg", "warm.frame_ms.avg","cold.settle_s","warm.settle_s",
               "cold.frame_ms.p99","warm.frame_ms.p99","cold.elapsed_s","warm.elapsed_s","fully_tracked.frame_ms.avg","fully_tracked.frame_ms.worst","fully_tracked.frame_ms.worst_1pct_mean","cold.save_s","warm.save_s"]
    result["measurements"] = {m: [value(a,m),value(b,m)] for m in metrics if value(a,m) is not None and value(b,m) is not None}
    if timed:
        result["time_or_space_saved_pct"] = {m: round((1-y/x)*100,2) for m,(x,y) in result["measurements"].items() if x>0}
    return result


if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("before",type=Path)
    p.add_argument("after",type=Path)
    p.add_argument("--out",type=Path)
    args=p.parse_args()
    result=compare(args.before,args.after)
    txt=json.dumps(result,indent=2)
    print(txt)
    if args.out: args.out.write_text(txt+"\n",encoding="utf-8")
    raise SystemExit(0 if result["matched"] else 2)
