#!/usr/bin/env python3
"""Compare two stamped native hook catalogs and optionally check named mixin bindings.

    python3 tools/mod_compat_audit.py OLD.json [native-hooks.json] [--mixin horizon-mixin.toml]

Python 3.11+. Exit 0 for no catalog break, 1 for incompatible declarations, 2 for invalid inputs,
3 for changes needing review. Pending fragments, Rust signatures, dispatch timing,
serialization, and client/server behavior require separate tests.
"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import sys
import tomllib


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key {key!r}")
        result[key] = value
    return result


def identifier(value):
    return isinstance(value, str) and re.fullmatch(r"[a-zA-Z_][a-zA-Z_0-9]*", value)


def version(value):
    return type(value) is int and 0 < value <= 0xFFFFFFFF


def catalog(path):
    raw = path.read_bytes()
    data = json.loads(raw, object_pairs_hook=unique)
    require(isinstance(data, dict) and set(data) == {"hooks", "helpers"},
            f"{path} needs hooks and helpers arrays")
    entries = {}
    for group, rows in data.items():
        require(isinstance(rows, list), f"{path} {group} must be an array")
        for i, row in enumerate(rows):
            place = f"{path} {group}[{i}]"
            require(isinstance(row, dict) and identifier(row.get("name")), f"{place} invalid name")
            name = row["name"]
            place += f" {name}"
            require((group, name) not in entries, f"{place} duplicate name")
            target = row.get("target")
            require(isinstance(target, str) and re.fullmatch(r"[^\s]+::native_\w+", target),
                    f"{place} invalid target")
            if group == "hooks":
                require(target.endswith(f"::native_{name}"), f"{place} wrong target method")
                require(version(row.get("version")), f"{place} invalid version")
                require(row.get("side", "both") in ("client", "server", "both"), f"{place} invalid side")
                require(type(row.get("cancellable", False)) is bool, f"{place} invalid cancellable")
                require(isinstance(row.get("neoforge", ""), str), f"{place} invalid neoforge")
                api = row.get("mod_api")
                require(isinstance(api, dict) and (
                    api == {"contract": "listen"} or
                    (set(api) == {"contract", "out"} and identifier(api["out"]) and
                     api["contract"] in ("collect", "replace", "cancel"))), f"{place} invalid mod_api")
                fields = {"version", "side", "cancellable", "neoforge"}
            else:
                if "receiver" in row:
                    require(identifier(row["receiver"]) and name.startswith(row["receiver"] + "_"),
                            f"{place} invalid receiver")
                require(row.get("mod_api", {}) == {}, f"{place} unknown helper mod_api")
                fields = {"receiver"}
            unknown = row.keys() - fields - {"name", "target", "mod_api"}
            require(not unknown, f"{place} unknown fields {sorted(unknown)}")
            entries[group, name] = row
    return entries, {"sha256": hashlib.sha256(raw).hexdigest(), **{k: len(v) for k, v in data.items()}}


def binding(hook):
    return f'hook = "{hook["name"]}"\nhook_version = {hook["version"]}'


def mixin(path, old, new, report):
    raw = path.read_bytes()
    items = tomllib.loads(raw.decode("utf-8")).get("injection")
    require(isinstance(items, list) and items, f"{path} needs [[injection]] entries")
    report["mixin"] = {"sha256": hashlib.sha256(raw).hexdigest(), "injections": len(items)}
    targets = {row["target"]: row for (kind, _), row in old.items() if kind == "hooks"}
    ids = set()
    for item in items:
        require(isinstance(item, dict) and isinstance(item.get("id"), str)
                and item["id"] and item["id"] not in ids, f"{path} missing or duplicate injection ID")
        ids.add(item["id"])
        key = {"injection": item["id"]}
        if "target" in item:
            target = item["target"]
            require(isinstance(target, str) and target and not {"hook", "hook_version"} & item.keys(),
                    f"{path} {key} ambiguous injection")
            prior = targets.get(target)
            if not prior:
                report["review"].append(dict(key, raw_target=target, reason="outside baseline catalog"))
            elif new.get(("hooks", prior["name"]), {}).get("target") != target:
                report["breaking"].append(dict(key, raw_target=target, reason="raw target moved or removed",
                                               previous_binding=binding(prior)))
            continue
        name = item.get("hook")
        requested = item.get("hook_version")
        require(identifier(name) and version(requested), f"{path} {key} invalid hook or hook_version")
        hook = new.get(("hooks", name))
        if not hook or hook["version"] != requested:
            report["breaking"].append(dict(key, name=name, required=requested,
                                           available=hook["version"] if hook else None,
                                           reason="E_HOOK_VERSION" if hook else "E_HOOK_UNKNOWN"))


def compare(previous, candidate, manifest=None):
    old, before = catalog(previous)
    require(old, f"{previous} empty baseline catalog")
    new, after = catalog(candidate)
    report = dict(schema=1, scope="stamped declarations only", previous=before, candidate=after,
                  added=[], breaking=[], review=[])
    for group, name in sorted(old.keys() | new.keys()):
        prior = old.get((group, name))
        current = new.get((group, name))
        key = {"group": group, "name": name}
        if not prior:
            report["added"].append(dict(key, declaration=current))
        elif not current:
            report["breaking"].append(dict(key, reason="removed", restore=prior))
        else:
            for field in sorted(prior.keys() | current.keys()):
                if prior.get(field) == current.get(field):
                    continue
                change = dict(key, field=field, before=prior.get(field), after=current.get(field))
                if field in {"target", "neoforge"} or field not in prior or (group == "helpers" and field == "mod_api"):
                    if field == "target" and group == "hooks" and all(
                            prior.get(k) == current.get(k) for k in ("version", "mod_api", "side", "cancellable")):
                        change["named_binding"] = binding(current)
                    report["review"].append(change)
                else:
                    change["repair"] = "Retain the existing declaration and add the new contract under a fresh name."
                    report["breaking"].append(change)
    if manifest:
        mixin(manifest, old, new, report)
    return report


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("previous", type=Path)
    parser.add_argument("candidate", type=Path, nargs="?", default=Path(__file__).resolve().parents[1] / "native-hooks.json")
    parser.add_argument("--mixin", type=Path)
    args = parser.parse_args(argv)
    try:
        report = compare(args.previous, args.candidate, args.mixin)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(json.dumps(report, sort_keys=True, indent=2))
    return 1 if report["breaking"] else 3 if report["review"] else 0


if __name__ == "__main__":
    sys.exit(main())
