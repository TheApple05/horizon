"""Synthetic event controls for the player workflow. Never register these as captures."""

import copy
import hashlib
import json
import unittest

from tools.horizon_proof import mods
from tools.horizon_proof.proof_check import digest


def key(text):
    return hashlib.sha256(text.encode()).hexdigest()


def original():
    return {"a.mod": key("mods/a.mod"), "test.mod": key("mods/test.mod")}


def tree(packages):
    rows = [json.dumps([file, sha]) + "\n" for file, sha in sorted(packages.items())]
    return key("horizon-tree-1\n" + "".join(rows))


def fixture(lock, workload):
    files = lock["files"]
    old = dict(tree=files["mods"], manifest=key("old"), packages=original())
    updated = {"a.mod": key("A2"), "test.mod": key("B2")}
    new = dict(tree=tree(updated), manifest=key("new"), packages=updated)
    settings = dict(preferences=files["settings"], pins=key("pins"), enabled=key("flags"), trust=key("origins"))
    before = {"island": files["world"], "cave": key("cave")}
    after = dict(before, island=key("later"))
    return dict(schema="horizon-mods-1", kind="capture", run="fixture", device="test", instance="valley",
                launcher=key("launcher"), observer=key("observer"), workload_sha256=workload, old=old, new=new,
                settings=settings, world="island", saves=before, edited=after, failed_package="test.mod",
                bad_digest=key("bad"), response={p: key(p) for p in ("recovery", "update", "undo")})


def events(profile, client, binding):
    rows = []

    def emit(op, **values):
        rows.append(dict(op=op, ns=len(rows) * 1000, seq=len(rows), profile_sha256=binding, **copy.deepcopy(values)))

    state = dict(generation=profile["old"], settings=profile["settings"], saves=profile["saves"], retained={})
    emit("installed", instance=profile["instance"], observer=profile["observer"], launcher=profile["launcher"], **state)
    for phase in ("recovery", "update", "undo"):
        emit("action", surface="installed-mods", button="undo" if phase == "undo" else "update-all", action_id=phase)
        if phase == "recovery":
            emit("checksum-failure", package=profile["failed_package"], actual=profile["bad_digest"],
                 staged={"a.mod": profile["new"]["packages"]["a.mod"]}, **state)
        elif phase == "update":
            state.update(generation=profile["new"], retained=profile["saves"])
            emit("committed", **state)
        else:
            state.update(generation=profile["old"])
            emit("restored", **state)
        run = "client-" + phase
        probe = "probe-" + phase
        emit("restart", binary=client, session=run, **state)
        if phase == "recovery":
            emit("recovered", session=run, **state)
        emit("probe", session=run, input_id=probe)
        emit("tick", session=run, applied=probe)
        emit("playable", session=run, response=profile["response"][phase], shown=probe, **state)
        if phase == "update":
            state.update(saves=profile["edited"])
            emit("saved", session=run, **state)
    emit("end", terminal_steps=0, unapproved_actions=0, mixed_updates=0, actions=3, manual_downloads=0, losses=0)
    return rows


def write(root, workload):
    lock = json.loads((root / "workload-lock.json").read_text())
    profile = fixture(lock, workload)
    spec, trace = root / "mods-profile.json", root / "mods.jsonl"
    spec.write_text(json.dumps(profile))
    rows = events(profile, lock["builds"]["candidate"]["binary"], digest(spec))
    trace.write_text("".join(json.dumps(e) + "\n" for e in rows))
    return spec, trace


class Mods(unittest.TestCase):
    def setUp(self):
        self.lock = dict(files={k: key(k) for k in ("settings", "mods", "world")},
                         builds=dict(candidate=dict(binary=key("binary"))))
        self.lock["files"]["mods"] = tree(original())
        self.profile = fixture(self.lock, key("workload"))
        self.rows = events(self.profile, key("binary"), key("profile"))

    def replay(self, rows):
        lines = [json.dumps(dict(r, seq=i, ns=i * 1000)) for i, r in enumerate(rows)]
        return mods.reduce_trace(self.profile, key("profile"), lines, self.lock)

    def test_a_package_omitted_from_profile_and_capture_still_changes_the_tree(self):
        for mode in ("old", "new"):
            self.profile[mode]["packages"].pop("a.mod")
        for event in self.rows:
            if "generation" in event:
                del event["generation"]["packages"]["a.mod"]
            if "staged" in event:
                event["staged"].clear()
        with self.assertRaisesRegex(ValueError, "incomplete mods tree"):
            self.replay(self.rows)

    def test_binary_must_agree_with_review_even_on_a_baseline_only_lock(self):
        lines = list(map(json.dumps, self.rows))
        for builds in [self.lock["builds"], {"base": {"binary": key("original")}}]:
            lock = dict(self.lock, builds=builds)
            for client in (key("binary"), key("substitute")):
                with self.subTest(client=client):
                    if client == key("binary"):
                        mods.reduce_trace(self.profile, key("profile"), lines, lock, client)
                    else:
                        with self.assertRaises(ValueError):
                            mods.reduce_trace(self.profile, key("profile"), lines, lock, client)

    def test_every_event_is_required_once(self):
        self.assertEqual(self.replay(self.rows)["mods_recovery_ns"], 6000)
        for i in range(len(self.rows)):
            for n in (0, 2):
                with self.subTest(i=i, copies=n), self.assertRaises(ValueError):
                    self.replay(self.rows[:i] + [self.rows[i]] * n + self.rows[i + 1:])

    def test_no_mixed_generation_reused_restart_or_stale_save(self):
        for op, field, replacement in [
            ("committed", "generation", self.profile["old"]), ("saved", "saves", self.profile["saves"]),
            ("restored", "retained", {}), ("playable", "response", key("menu")), ("recovered", "saves", {}),
            ("restart", "binary", key("other")), ("action", "surface", "cli"), ("tick", "applied", "foreign"),
            ("end", "terminal_steps", 1), ("end", "actions", 4), ("end", "losses", False),
        ]:
            rows = copy.deepcopy(self.rows)
            next(r for r in rows if r["op"] == op)[field] = replacement
            with self.subTest(op=op, field=field), self.assertRaises(ValueError):
                self.replay(rows)
        for row in self.rows:
            if "session" in row:
                row["session"] = "reused"
        with self.assertRaisesRegex(ValueError, "reused"):
            self.replay(self.rows)
