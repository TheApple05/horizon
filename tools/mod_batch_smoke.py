"""Exercise the real launcher CLI using only generated file-URL browser packages.

python3 -m tools.mod_batch_smoke launcher/target/debug/horizon-launcher
"""

import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import time
import zipfile

from . import lab, mod_save_probe


def check(ok, message):
    if not ok:
        raise ValueError(message)


def release(root, count, version):
    projects = []
    for i in range(count):
        name = f"sample_{i}"
        path = root / f"{name}-{version}.hmod"
        with zipfile.ZipFile(path, "w") as archive:
            archive.writestr(
                zipfile.ZipInfo("horizon-mod.toml"),
                f'id="{name}"\nname="{name}"\nversion="{version}"\napi="0.2"\nside="both"\n'
                'capabilities=["registries"]\n',
            )
            archive.writestr(
                zipfile.ZipInfo(f"data/{name}/worldgen/biome/meadow.json"),
                json.dumps(dict(temperature=0.5 if version == "1.0.0" else 0.8)),
            )
        file = dict(
            name=path.name, url=path.as_uri(), size=path.stat().st_size, sha256=lab.digest(path, "sha256")
        )
        offer = dict(
            version=version, api="0.2", game="26.3", capabilities=["registries"], side="both", file=file
        )
        projects.append(
            dict(
                id=name,
                kind="mod",
                name=name,
                summary="Fixture",
                license="MIT",
                source="https://example.invalid/" + name,
                versions=[offer],
            )
        )
    (root / "index.json").write_text(json.dumps(dict(schema=1, projects=projects)))
    return path


