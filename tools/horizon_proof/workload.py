"""Freeze and replay one workload cell. See roadmap/1to1/workload.md."""

import argparse
from contextlib import closing
import hashlib
import json
from pathlib import Path
import re
import sqlite3
import struct
import sys


COMMON = "cell scenario duration_ns device settings files cache"
FILES = "observer reference scenario inputs settings mods packs world world_manifest"
DEVICE = "machine cpu gpu memory_model ram_bytes os driver backend display power"
SETTINGS = "framebuffer near_chunks far_chunks detail render_scale_permille vsync fps_cap frame_generation"
RANGES = "requested_near_chunks requested_far_chunks"


def require(ok, detail):
    if not ok:
        raise ValueError(detail)


def unique(pairs):
    obj = dict(pairs)
    require(len(pairs) == len(obj), "duplicate JSON key")
    return obj


def parse(data):
    return json.loads(data, object_pairs_hook=unique)


def fields(obj, names):
    require(type(obj) is dict and set(obj) == set(names.split()), "expected " + names)


def integer(value, minimum=0):
    require(type(value) is int and minimum <= value < 2**64, "invalid integer")
    return value


def name(value):
    require(type(value) is str and 0 < len(value) <= 256 and value.strip() == value, "invalid identity")


def local(root, path):
    name(path)
    item = root / path
    require(not Path(path).is_absolute() and ".." not in Path(path).parts
            and item.resolve(strict=True) == item and item != root, "external or linked path " + path)
    return item


def file_hash(path):
    before = path.stat()
    require(path.is_file() and not path.is_symlink(), "expected ordinary file " + str(path))
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for data in iter(lambda: f.read(1 << 20), b""):
            digest.update(data)
    after = path.stat()
    require((before.st_ino, before.st_size, before.st_mtime_ns, before.st_ctime_ns)
            == (after.st_ino, after.st_size, after.st_mtime_ns, after.st_ctime_ns), "file changed")
    return digest.hexdigest()


def fingerprint(root, path, allow_empty=False, directory=False):
    source = local(root, path)
    if not source.is_dir():
        require(not directory and source.stat().st_size > 0, "empty file or expected directory")
        return file_hash(source)
    digest = hashlib.sha256(b"horizon-tree-1\n")
    file_count = 0

    def visit(folder):
        nonlocal file_count
        before = folder.stat().st_mtime_ns
        for child in sorted(folder.iterdir(), key=lambda p: p.name):
            require(not child.is_symlink(), "linked input")
            rel = child.relative_to(source).as_posix()
            value = "directory" if child.is_dir() else file_hash(child)
            digest.update((json.dumps([rel, value]) + "\n").encode("ascii"))
            if value == "directory":
                visit(child)
            else:
                file_count += 1
        require(folder.stat().st_mtime_ns == before, "directory changed")

    visit(source)
    require(allow_empty or file_count > 0, "empty input tree")
    return digest.hexdigest()


def settings(obj, planned):
    fields(obj, SETTINGS + (" " + RANGES if planned else ""))
    fb = obj["framebuffer"]
    require(type(fb) is list and len(fb) == 2, "expected framebuffer dimensions")
    for n in fb:
        integer(n, 1)
    integer(obj["near_chunks"], 1)
    integer(obj["far_chunks"])
    integer(obj["render_scale_permille"], 1)
    integer(obj["fps_cap"])
    if planned:
        integer(obj["requested_near_chunks"], 1)
        integer(obj["requested_far_chunks"])
    require(obj["detail"] in ("off", "full", "reduced"), "invalid LOD detail")
    require((obj["detail"] == "off") == (obj["far_chunks"] == 0), "inconsistent LOD setting")
    require(type(obj["vsync"]) is type(obj["frame_generation"]) is bool, "invalid output mode")


def build(root, obj):
    fields(obj, "commit binary source")
    commit = obj["commit"]
    require(isinstance(commit, str) and re.fullmatch("[a-f0-9]{40}", commit)
            and len(set(commit)) > 1, "invalid commit")
    binary = local(root, obj["binary"])
    require(binary.is_file() and binary.stat().st_size, "missing build")
    return dict(commit=commit, binary=file_hash(binary), source=fingerprint(root, obj["source"]))


