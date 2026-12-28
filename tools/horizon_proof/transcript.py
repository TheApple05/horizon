"""Private replay of the frozen source and three independent Java / off / on routes.

Keep source columns, registry, saves, observations and pixels on the capture host.
Publish only commitments. Never accept a candidate's own receipt as a trust root.
"""

from contextlib import closing
from itertools import zip_longest
from pathlib import Path
from tempfile import TemporaryDirectory, TemporaryFile
import hashlib
import json
import re
import shutil
import sqlite3
import subprocess

from tools import lod_replay_audit as replay
from . import frames, mapping
from .workload import fields, file_hash, fingerprint, integer, local, parse, require, settings


def encode(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode("ascii")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def verify_columns(stream, span, registry, height):
    """Hash an exact signed span, then 16x16 columns in Z-major order per increasing X chunk."""
    lower, upper = height
    metadata = dict(schema="horizon-columns-1", registry_sha256=registry, height=height,
                    **{k: v for k, v in span.items() if k != "expected"})
    require(encode(next(stream, None)) == encode(metadata), "wrong oracle coordinates or revision")
    digest = hashlib.sha256(encode(metadata))
    for i in range((span["x1"] - span["x0"]) * 256):
        row = next(stream, None)
        fields(row, "column runs")
        require(integer(row["column"]) == i and type(row["runs"]) is list, "missing or unordered column")
        cursor, previous = lower, None
        for run in row["runs"]:
            require(type(run) is list and len(run) == 5, "bad state run")
            stop, block, biome, light, sky = run
            require(type(stop) is int and cursor < stop <= upper and max(integer(block), integer(biome)) < 2**32
                    and max(integer(light), integer(sky)) <= 15 and previous != run[1:], "invalid or split run")
            cursor, previous = stop, run[1:]
        require(cursor == upper, "incomplete height")
        digest.update(encode(row))
    require(digest.hexdigest() == span["expected"], "source bytes differ from inventory")


def source(root, world, lock, workload, heights):
    check = hashlib.sha256()
    spans = mapping.rows(world, check)
    head = next(spans, {})
    require(type(heights) is dict and set(heights) == set(head["bounds"]), "wrong dimensions")
    for height in heights.values():
        require(type(height) is list and len(height) == 2 and mapping.interval(*height), "bad heights")
    scope = dict(workload_sha256=file_hash(lock), workload=workload["scenario"], cache=workload["cache"]["state"],
                 epoch=head["epoch"], revision=head["revision"], dimensions=list(heights))
    with closing(sqlite3.connect("")) as db:
        coverage = mapping.source_inventory(db, scope, lock, world)
    files = workload["files"]
    registry = head["registry_sha256"]
    replay.sha(registry, "registry")
    if root:
        require(file_hash(local(root, "registry.bin")) == registry, "wrong registry")
        require(file_hash(local(root, "observer.bin")) == files["observer"], "wrong observer")
        require(file_hash(local(root, "inputs.bin")) == files["inputs"] and
                fingerprint(root, "world", directory=True) == files["world"], "foreign inputs or world")
        columns = mapping.rows(local(root, "columns.jsonl"))
    digest = hashlib.sha256(b"horizon-source-1\n" + bytes.fromhex(files["world_manifest"]))
    for span in spans:
        replay.sha(span["expected"], "span")
        if root:
            verify_columns(columns, span, registry, heights[span["dimension"]])
        digest.update(bytes.fromhex(span["expected"]))
    require(check.hexdigest() == files["world_manifest"], "changed inventory")
    require(not root or next(columns, None) is None, "extra source rows")
    return dict(sha256=digest.hexdigest(), chunks=coverage["chunks"], spans=coverage["runs"])


def observed(root, route, mode, plan, runs, summary, source_sha256, inputs, receipt):
    # Save trees and RGBA files are verified directly in trace(). The first chunk
    # and input on each route commit to the complete pre-play source and inputs.
    first = {"chunk": source_sha256, "input": inputs}
    raw = mapping.rows(local(root, f"{route}/{mode}/observations.jsonl")) if root else iter(())
    if root:
        witness = next(raw, {})
        fields(witness, "run")
    for event in replay.trace(root, route, mode, plan, runs, summary, commitments=receipt):
        status = event.pop("status", None)
        kind = event["kind"]
        if kind in first:
            require(event["tick"] == plan["first_tick"] and event["sha256"] == first.pop(kind),
                    "unbound initial " + kind)
        elif root and kind not in ("visual", "save"):
            row = next(raw, None)
            if status is not None:
                require(row and encode(row.pop("lod", None)) == encode(status), "wrong observed LOD status")
            fields(row, "seq hex")
            require(integer(row["seq"]) == event["seq"] and type(row["hex"]) is str, "bad observation")
            data = bytes.fromhex(row["hex"])
            require(data and data.hex() == row["hex"] and sha(data) == event["sha256"], "wrong observed bytes")
        yield event
    require(not first and next(raw, None) is None, "incomplete or extra observations")
    require(not root or witness["run"] == summary[mode]["run"], "wrong observed run")


def verify(root, lock, world, profile, receipt, *, authority, workload_sha256, cell, scenario, device, client,
           reference, settings_label, candidate, synthetic=False):
    """All keyword arguments come from independent review outside the private capture directory."""
    raw = profile.read_bytes()
    require(sha(raw) == authority, "unreviewed authority")
    p = parse(raw)
    fields(p, "schema kind cell device scenario workload_sha256 heights reference settings reference_sha256 "
              "first_tick ticks framebuffer vanilla_sha256 lod")
    kind = "synthetic" if synthetic else "capture"
    require(p["schema"] == "horizon-authority-1" and p["kind"] == kind, "wrong acquisition scope")
    raw = lock.read_bytes()
    workload = parse(raw)
    require(workload_sha256 == p["workload_sha256"] == sha(raw) and p["device"] == device == workload["device"]["machine"]
            and p["reference"] == reference and p["settings"] == settings_label
            and p["cell"] == cell == workload["cell"] and p["scenario"] == scenario == workload["scenario"],
            "foreign authority scope")
    approved = workload["builds"].get("candidate")
    require(isinstance(candidate, str) and re.fullmatch("[0-9a-f]{40}", candidate)
            and (approved is None or (approved["binary"] == client and approved["commit"] == candidate)),
            "unapproved candidate")
    settings(workload["settings"], True)
    plan = replay.plan_data(encode(dict(schema=replay.SCHEMA, candidate_sha256=client,
        **{k: p[k] for k in ("reference_sha256", "workload_sha256", "first_tick", "ticks",
                             "framebuffer", "vanilla_sha256", "lod")})))
    cfg = workload["settings"]
    require(plan["ticks"] * frames.TICK == workload["duration_ns"], "wrong replay duration")
    require(plan["framebuffer"] == cfg["framebuffer"] and all(
        lod["distance"] == cfg["requested_far_chunks"] and lod["effective_distance"] == cfg["far_chunks"]
        for lod in plan["lod"].values()), "changed replay settings")
    proof = source(root, world, lock, workload, p["heights"])
    runs, routes = set(), {}
    for route in replay.ROUTES:
        summary = routes[route] = {}
        streams = [observed(root, route, mode, plan, runs, summary, proof["sha256"],
                            workload["files"]["inputs"], receipt)
                   for mode in replay.MODES]
        for seq, (java, off, on) in enumerate(zip_longest(*streams)):
            require(java == off == on, f"parity mismatch at {route} event {seq}")
        require(summary["on"]["active_ticks"] == plan["ticks"], "incomplete loaded LOD activity")
        for record in summary.values():
            record.pop("run")
    require(root or not receipt.read(1), "trailing commitments")
    return dict(kind=kind, source=proof, routes=routes, pairs_checked=9, cell=cell, device=device,
                workload_sha256=workload_sha256, authority_sha256=authority, candidate=candidate,
                binary_sha256=client, observer_sha256=workload["files"]["observer"])


def export(root, lock, world, profile, output, **review):
    """Run on the trusted capture host. Publish only a fully checked transcript."""
    require(root is not None, "private replay required")
    with TemporaryFile() as spool:
        result = verify(root, lock, world, profile, spool, **review)
        spool.seek(0)
        with output.open("xb") as out:
            shutil.copyfileobj(spool, out)
        return result


def statement(result, parity_sha256, reviewer):
    """Sign only after independent private replay. The key comes from the protected baseline."""
    require(isinstance(reviewer, str) and re.fullmatch(r"ssh-ed25519 [A-Za-z0-9+/]{68}", reviewer),
            "missing or invalid frozen reviewer")
    return encode(dict(schema="horizon-parity-1", reviewer=reviewer, parity_sha256=parity_sha256, result=result))


def approved(result, parity_sha256, reviewer, signature):
    message = statement(result, parity_sha256, reviewer)
    require(signature.stat().st_size <= 1024 and re.fullmatch(
        rb"-----BEGIN SSH SIGNATURE-----\n(?:[A-Za-z0-9+/=]{1,76}\n)+-----END SSH SIGNATURE-----\n",
        signature.read_bytes()), "bad parity signature")
    with TemporaryDirectory() as tmp:
        allowed = Path(tmp) / "reviewers"
        allowed.write_bytes(f"reviewer {reviewer}\n".encode("ascii"))
        check = subprocess.run(["ssh-keygen", "-Y", "verify", "-f", str(allowed), "-I", "reviewer",
                                "-n", "horizon-parity-1", "-s", str(signature)], input=message,
                               capture_output=True, timeout=15)
        require(check.returncode == 0, "unsigned or changed parity review")


def registered(root, cell, planned, summary, client, candidate):
    refs = summary["evidence"]
    require("reference_review" in planned, "missing frozen reference review")

    def evidence(key):
        path = local(root, refs[key]["file"])
        require(file_hash(path) == refs[key]["sha256"], "changed " + key)
        return path

    folder = local(root, refs["mapping"]["file"]).parent
    lock = local(folder, "workload-lock.json")
    world = local(folder, "world-inventory.jsonl")
    with evidence("parity").open("rb") as receipt:
        result = verify(None, lock, world, evidence("authority"), receipt, authority=planned["reference_review"],
                        workload_sha256=planned["captures"]["workload"], cell=cell, scenario=planned["workload"],
                        device=planned["device"], client=client, reference=planned["reference"],
                        settings_label=planned["settings"], candidate=candidate)
    require("parity_approval" in refs, "missing independent parity approval")
    approved(result, refs["parity"]["sha256"], planned.get("reference_reviewer"), evidence("parity_approval"))
    return result