def run(binary, count, root):
    base = root / "game"
    instance = ["--instance", "pack:fixture"] if count == 1 else []
    game = base / "horizon-packs" / "fixture" / "home" if instance else base
    game.mkdir(parents=True)
    if instance:
        record = game.parent / "pack.json"
        pack = dict(id="fixture", name="Fixture", version="1.0.0", sha256="1" * 64, mods=[])
        record.write_text(json.dumps(pack))
    env = lab.game_env(
        HORIZON_HOME=base,
        HORIZON_MOD_INDEX=root / "index.json",
        HORIZON_LAUNCHER_HOME=root / "launcher",
        HORIZON_TELEMETRY_URL="off",
        XDG_DATA_HOME=root / "data",
        XDG_CONFIG_HOME=root / "config",
        HORIZON_LAUNCHER_TRASH=root / "trash",
        HORIZON_LAUNCHER_CLIPBOARD=root / "clipboard",
        HORIZON_LAUNCHER_DESKTOP=root / "desktop",
        HORIZON_DISCORD_IPC_DIR="",
    )
    for name in ("launcher", "data", "config"):
        (root / name).mkdir()
    timings = {}
    world = game / "saves" / "fixture"
    expected = None

    def invoke(group, *args, success=True, command="mods"):
        begin = time.monotonic_ns()
        result = subprocess.run(
            [str(binary), command, *args, *instance], env=env, cwd=root, capture_output=True, text=True, timeout=90
        )
        timings[group] = timings.get(group, 0) + time.monotonic_ns() - begin
        check(result.returncode == (0 if success else 1), (group, result.returncode, result.stderr[:500]))
        if expected is not None and command == "mods":
            mod_save_probe.verify(world, expected)
        return result.stdout if success else result.stderr

    def snapshot():
        return {p.name: lab.digest(p, "sha256") for p in (game / "horizon-mods").iterdir() if p.is_file()}

    release(root, count, "1.0.0")
    for i in range(count):
        invoke("install", "install", "--source", "horizon", f"sample_{i}")
    invoke("disable", "disable", "sample_0")
    flags = game / "horizon-mods.txt"
    settings = flags.read_bytes()
    check(b"mod.sample_0:true" not in settings, "disable failed")
    manifest = game / "mod-browser.json"
    before = manifest.read_bytes()
    packages = snapshot()
    check(len(packages) == count, "incomplete setup")
    expected, previous = mod_save_probe.advance(world, invoke, 0, count > 1)
    original_save = expected
    index = root / "index.json"
    first = json.loads(index.read_text())
    bad = release(root, count, "2.0.0")
    latest_only = index.read_bytes()
    catalog = json.loads(latest_only)
    for new, old in zip(catalog["projects"], first["projects"], strict=True):
        new["versions"].extend(old["versions"])
    index.write_text(json.dumps(catalog))
    original = bad.read_bytes()
    bad.write_bytes(b"X" + original[1:])
    check(invoke("check", "update", "--check").count("2.0.0") == count, "incomplete offer")
    failure = invoke("corrupt", "update", success=False)
    check("checksum" in failure or "SHA-256" in failure, "wrong failure")
    check(
        packages == snapshot() and before == manifest.read_bytes() and flags.read_bytes() == settings,
        "corruption changed active files",
    )
    bad.write_bytes(original)
    config = invoke("opt_in", "undo", "--limit-mib", "1", "--json")
    check(json.loads(config) == {"limit_mib": 1}, "wrong per-instance backup limit")
    invoke("retry", "update")
    installed = json.loads(manifest.read_text())["entries"]
    check(len(installed) == count and all(e["version"] == "2.0.0" for e in installed), "wrong versions")
    after = snapshot()
    check(len(after) == count and not (set(packages.values()) & set(after.values())), "mixed generation")
    check(settings == flags.read_bytes(), "disabled state changed")
    check(invoke("recheck", "update", "--check").count("up to date") == count, "stale updates")
    # A new process must undo without downloading the originals. An edited file
    # or a newly revoked old digest must prevent any part of the batch moving.
    current = manifest.read_bytes()
    expected, progress = mod_save_probe.advance(world, invoke, 1, count > 1)
    for source in root.glob("*.hmod"):
        source.unlink()

    def refuse(group):
        expected = snapshot()
        failure = invoke(group, "undo", success=False)
        check(snapshot() == expected and manifest.read_bytes() == current, group)
        check(flags.read_bytes() == settings, "failed undo changed disabled state")
        return failure

    active = game / installed[-1]["file"]
    payload = active.read_bytes()
    active.write_bytes(b"X" + payload[1:])
    refuse("edited")
    active.write_bytes(payload)
    index.write_bytes(latest_only)
    refuse("missing_version")
    old = first["projects"][-1]
    revoked = dict(id=old["id"], sha256=old["versions"][0]["file"]["sha256"], reason="Withdrawn")
    index.write_text(json.dumps(dict(catalog, revoked=[revoked])))
    check("Withdrawn" in refuse("revoked"), "missed registry revocation")
    invoke("cache_revocation", "update", "--check")
    index.unlink()
    check("Withdrawn" in refuse("offline_revoked"), "missed cached revocation")
    index.write_text(json.dumps(catalog))
    invoke("refresh", "update", "--check")
    index.unlink()
    if instance:
        for group, pin in [("pinned", "sample_0 2.0.0"), ("malformed_pin", "missing_version")]:
            record.write_text(json.dumps(dict(pack, mods=[pin])))
            check("pack.json" in refuse(group), group)
        record.write_text(json.dumps(dict(pack, mods=["unrelated 3.0.0"])))
    check(json.loads(invoke("undo", "undo", "--json")) == {"undone": True}, "missing offline undo")
    invoke("consumed", "undo", success=False)
    check(packages == snapshot() and before == manifest.read_bytes(), "wrong restoration")
    check(flags.read_bytes() == settings, "undo changed disabled state")
    mod_save_probe.verify_listing(invoke, 1, expected)
    mod_save_probe.verify(world, expected)
    mod_save_probe.verify_backup(previous, original_save)
    mod_save_probe.verify_backup(progress, expected)
    return dict(
        packages=count, ns=timings, corrupt_download="unchanged", retry="updated", disabled="preserved",
        edited="refused", missing_version="refused", revoked="refused", offline_revoked="refused",
        offline_undo="restored", repeat="refused", save="preserved", world_backups=2,
    )


