#!/usr/bin/env python3
"""Freeze all parity IDs, capture fresh local runs, reconcile across hosts.

    python3 tools/parity_inventory.py plan > plan.json
    python3 tools/parity_inventory.py run plan.json > host-a.json
    python3 tools/parity_inventory.py run plan.json --only food datafix > host-b.json
    python3 tools/parity_inventory.py check plan.json host-a.json host-b.json

Copy the same plan to each trusted host. Use independent, idle checkouts.
Only 'run' launches tools/parity.py. It needs the pinned, locally prepared
references. Each host runs locally, without the runner's remote dispatch.
A host exclusion must be covered elsewhere. Partial runs can fill gaps.
A failed or retried run stays visible even if another host passes.

'check' checks the submitted reports against this checkout. It does not
authenticate the collectors or establish that the harnesses cover all behavior.
"""
import argparse
import ast
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import uuid
import zipfile

if __package__:
    from . import lab, parity
else:
    import lab
    import parity


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON field {key}")
        result[key] = value
    return result


def load(path):
    return json.loads(Path(path).read_text(encoding="utf-8"), object_pairs_hook=unique)


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


def sources(root):
    """Pin source content, including local edits, without Git or prepared game files."""
    candidates = [root / name for name in ("Cargo.lock", "Cargo.toml", "research-lock.json", "native-hooks.json")]
    for folder in ("tools", "crates", "mods/horizon/src", "third_party", "xtask"):
        candidates.extend(p for p in (root / folder).rglob("*")
                          if p.suffix != ".pyc" and not {"target", "__pycache__", ".local"} & set(p.relative_to(root).parts))
    return digest({p.relative_to(root).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
                   for p in candidates if p.is_file()})


def inventory():
    root = parity.ROOT
    found = parity.harnesses()
    expected, shards = {}, {}
    for path in (root / "tools").glob("test_*_parity.py"):
        base = path.name.removeprefix("test_").removesuffix("_parity.py")
        # Independently inspect the declaration. If the runner loses its shard
        # parser, the evidence gate must not silently shrink the denominator.
        source = path.read_text(encoding="utf-8")
        declarations = []
        if "PARITY_SHARDS" in source:
            for node in ast.parse(source).body:
                if isinstance(node, (ast.Assign, ast.AnnAssign)):
                    targets = node.targets if isinstance(node, ast.Assign) else [node.target]
                    if any(isinstance(t, ast.Name) and t.id == "PARITY_SHARDS" for t in targets):
                        declarations.append(ast.literal_eval(node.value))
        count = declarations[0] if declarations else 1
        require(len(declarations) <= 1 and type(count) is int and count >= 1 and base and "#" not in base,
                f"bad shard count or name in {path}")
        for i in range(1, count + 1):
            name = base if count == 1 else f"{base}#{i}"
            expected[name] = path
            if count > 1:
                shards[name] = f"{i}/{count}"
    require(found and found == expected and all(parity.SHARDS.get(k) == v for k, v in shards.items()),
            "parity runner discovery disagrees with harness inventory or is empty")
    lock = load(root / "research-lock.json")["minecraft"]
    return {"schema": 1, "version": lock["version"], "sources_sha256": sources(root),
            "scripts": len(set(found.values())), "expected": sorted(expected), "shards": shards,
            "named_only": sorted(parity.named_only(parity.host_config()))}


def plan():
    return dict(inventory(), batch=uuid.uuid4().hex, created=int(time.time()))


def validate(plan_data):
    current = inventory()
    require(all(plan_data.get(k) == v for k, v in current.items()), "stale source or harness inventory")
    require(re.fullmatch("[0-9a-f]{32}", plan_data["batch"]) and
            0 < plan_data["created"] <= time.time(), "invalid batch or creation time")


def selection(plan_data, host, platform, only):
    """Apply platform and host exclusions to each shard. Include nightly-only scripts."""
    config = parity.host_config()
    if platform == sys.platform:
        skips = parity.platform_skips(config, host)
    else:
        skips = {} if platform == "linux" else dict(config.get("linux_only", {}))
        skips.update(config.get("hosts", {}).get(host, {}).get("exclude", {}))
    expected = plan_data["expected"]
    require(isinstance(only, list) and all(isinstance(n, str) for n in only), "bad --only selection")
    available = set(expected) | {parity.base_name(n) for n in expected}
    require(not set(only) - available, f"unknown harnesses {sorted(set(only) - available)}")
    requested = [n for n in expected if not only or n in only or parity.base_name(n) in only]
    skipped = {n: skips[parity.base_name(n)] for n in requested if parity.base_name(n) in skips}
    return [n for n in requested if n not in skipped], skipped


