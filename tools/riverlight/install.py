"""Build Horizon's native Riverlight packs from the official 1.0 release (Python 3.11+)."""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import stat
import struct
import tomllib
from tempfile import TemporaryDirectory
from zipfile import BadZipFile, ZipFile, ZipInfo
import zlib


ROOT = Path(__file__).resolve().parents[2] / "riverlight"
MATERIALS = "RiverlightMaterials-1.0.zip"
COMPLETE_SHA = "1f63ece44f8a6be3ba0bc9260df9e15943afb985db381db35e6155ea7a64a01c"
MATERIALS_SHA = "742e2b424995338c9327d38d7f889709884eafefeda492d857c51b67edf1f972"
TEXTURES = {
    "crag.png": "eed80966f7ed020811a80774258c8bcf0e4db31772b4ae40c7c8bdb87ce54390",
    "sky.png": "9f855185646e93e1112d7507b639ae21ec48650753859d04f34476f283d0be77",
    "sky_scattering.png": "3323589bae3954367f0258c17da37b60d0424f8d941da3325a7766864ceb6ee5",
    "spectrum.png": "b34cf9c517d73cc79b01d89b95d9790e3d4dfc8b28f3af534dc7077136e0c364",
    "strata.png": "6575e2994fabfee9e712671e6f54e5a7fb6e9928dac87276465b8d06d0b50a13",
    "strata_n.png": "495f985745b2f9afefbba046f59174d1f82bc781525cb1853a524047fc493cee",
    "waves.png": "e6eca70d6acbf408f7c42d987f17b4f09da52a9e8af9b74baa04c669a71fe030",
}
# crates/horizon-core/src/version.rs, Minecraft 26.4.1
PACK_FORMAT = [104, 0]
SHADER = Path("shaderpacks/Riverlight")
RESOURCE = Path("resourcepacks/Riverlight-Materials.zip")
RECEIPT = Path(".riverlight-install.json")


def check_digest(stream, expected, name):
    if hashlib.file_digest(stream, "sha256").hexdigest() != expected:
        raise ValueError(f"SHA-256 mismatch for {name}. Use the official Riverlight 1.0 release.")
    stream.seek(0)


def blade():
    """A neutral, opaque 16x16 sprite tinted by the native grass mesh."""

    def chunk(kind, body):
        crc = struct.pack(">I", zlib.crc32(kind + body))
        return struct.pack(">I", len(body)) + kind + body + crc

    header = struct.pack(">IIBBBBB", 16, 16, 8, 0, 0, 0, 0)
    pixels = b"".join(b"\0" + bytes([255 - round(y * 50 / 15)]) * 16 for y in range(16))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(pixels))
        + chunk(b"IEND", b"")
    )


def write_resources(source, output):
    check_digest(source, MATERIALS_SHA, MATERIALS)
    with ZipFile(source) as original, ZipFile(output, "x") as pack:
        def add(name, data):
            # Make receipts independent of the install time and host OS.
            item = ZipInfo(name, (1980, 1, 1, 0, 0, 0))
            item.create_system = 3
            item.external_attr = (0o40755 << 16) | 0x10 if name.endswith("/") else 0o100644 << 16
            pack.writestr(item, data)

        # Only the pinned archive is accepted. Preserve all maps, animation metadata,
        # model files, block states, particle definitions and namespace paths.
        for name in original.namelist():
            if name != "pack.mcmeta":
                add(name, original.read(name))
        meta = json.loads(original.read("pack.mcmeta"))
        meta["pack"].update(min_format=PACK_FORMAT, max_format=PACK_FORMAT)
        add("pack.mcmeta", json.dumps(meta))
        add("assets/riverlight/geometry.json", '{"version":1}\n')
        add("assets/riverlight/textures/block/blade.png", blade())


