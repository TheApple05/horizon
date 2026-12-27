"""Explain a launcher preparation against the pinned CI digest without changing either.

Run python3 -B -m tools.prepare_output_explain --help from a trusted checkout.
This read-only diagnostic is separate from tools/prepare_output.py check.
"""
import argparse
from collections import Counter
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import zipfile

if __package__:
    from . import prepare_output as strict
else:
    import prepare_output as strict


# Only the observed 26.3 subset of the optional imports in sounds.rs.
# A path alone never authorizes a projection. Check the JAR and index too.
REPLACEMENTS = {f"minecraft/textures/gui/title/background/panorama_{face}.png"
                for face in (*range(6), "overlay")} | {"minecraft/font/include/unifont.json"}
ADDITIONS = {"minecraft/font/include/unifont_pua.json", "minecraft/font/unifont.zip",
             "minecraft/font/unifont_jp.zip", "minecraft/font/unifont_pua.zip",
             "minecraft/resourcepacks/programmer_art.zip", "minecraft/resourcepacks/high_contrast.zip"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON field")
    return obj


def parse(data):
    obj = json.loads(data, object_pairs_hook=unique)
    require(type(obj) is dict, "expected a JSON object")
    return obj


def read(path):
    require(path.is_file() and not path.is_symlink(), f"missing or linked file {path.name}")
    return path.read_bytes()


def sha1(data):
    return hashlib.sha1(data).hexdigest()


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def references(args, manifest):
    lock = parse(read(strict.ROOT / "research-lock.json"))["minecraft"]
    version_bytes = read(args.version_json)
    version_hash = sha1(version_bytes)
    require(version_hash in [lock["manifest_sha1"], *lock.get("accepted_manifest_sha1", [])],
            "unrecognized version JSON")
    version = parse(version_bytes)
    require(version["id"] == lock["version"] == manifest["minecraft"], "wrong Minecraft version")
    for side in ("client", "server"):
        require(version["downloads"][side]["sha1"] == lock[side + "_sha1"], f"wrong {side} pin")
    client = read(args.client_jar)
    require(sha1(client) == lock["client_sha1"] and sha256(client) == manifest["client_sha256"],
            "client JAR differs from the lock or preparation")

    index = read(args.asset_index)
    index_hash = sha1(index)
    require(index_hash in [version["assetIndex"]["sha1"], *lock.get("accepted_asset_index_sha1", [])],
            "unrecognized asset index")
    require(index == read(args.resources / "asset-index.json"), "prepared asset index differs")
    objects = parse(index)["objects"]
    required = REPLACEMENTS | ADDITIONS
    require(type(objects) is dict and required <= objects.keys(), "missing required indexed assets")
    selected = {"assets/" + name: objects[name] for name in required}
    return client, selected, dict(minecraft=lock["version"], manifest_sha1=version_hash,
                                  asset_index_sha1=index_hash, client_sha1=lock["client_sha1"])


def files(root):
    def fail(error):
        raise error

    for here, dirs, names in os.walk(root, onerror=fail):
        for name in dirs + names:
            path = Path(here) / name
            require(not path.is_symlink() and not getattr(path, "is_junction", lambda: False)(),
                    f"linked resource {name}")
        for name in names:
            rel = (Path(here) / name).relative_to(root).as_posix()
            if not strict.skipped(rel):
                yield rel


def project(args, raw):
    root = args.resources
    manifest_bytes = read(root / strict.MANIFEST)
    manifest = parse(manifest_bytes)
    client, selected, pins = references(args, manifest)
    tags = read(root / "block-tags.json")
    parse(tags)
    require(sha256(tags) == manifest["block_tags_sha256"], "stale block tag hash")
    lf = tags.replace(b"\r\n", b"\n")
    require(b"\r" not in lf and (lf == tags or lf.replace(b"\n", b"\r\n") == tags),
            "inconsistent block tag line endings")
    manifest["block_tags_sha256"] = sha256(lf)

    # Keep the original ordering and canonicalization. Recompute the strict
    # digest in the same pass as the projection to detect a changing source.
    observed, projected = hashlib.sha256(), hashlib.sha256()
    replaced, added = [], []
    paths = sorted(files(root))
    require(selected.keys() <= set(paths), "incomplete indexed panorama, font or resource pack")
    with zipfile.ZipFile(io.BytesIO(client)) as jar:
        names = Counter(name.casefold() for name in jar.namelist())
        for rel in paths:
            data = read(root / rel)
            digest = sha256(strict.canonical(rel, data))
            observed.update(f"{rel}\0{digest}\n".encode())
            if rel == strict.MANIFEST:
                require(data == manifest_bytes, "manifest changed during scan")
                digest = sha256(strict.canonical(rel, json.dumps(manifest).encode()))
            elif rel == "block-tags.json":
                require(data == tags, "tags changed during scan")
            elif rel in selected:
                entry = selected[rel]
                require(type(entry["size"]) is int and entry["size"] == len(data)
                        and sha1(data) == entry["hash"], f"unverified indexed asset {rel}")
                if rel.removeprefix("assets/") in ADDITIONS:
                    require(names[rel.casefold()] == 0, f"unexpected JAR member {rel}")
                    added.append(rel)
                    continue
                require(names[rel.casefold()] == 1, f"missing or ambiguous JAR member {rel}")
                original = jar.read(rel)
                if original != data:
                    replaced.append(rel)
                    digest = sha256(strict.canonical(rel, original))
            projected.update(f"{rel}\0{digest}\n".encode())
    require((observed.hexdigest(), len(paths)) == raw, "preparation changed during scan")
    return dict(pins=pins, projected_digest=projected.hexdigest(), projected_files=len(paths) - len(added),
                block_tags_crlf=lf != tags, jar_replacements=replaced, index_additions=added)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("resources", type=Path, help="closed launcher preparation")
    parser.add_argument("--version-json", required=True, type=Path, help="pinned launcher version JSON")
    parser.add_argument("--client-jar", required=True, type=Path, help="pinned client JAR")
    parser.add_argument("--asset-index", required=True, type=Path, help="index used for these imports")
    args = parser.parse_args(argv)
    report = dict(diagnostic_only=True, status="UNVERIFIED", raw_match=None, projected_match=None)
    try:
        versions = strict.parse_versions(read(strict.ROOT / strict.VERSIONS).decode())
        match = strict.CONSTANT.search(read(strict.ROOT / strict.LIB).decode())
        issues = strict.problems(versions, int(match.group(1)) if match else None)
        require(not issues, ", ".join(issues))
        version, expected = versions[-1]
        args.resources = args.resources.resolve(strict=True)
        parse(read(args.resources / strict.MANIFEST))
        raw = strict.digest(args.resources)
        report.update(output_version=version, expected_digest=expected,
                      raw_digest=raw[0], raw_files=raw[1], raw_match=raw[0] == expected)
        report.update(project(args, raw))
        report["projected_match"] = report["projected_digest"] == expected
        report["status"] = "PROJECTED_MATCH" if report["projected_match"] else "UNEXPLAINED"
    except (OSError, ValueError, TypeError, KeyError, zipfile.BadZipFile, RecursionError) as error:
        report["error"] = str(error)
    print(json.dumps(report, indent=2, sort_keys=True))
    return {"PROJECTED_MATCH": 0, "UNEXPLAINED": 1, "UNVERIFIED": 2}[report["status"]]


if __name__ == "__main__":
    sys.exit(main())