def saved_coverage(root, paths, files):
    """Check a typed mapping inventory while the private source snapshot is available."""
    manifest = local(root, paths["world_manifest"])
    with manifest.open("rb") as stream:
        line = stream.readline(65537)
        try:
            head = parse(line)
        except (ValueError, RecursionError):
            return None  # Other workload manifests may be opaque.
        if not isinstance(head, dict) or head.get("schema") != "mapping-world-1":
            return None
        require(len(line) <= 65536 and isinstance(head.get("bounds"), dict)
                and head.get("world_sha256") == files["world"], "wrong saved snapshot")

        # The closed-world reader independently enumerates region slots including
        # possible deletions. Use temporary storage, never a table in the save.
        if __package__:
            from tools import world_lod_audit
        else:
            sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
            try:
                import world_lod_audit
            finally:
                sys.path.pop(0)

        with closing(sqlite3.connect("")) as db:
            db.execute("PRAGMA cache_size=-1024")
            db.execute("""CREATE TABLE saved(dim TEXT,z INTEGER,x INTEGER,owners INTEGER DEFAULT 0,
                       PRIMARY KEY(dim,z,x)) WITHOUT ROWID""")

            def index(slot):
                if "dim" in slot:
                    require(slot["dim"] in head["bounds"], "uncovered saved dimension")
                if "x" in slot:
                    db.execute("INSERT INTO saved(dim,z,x) VALUES(?,?,?)",
                               (slot["dim"], slot["z"], slot["x"]))

            # The scanner still hashes every serialized row. Index the very
            # same values without parsing its own JSON back into Python.
            result = world_lod_audit.audit(local(root, paths["world"]), observe=index)
            # A new seed-only world or a save with only deletion markers
            # can have no allocated chunks. Other errors always fail.
            require((result["ok"] or result["errors"] == {"no_structural_records": 1})
                    and not result["unknown_status_chunks"], "invalid saved records")
            while line := stream.readline(65537):
                require(len(line) <= 65536, "oversized saved inventory row")
                row = parse(line)
                require(isinstance(row, dict) and isinstance(row.get("dimension"), str)
                        and all(type(row.get(k)) is int and -(2**63) <= row[k] < 2**63
                                for k in ("z", "x0", "x1")), "bad saved span")
                db.execute("UPDATE saved SET owners=owners+1 WHERE dim=? AND z=? AND x>=? AND x<?",
                           (row["dimension"], row["z"], row["x0"], row["x1"]))
            checked, missing = db.execute("SELECT count(*),sum(owners!=1) FROM saved").fetchone()
            require(not missing and checked == result["allocated"] + result["possible_deletions"],
                    "uncovered saved slot or duplicate ownership")

    for key in ("world", "world_manifest"):
        require(fingerprint(root, paths[key]) == files[key], "changed saved snapshot")
    return dict(schema="mapping-anvil-2", world_sha256=files["world"],
                inventory_sha256=files["world_manifest"], allocation_sha256=result["manifest_sha256"],
                regions=result["regions"], full=result["full_chunks"], unfinished=result["proto_chunks"],
                possible_deletions=result["possible_deletions"], checked=checked)


def common(root, obj):
    name(obj["cell"])
    require(obj["scenario"] in [f"W{i:02}" for i in range(1, 10)], "invalid scenario")
    integer(obj["duration_ns"], 1)
    fields(obj["device"], DEVICE)
    for key, value in obj["device"].items():
        if key == "ram_bytes":
            integer(value, 1)
        else:
            name(value)
    settings(obj["settings"], True)
    fields(obj["files"], FILES)
    files = {}
    for key, path in obj["files"].items():
        if key not in ("mods", "packs", "world"):
            require(local(root, path).is_file(), "expected file for " + key)
        files[key] = fingerprint(root, path, allow_empty=key in ("mods", "packs"),
                                 directory=key in ("mods", "packs", "world"))
    cache = obj["cache"]
    fields(cache, "state snapshot")
    require(cache["state"] in ("cold", "warm", "stale"), "bad cache state")
    folder = local(root, cache["snapshot"])
    require(folder.is_dir() and (not any(folder.iterdir())) == (cache["state"] == "cold"),
            "cache snapshot disagrees with state")
    anvil = saved_coverage(root, obj["files"], files)
    return dict(**({"anvil": anvil} if anvil else {}),
                cell=obj["cell"], scenario=obj["scenario"], duration_ns=obj["duration_ns"],
                device=obj["device"], settings=obj["settings"], files=files,
                cache=dict(state=cache["state"], snapshot=fingerprint(root, cache["snapshot"],
                                                                   cache["state"] == "cold", True)))


def freeze(spec_path, output):
    spec = parse(spec_path.read_bytes())
    fields(spec, "schema builds " + COMMON)
    require(spec["schema"] == "horizon-workload-1", "wrong specification schema")
    root = spec_path.resolve().parent
    require(type(spec["builds"]) is dict and set(spec["builds"]) in
            ({"base"}, {"base", "candidate"}), "invalid build roles")
    builds = {role: build(root, obj) for role, obj in spec["builds"].items()}
    if "candidate" in builds:
        for key in ("commit", "binary", "source"):
            require(builds["base"][key] != builds["candidate"][key], "identical build " + key)
    lock = dict(schema="horizon-workload-lock-1", builds=builds, **common(root, spec))
    data = (json.dumps(lock, sort_keys=True, indent=2) + "\n").encode("ascii")
    with output.open("xb") as target:
        target.write(data)
    return hashlib.sha256(data).hexdigest()