def reject_link(path):
    info = path.lstat()
    attributes = getattr(info, "st_file_attributes", 0)
    if stat.S_ISLNK(info.st_mode) or attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise ValueError(f"Refusing link or junction at {path}")


def entries(folder):
    reject_link(folder)
    for path in folder.iterdir():
        reject_link(path)
        if path.is_dir():
            yield path
            yield from entries(path)
        elif path.is_file():
            yield path
        else:
            raise ValueError(f"Unexpected file type at {path}")


def write_shader(output, complete):
    template = ROOT / "pack"
    if not (template / "horizon-shaders.toml").is_file():
        raise ValueError(f"Missing native shader template in {template}")
    output.mkdir(parents=True)
    for path in entries(template):
        dest = output / path.relative_to(template)
        if path.is_dir():
            dest.mkdir()
        else:
            shutil.copyfile(path, dest)

    textures = output / "textures"
    textures.mkdir(exist_ok=True)
    missing = [name for name in TEXTURES if not (textures / name).exists()]
    if missing:
        if complete is None:
            raise ValueError("Missing textures. Supply --archive Riverlight-Complete-1.0.zip.")
        with ZipFile(io.BytesIO(complete.read("shaderpacks/Riverlight-1.0.zip"))) as shaders:
            for name in missing:
                (textures / name).write_bytes(shaders.read("shaders/textures/" + name))
    for name, digest in TEXTURES.items():
        with (textures / name).open("rb") as stream:
            check_digest(stream, digest, name)


def inventory(game):
    result = {}
    for path in [game / RESOURCE, *entries(game / SHADER)]:
        reject_link(path)
        name = path.relative_to(game).as_posix()
        if path.is_dir():
            if path == game / RESOURCE:
                raise ValueError(f"Expected a resource pack ZIP at {path}")
            result[name] = None
        else:
            with path.open("rb") as stream:
                result[name] = hashlib.file_digest(stream, "sha256").hexdigest()
    return result


def move_packs(source, destination):
    """Move the two finished packs and receipt together or roll back a failed rename."""
    moved = []
    try:
        for rel in (RESOURCE, SHADER, RECEIPT):
            target = destination / rel
            if os.path.lexists(target):
                raise FileExistsError(f"Refusing to overwrite {target}")
            target.parent.mkdir(exist_ok=True)
            (source / rel).rename(target)
            moved.append(rel)
    except BaseException:
        for rel in reversed(moved):
            (destination / rel).rename(source / rel)
        raise


def run(action, game, archive=None):
    game = game.resolve(strict=True)
    if not game.is_dir():
        raise ValueError(f"Expected an existing Horizon game directory, got {game}")
    if game.is_relative_to((ROOT / "pack").resolve()):
        raise ValueError("The game directory must be outside the shader template.")
    for path in (game / SHADER.parent, game / RESOURCE.parent, game / RECEIPT):
        if os.path.lexists(path):
            reject_link(path)

    if action in ("verify", "uninstall"):
        manifest = json.loads((game / RECEIPT).read_text(encoding="utf-8"))
        if inventory(game) != manifest:
            raise ValueError("Riverlight files changed. Keep your edits and remove packs manually.")
        if action == "uninstall":
            with TemporaryDirectory(dir=game, prefix=".riverlight-") as tmp:
                move_packs(game, Path(tmp))
        return

    for rel in (RESOURCE, SHADER, RECEIPT):
        if os.path.lexists(game / rel):
            raise FileExistsError(f"{game / rel} already exists. Uninstall before reinstalling.")
    with TemporaryDirectory(dir=game, prefix=".riverlight-") as tmp:
        stage = Path(tmp)
        (stage / RESOURCE.parent).mkdir()
        if archive is None:
            with (ROOT / "inputs" / MATERIALS).open("rb") as source:
                write_resources(source, stage / RESOURCE)
            write_shader(stage / SHADER, None)
        else:
            with archive.open("rb") as source:
                check_digest(source, COMPLETE_SHA, archive)
                with ZipFile(source) as complete:
                    with io.BytesIO(complete.read("resourcepacks/" + MATERIALS)) as materials:
                        write_resources(materials, stage / RESOURCE)
                    write_shader(stage / SHADER, complete)
        (stage / RECEIPT).write_text(json.dumps(inventory(stage), indent=2), encoding="utf-8")
        move_packs(stage, game)