def pack_updates(binary, root):
    """Test the selection the game reads, including an undo to an aliased release."""
    game = root / "game"
    game.mkdir()
    index = root / "registry.json"
    env = lab.game_env(
        HORIZON_HOME=game,
        HORIZON_MOD_INDEX=index,
        HORIZON_LAUNCHER_HOME=root / "launcher",
        HORIZON_TELEMETRY_URL="off",
        XDG_DATA_HOME=root / "data",
        XDG_CONFIG_HOME=root / "config",
        HORIZON_LAUNCHER_TRASH=root / "trash",
        HORIZON_LAUNCHER_CLIPBOARD=root / "clipboard",
        HORIZON_LAUNCHER_DESKTOP=root / "desktop",
        HORIZON_DISCORD_IPC_DIR="",
    )

    def invoke(*args, ok=True):
        result = subprocess.run(
            [str(binary), *args], cwd=root, env=env, capture_output=True, text=True, timeout=60
        )
        check((result.returncode == 0) == ok, (args, result.stderr))
        return result.stdout

    def offer(i):
        version = f"{i}.0.0"
        path = root / f"river-{i}.zip"
        with zipfile.ZipFile(path, "w") as z:
            meta = dict(pack=dict(pack_format=48, description=version))
            z.writestr(zipfile.ZipInfo("pack.mcmeta"), json.dumps(meta))
        file = dict(
            name=path.name, size=path.stat().st_size, url=path.as_uri(), sha256=lab.digest(path, "sha256")
        )
        return dict(version=version, api="48", game="26.3", file=file)

    def publish(*versions):
        project = dict(
            id="river", name="River", kind="resourcepack", summary="Fixture", license="MIT",
            source="https://example.invalid/river", versions=versions,
        )
        index.write_text(json.dumps(dict(schema=1, projects=[project])))

    options = game / "options.txt"
    manifest = game / "mod-browser.json"

    def inspect(want, settings):
        [pack] = json.loads(invoke("packs", "list", "--json"))
        [entry] = json.loads(manifest.read_bytes())["entries"]
        check(pack["enabled"] and pack["file"] == "river-1.zip", "lost pack selection")
        path = game / "resourcepacks" / pack["file"]
        check(path == game / entry["file"] and entry["version"] == want["version"], "wrong release")
        check(lab.digest(path, "sha256") == want["file"]["sha256"], "wrong pack bytes")
        check(options.read_bytes() == settings, "changed player preferences")

    first, second, third = map(offer, (1, 2, 3))
    publish(first)
    invoke("mods", "install", "--source", "horizon", "river")
    invoke("packs", "on", "river-1.zip")
    settings = options.read_bytes()
    inspect(first, settings)
    invoke("mods", "undo", "--limit-mib", "1")
    publish(second, first)
    invoke("mods", "update")
    inspect(second, settings)
    publish(third, second, first)
    invoke("mods", "install", "--source", "horizon", "river")
    inspect(third, settings)
    current = manifest.read_bytes()
    invoke("mods", "install", "--source", "horizon", "river")
    inspect(third, settings)
    check(manifest.read_bytes() == current, "reinstall dropped the backup generation")
    # Keeping the old filename requires an entry for it in this same project's index.
    publish(third, second)
    invoke("mods", "undo", ok=False)
    check(manifest.read_bytes() == current, "undo accepted an undocumented filename")
    inspect(third, settings)
    index.unlink()
    for path in root.glob("*.zip"):
        path.unlink()
    settings += b"lang:fr_fr\n"
    options.write_bytes(settings)
    invoke("mods", "undo")
    inspect(second, settings)
    return dict(updates=2, undocumented_name="refused", selection="preserved", offline_undo="restored")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    for count in (1, 10, 100):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            if count == 10:
                # Path.as_uri escapes spaces, Unicode and the literal percent sign.
                root /= "Local registry 雪 + # %20"
                root.mkdir()
            row = run(binary, count, root)
            if count == 1:
                with tempfile.TemporaryDirectory() as packs:
                    row["resource_pack"] = pack_updates(binary, Path(packs).resolve())
            print(
                json.dumps(dict(row, binary=lab.digest(binary, "sha256"), source="synthetic local CLI")),
                flush=True,
            )


if __name__ == "__main__":
    main()