def references():
    config = load(parity.ROOT / "research-lock.json")
    lock = config["minecraft"]
    game = parity.LOCAL / "minecraft" / lock["version"]
    prepared = load(game / "prepared.json")
    require(prepared["version"] == load(game / "manifest.json")["id"] == lock["version"],
            "wrong prepared reference version")
    require(lab.manifest_accepted(config, lab.digest(game / "manifest.json", "sha1")), "wrong pinned manifest")
    for side in ("client", "server"):
        jar = game / "jars" / f"{side}.jar"
        reference = parity.ROOT / prepared["jars"][side]
        require(lab.digest(jar, "sha1") == lock[side + "_sha1"], f"wrong pinned {side} jar")
        if side == "server":
            with zipfile.ZipFile(jar) as archive:
                if "META-INF/versions.list" in archive.namelist():
                    (checksum, version, _), = lab.bundle_entries(archive, "META-INF/versions.list")
                    require(version == lock["version"] and lab.digest(reference, "sha256") == checksum,
                            "wrong prepared server jar")
                    continue
        require(reference.samefile(jar), f"wrong prepared {side} jar")
    for tool in ("java", "javac", "rustc"):
        require(shutil.which(tool), f"missing {tool}")
    return parity.environment_key(parity.Hasher({}))


def collect(plan_data, only, jobs=None):
    validate(plan_data)
    host = parity.HOST
    selected, skipped = selection(plan_data, host, sys.platform, only)
    require(selected, "no eligible harnesses on this host")
    environment = references()
    run = uuid.uuid4().hex
    cmd = [sys.executable, str(parity.ROOT / "tools/parity.py"), "--fresh", "--hosts", ""]
    if jobs is not None:
        require(jobs > 0, "jobs must be positive")
        cmd.extend(["--jobs", str(jobs)])
    cmd.extend(selected if only else ["--all"])
    start = int(time.time())
    with tempfile.TemporaryDirectory() as scratch:
        env = dict(os.environ, PARITY_RUN_ID=run, PARITY_JAVA_CACHE="0",
                   HORIZON_LAUNCHER_NO_SELF_UPDATE="1", HORIZON_NO_AUDIO="1", HORIZON_NO_DISCORD="1")
        # LocalExecutor assigns a separate clean game home per harness.
        env.pop("HORIZON_HOME", None)
        for var in ("HORIZON_LAUNCHER_HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME",
                    "HORIZON_LAUNCHER_TRASH", "HORIZON_LAUNCHER_CLIPBOARD", "HORIZON_LAUNCHER_DESKTOP"):
            path = Path(scratch) / var
            if var.endswith("HOME"):
                path.mkdir()
            env[var] = str(path)
        result = subprocess.run(cmd, cwd=parity.ROOT, env=env, text=True, stdout=subprocess.PIPE)
    print(result.stdout, file=sys.stderr)
    end = int(time.time())
    marker = parity.STATE_DIR / "last-run.json"
    state = parity.load_state()["harnesses"]
    # Fresh cache: stale() may import a shared pass. Never use that side effect as evidence.
    hasher = parity.Hasher({})
    records = {}
    for name in selected:
        record = state.get(name, {})
        row = {k: record[k] for k in ("host", "status", "key", "shared", "retried", "flaky") if k in record}
        # The structure harnesses return success when their mod oracles are
        # absent. Preserve only a digest and the skip signal, never log content.
        log = parity.STATE_DIR / "logs" / f"{name}.log"
        if log.is_file():
            checksum, skipped_run = hashlib.sha256(), False
            with log.open("rb") as stream:
                for line in stream:
                    checksum.update(line)
                    skipped_run |= line.lstrip().startswith(b"SKIP:")
            row.update(log_sha256=checksum.hexdigest(), skipped_run=skipped_run)
        deps = record.get("dependencies", [])
        if f"tools/test_{parity.base_name(name)}_parity.py" in deps:
            row["current_key"] = parity.key(record, hasher, environment)
        if record.get("finished"):
            row["finished"] = int(time.mktime(time.strptime(record["finished"], "%Y-%m-%dT%H:%M:%S")))
        records[name] = row
    validate(plan_data)
    require(references() == environment, "reference or toolchain changed during run")
    return {"plan": digest(plan_data), "run": run, "host": host, "platform": sys.platform,
            "start": start, "end": end, "only": only, "skipped": skipped, "selected": selected,
            "environment": environment, "fresh": True, "returncode": result.returncode,
            "marker": load(marker) if marker.exists() else None,
            "passes": re.findall(r"^PASS (\S+) \d+s$", result.stdout, re.M),
            "failures": re.findall(r"^FAIL (\S+)", result.stdout, re.M), "records": records}