def observation(path, run, selected, cell):
    """Require a held setting observation for every frame, plus start/end guards."""
    require(path.is_file(), "missing observation")
    wanted = {k: cell["settings"][k] for k in SETTINGS.split()}
    sha = hashlib.sha256()
    ended = False
    last = 0
    with path.open("rb") as stream:
        for i, line in enumerate(iter(lambda: stream.readline(65537), b"")):
            require(len(line) <= 65536 and not ended, "oversized or trailing observation")
            sha.update(line)
            row = parse(line)
            require(type(row) is dict and integer(row.get("seq")) == i, "frame sequence gap")
            ns = integer(row.get("ns"))
            require(last <= ns <= cell["duration_ns"], "time outside capture")
            last = ns
            if i == 0:
                fields(row, "seq ns op run role lock_sha256 binary_sha256 device")
                require(json.dumps(row["device"], sort_keys=True) == json.dumps(cell["device"], sort_keys=True),
                        "observed device drift")
                require(ns == 0 and row["op"] == "start"
                        and all(row[k] == run[k] for k in ("run", "role", "lock_sha256"))
                        and row["binary_sha256"] == selected["binary"], "unbound observation")
            elif row.get("op") == "end":
                fields(row, "seq ns op frames losses inputs_sha256")
                require(ns == cell["duration_ns"] and integer(row["frames"], 1) == i - 1
                        and integer(row["losses"]) == 0, "incomplete frame observations")
                require(row["inputs_sha256"] == cell["files"]["inputs"], "input replay drift")
                ended = True
            else:
                fields(row, "seq ns op actual")
                settings(row["actual"], False)
                require(row["op"] == "frame" and row["actual"] == wanted, f"frame {i} settings drift")
    require(ended, "missing end guard")
    return sha.hexdigest(), i - 1


def verify(lock_path, run_path):
    data = lock_path.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    lock, run = parse(data), parse(run_path.read_bytes())
    fields(lock, "schema builds " + COMMON + (" anvil" if "anvil" in lock else ""))
    fields(run, "schema run role build lock_sha256 observations " + COMMON)
    require(lock["schema"] == "horizon-workload-lock-1" and run["schema"] == "horizon-replay-1"
            and run["lock_sha256"] == digest, "wrong workload lock")
    name(run["run"])
    root = run_path.resolve().parent
    role = run["role"]
    require(role in ("base", "candidate") and role in lock["builds"], "unplanned build")
    selected = build(root, run["build"])
    require(selected == lock["builds"][role], "binary, source or commit drift")
    cell = common(root, run)
    require(("anvil" in cell) == ("anvil" in lock), "wrong saved coverage lock")
    for k, v in cell.items():
        require(json.dumps(v, sort_keys=True) == json.dumps(lock[k], sort_keys=True), "workload drift in " + k)
    trace, frames = observation(local(root, run["observations"]), run, selected, cell)
    return dict(run=run["run"], role=role, cell=cell["cell"], frames=frames, lock_sha256=digest,
                binary_sha256=selected["binary"], observation_sha256=trace, cache=cell["cache"])


def compare(lock_path, left, right, contrast=False):
    a, b = verify(lock_path, left), verify(lock_path, right)
    require(a["lock_sha256"] == b["lock_sha256"], "lock changed during comparison")
    require(a["run"] != b["run"] and a["observation_sha256"] != b["observation_sha256"],
            "repeated run or observation")
    require((a["role"] != b["role"]) == contrast, "expected contrast" if contrast else "expected repeat")
    return dict(mode="contrast" if contrast else "repeat", runs=[a, b])


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    freeze_cmd = commands.add_parser("freeze")
    freeze_cmd.add_argument("spec", type=Path)
    freeze_cmd.add_argument("lock", type=Path)
    verify_cmd = commands.add_parser("verify")
    verify_cmd.add_argument("lock", type=Path)
    verify_cmd.add_argument("run", type=Path)
    pair = commands.add_parser("compare")
    pair.add_argument("lock", type=Path)
    pair.add_argument("left", type=Path)
    pair.add_argument("right", type=Path)
    pair.add_argument("--contrast", action="store_true")
    args = parser.parse_args(argv)
    try:
        if args.action == "freeze":
            result = dict(lock_sha256=freeze(args.spec, args.lock))
        elif args.action == "verify":
            result = verify(args.lock, args.run)
        else:
            result = compare(args.lock, args.left, args.right, args.contrast)
    except (OSError, ValueError, TypeError, KeyError, RuntimeError, sqlite3.Error, struct.error) as exc:
        parser.error(str(exc))
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
