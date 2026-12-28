"""Replay a frozen launcher interaction, failed batch, update and undo."""

import hashlib
import json
import re

from .proof_check import require
from .residency import fields, identity, number, parse


def sha(value):
    require(type(value) is str and re.fullmatch("[0-9a-f]{64}", value) and len(set(value)) > 1,
            "invalid mods digest")


def inventory(items):
    require(type(items) is dict and items, "empty mods inventory")
    for name, value in items.items():
        identity(name)
        sha(value)


def check_generation(generation):
    # Rebuild workload.fingerprint from the full relative file inventory.
    fields(generation, "tree manifest packages")
    sha(generation["manifest"])
    files = generation["packages"]
    require(type(files) is dict and files, "empty mods package inventory")
    entries = {}
    for name, value in files.items():
        parts = tuple(name.split("/"))
        require(name.isprintable() and "\\" not in name and not {"", ".", ".."}.intersection(parts)
                and parts not in entries, "invalid mods package path")
        sha(value)
        entries[parts] = value
        for i in range(1, len(parts)):
            require(entries.setdefault(parts[:i], "directory") == "directory", "ambiguous mods package path")
    tree = hashlib.sha256(b"horizon-tree-1\n")
    for path, value in sorted(entries.items()):
        tree.update((json.dumps(["/".join(path), value]) + "\n").encode("ascii"))
    require(tree.hexdigest() == generation["tree"], "incomplete mods tree")


def reduce_trace(p, digest, lines, lock, client=None):
    fields(p, "schema kind run device workload_sha256 instance launcher observer old new "
           "settings saves edited world failed_package bad_digest response")
    require(p["schema"] == "horizon-mods-1" and p["kind"] == "capture", "wrong mods source")
    for key in ("run", "device", "instance"):
        identity(p[key])
    for key in ("workload_sha256", "launcher", "observer", "bad_digest"):
        sha(p[key])
    for key in ("saves", "edited", "response", "settings"):
        inventory(p[key])
    fields(p["response"], "recovery update undo")
    settings, before, after = p["settings"], p["saves"], p["edited"]
    fields(settings, "preferences pins enabled trust")
    files = lock["files"]
    # A baseline-only lock need not predict a future candidate. Registered
    # replay always supplies the reviewed client binary as a separate check.
    if "candidate" in lock["builds"]:
        frozen = lock["builds"]["candidate"]["binary"]
        require(client is None or client == frozen, "foreign mods binary")
        client = frozen
    sha(client)
    world = p["world"]
    identity(world)
    require(settings["preferences"] == files["settings"] and before.get(world) == files["world"]
            and before.keys() == after.keys() and after[world] != before[world], "wrong mods world or settings")
    require(all(after[k] == v for k, v in before.items() if k != world), "mods changed unrelated save")
    old, new = p["old"], p["new"]
    check_generation(old)
    check_generation(new)
    require(old["tree"] == files["mods"] and old["tree"] != new["tree"]
            and old["manifest"] != new["manifest"]
            and old["packages"].keys() == new["packages"].keys(), "wrong mods generation")
    bad = p["failed_package"]
    require(type(bad) is str and bad in new["packages"] and old["packages"][bad] != new["packages"][bad]
            and p["bad_digest"] not in (new["packages"][bad], old["packages"][bad]), "invalid failed offer")

    pending = iter(lines)
    seq, ns = 0, -1

    def take(op, **wanted):
        nonlocal seq, ns
        raw = next(pending, None)
        require(raw is not None, "missing mods event " + op)
        row = parse(raw)
        fields(row, "seq ns profile_sha256 op " + " ".join(wanted))
        require(row["op"] == op and row["profile_sha256"] == digest
                and number(row["seq"]) == seq and number(row["ns"]) > ns, "mods order or binding")
        for key, value in wanted.items():
            if value is None:
                identity(row[key])
            else:
                require(row[key] == value, f"mods {op} changed {key}")
        seq, ns = seq + 1, row["ns"]
        return row

    def state(generation, saves, retained):
        return dict(generation=generation, saves=saves, retained=retained, settings=settings)

    current = state(old, before, {})
    take("installed", instance=p["instance"], observer=p["observer"], launcher=p["launcher"], **current)
    sessions, probes, clicks = set(), set(), set()
    elapsed = {}
    actions = []
    for phase in ("recovery", "update", "undo"):
        button = "undo" if phase == "undo" else "update-all"
        event = take("action", surface="installed-mods", button=button, action_id=None)
        start = ns
        require(event["action_id"] not in clicks, "reused mods action")
        clicks.add(event["action_id"])
        if phase != "recovery":
            actions.append(event["button"])
        if phase == "recovery":
            staged = {k: v for k, v in new["packages"].items() if k != bad and old["packages"][k] != v}
            take("checksum-failure", package=bad, actual=p["bad_digest"], staged=staged, **current)
        elif phase == "update":
            current = state(new, before, before)
            take("committed", **current)
        else:
            current = state(old, after, before)
            take("restored", **current)

        # Only credit a fresh launch which applied the test input and displayed
        # the independently expected result in that same session.
        session = take("restart", session=None, binary=client, **current)["session"]
        require(session not in sessions, "reused mods session")
        sessions.add(session)
        if phase == "recovery":
            take("recovered", session=session, **current)
        key = take("probe", session=session, input_id=None)["input_id"]
        require(key not in probes, "reused mods probe")
        probes.add(key)
        take("tick", session=session, applied=key)
        take("playable", session=session, shown=key, response=p["response"][phase], **current)
        elapsed[phase] = ns - start
        if phase == "update":
            current = state(new, after, before)
            take("saved", session=session, **current)

    counters = "terminal_steps unapproved_actions mixed_updates manual_downloads losses"
    raw = next(pending, None)
    require(raw is not None, "missing mods footer")
    end = parse(raw)
    fields(end, "op seq ns profile_sha256 actions " + counters)
    require(end["op"] == "end" and end["profile_sha256"] == digest and number(end["seq"]) == seq
            and number(end["ns"]) > ns and number(end["actions"]) == len(actions) + 1
            and all(number(end[k]) == 0 for k in counters.split()) and next(pending, None) is None,
            "incomplete mods capture or extra actions")
    return dict(update_actions=actions.count("update-all"), undo_actions=actions.count("undo"),
                terminal_steps=end["terminal_steps"], unapproved_actions=end["unapproved_actions"],
                mixed_updates=end["mixed_updates"], lost_saves=0, lost_settings=0,
                **{f"mods_{k}_ns": v for k, v in elapsed.items()})