def review(plan_data, report):
    host, platform = report["host"], report["platform"]
    require(isinstance(host, str) and host and isinstance(platform, str) and platform
            and report["plan"] == digest(plan_data), "unrelated report")
    selected, skipped = selection(plan_data, host, platform, report["only"])
    require(selected and selected == report["selected"] and skipped == report["skipped"],
            f"host selection or exclusions changed on {host}")
    require(re.fullmatch("[0-9a-f]{32}", report["run"]) and
            re.fullmatch("[0-9a-f]{64}", report["environment"]), "invalid run or environment")
    start, end = report["start"], report["end"]
    require(type(start) is int and type(end) is int and plan_data["created"] <= start <= end <= time.time(),
            "run outside the batch window")
    require(isinstance(report["records"], dict) and isinstance(report["passes"], list)
            and isinstance(report["failures"], list) and type(report["returncode"]) is int, "invalid runner results")
    issues = []
    if report["returncode"] != 0 or report["marker"] != {"run": report["run"], "failed": []}:
        issues.append("failed or missing runner completion")
    if report["fresh"] is not True or report["failures"]:
        issues.append("reused results or recorded failures")
    counts = Counter(report["passes"])
    if set(counts) - set(selected) or set(report["records"]) - set(selected):
        issues.append("unexpected result IDs")
    completed = []
    for name in selected:
        row = report["records"].get(name, {})
        finished, key = row.get("finished"), row.get("key")
        if counts[name] != 1 or row.get("status") != "pass" or row.get("host") != host:
            issues.append(f"{name}: missing, duplicate, failed or wrong host")
        elif row.get("skipped_run") is not False or not re.fullmatch("[0-9a-f]{64}", row.get("log_sha256", "")):
            issues.append(f"{name}: harness skipped or missing log")
        elif row.get("shared") or row.get("retried") or row.get("flaky"):
            issues.append(f"{name}: shared or retried")
        elif (type(finished) is not int or not start <= finished <= end or not isinstance(key, str)
              or not re.fullmatch("[0-9a-f]{64}", key) or key != row.get("current_key")):
            issues.append(f"{name}: stale or unkeyed")
        else:
            completed.append(name)
    return issues, completed


def reconcile(plan_data, reports):
    validate(plan_data)
    runs, covered, issues, exclusions = set(), set(), [], []
    for report in reports:
        require(report["run"] not in runs, "duplicate run")
        runs.add(report["run"])
        errors, completed = review(plan_data, report)
        issues.extend(f"{report['host']}: {error}" for error in errors)
        exclusions.append({"host": report["host"], "skipped": report["skipped"]})
        if not errors:
            covered.update(completed)
    missing = sorted(set(plan_data["expected"]) - covered)
    return {"complete": not issues and not missing, "expected": len(plan_data["expected"]),
            "completed": sorted(covered), "missing": missing, "issues": issues, "hosts": exclusions}


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="action", required=True)
    commands.add_parser("plan")
    run = commands.add_parser("run")
    run.add_argument("plan")
    run.add_argument("--only", nargs="+", default=[])
    run.add_argument("-j", "--jobs", type=int)
    check = commands.add_parser("check")
    check.add_argument("plan")
    check.add_argument("reports", nargs="*")
    args = parser.parse_args(argv)
    try:
        if args.action == "plan":
            result, ok = plan(), True
        elif args.action == "run":
            batch = load(args.plan)
            result = collect(batch, args.only, args.jobs)
            ok = not review(batch, result)[0]
        else:
            result = reconcile(load(args.plan), [load(path) for path in args.reports])
            ok = result["complete"]
        print(json.dumps(result, indent=2, sort_keys=True))
        return 0 if ok else 1
    except (OSError, ValueError, TypeError, KeyError, OverflowError, AttributeError, SyntaxError, zipfile.BadZipFile) as error:
        print(f"parity inventory: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