# Order and values from Angais/Riverlight-Shaders v1.0.0, shaders.properties.
PROFILE_KEYS = (
    "INDIRECT_SAMPLES", "BLADE_DENSITY", "shadowMapResolution", "shadowDistance",
    "CLOUD_STEPS", "MS_WATER_QUALITY", "SHADOW_SAMPLES", "CONTACT_SAMPLES",
    "AIR_SAMPLES", "RELIEF_STEPS", "TEMPORAL_AA", "BOUNCED_LIGHT",
)
PROFILES = {
    "fast":   (0, 0.5, 1536, 64, 8, 0, 6, 4, 4, 0, 1, 0),
    "river":  (4, 0.75, 2048, 80, 14, 1, 10, 8, 8, 6, 1, 1),
    "cinema": (12, 1.5, 3072, 112, 22, 2, 16, 12, 12, 16, 1, 1),
    "still":  (16, 2.0, 4096, 144, 32, 2, 24, 16, 18, 24, 1, 1),
}


def profile_values(manifest, name):
    options = {o["id"]: o for o in manifest["options"]}
    result = {}
    for key, value in zip(PROFILE_KEYS, PROFILES[name], strict=True):
        option = options[key]
        # Horizon stores numeric choices by index, not by the displayed value.
        if option["type"] == "choice":
            value = option["values"].index(str(value))
        elif not option.get("min", 0) <= value <= option.get("max", 1):
            raise ValueError(f"{key} out of range for this version")
        result[key] = value
    return result


def set_profile(game, name):
    game = game.resolve(strict=True)
    run("verify", game)
    manifest = tomllib.loads((game / SHADER / "horizon-shaders.toml").read_text("utf-8"))
    values = profile_values(manifest, name)
    folder = game / SHADER.parent / ".horizon-options"
    folder.mkdir(exist_ok=True)
    reject_link(folder)
    target = folder / "riverlight.txt"
    saved = []
    if os.path.lexists(target):
        reject_link(target)
        if target.stat().st_size > 1024 * 1024:
            raise ValueError("Unexpectedly large settings file")
        saved = target.read_text("utf-8").splitlines()
    lines = [line for line in saved if line.partition("=")[0].strip() not in values]
    lines.extend(f"{key}={value}" for key, value in values.items())
    with TemporaryDirectory(dir=folder, prefix=".riverlight-") as tmp:
        new = Path(tmp) / "options"
        new.write_text("\n".join(lines) + "\n", encoding="utf-8")
        new.replace(target)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    for action in ("install", "verify", "uninstall", "profile"):
        cmd = sub.add_parser(action)
        cmd.add_argument(
            "--game-dir", type=Path, required=True, help="Horizon folder containing options.txt"
        )
        if action == "profile":
            cmd.add_argument("name", choices=PROFILES)
        if action == "install":
            cmd.add_argument(
                "--archive", type=Path, help="Path to the official Riverlight-Complete-1.0.zip"
            )
    args = parser.parse_args()
    try:
        if args.action == "profile":
            set_profile(args.game_dir, args.name)
        else:
            run(args.action, args.game_dir, getattr(args, "archive", None))
    except (OSError, ValueError, KeyError, BadZipFile) as error:
        parser.error(str(error))
    print(f"Riverlight {args.action} succeeded in {args.game_dir.resolve()}")
    if args.action == "install":
        print(f"Enable {RESOURCE.name} in Resource Packs, then {SHADER.name} in Shader Packs.")


if __name__ == "__main__":
    main()
