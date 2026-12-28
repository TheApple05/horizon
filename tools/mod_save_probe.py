"""A closed, generated save for the local launcher batch smoke test."""

import gzip
import json
from pathlib import Path
from struct import pack, pack_into
import zipfile
import zlib

from .world_lod_audit import audit


def string(text):
    data = text.encode("ascii")
    return pack(">H", len(data)) + data


def field(tag, name, value):
    return bytes([tag]) + string(name) + value


def compound(name, *fields):
    return field(10, name, b"".join(fields) + b"\0")


def terrain(x, block, biome):
    """One uniformly filled section at Y=4, using 26.3 palette names."""
    blocks = field(9, "palette", pack(">Bi", 10, 1) + field(8, "id", string(block)) + b"\0")
    biomes = field(9, "palette", pack(">Bi", 8, 1) + string(biome))
    section = (field(1, "Y", b"\x04") + compound("block_states", blocks)
               + compound("biomes", biomes) + b"\0")
    return zlib.compress(compound(
        "", field(3, "DataVersion", pack(">i", 5023)), field(3, "xPos", pack(">i", x)),
        field(3, "zPos", bytes(4)), field(8, "Status", string("minecraft:full")),
        field(9, "sections", pack(">Bi", 10, 1) + section),
    ))


def cache():
    """One synthetic HLOD v2 page for a different chunk. Its key is a test value."""
    key, x, z = 117, -4, 6
    stream = zlib.compressobj(wbits=-15)
    raw = b"".join(pack("<BiIHH", 1, 64 + i, 1, 3, 0) for i in range(256))
    body = stream.compress(raw) + stream.flush()
    crc = zlib.crc32(pack("<QiiI", key, x, z, len(body)) + body)
    descriptor = ((len(body) - 1) << 10) | ((z & 31) << 5) | (x & 31)
    return pack("<4sIQiiII", b"HLOD", 2, key, x >> 5, z >> 5, descriptor, crc) + body


DIM = "dimensions/minecraft/overworld"
REGION = f"{DIM}/region"
CLOCK = 1_800_000_000_000


def snapshot(revision, modded):
    """Two known save revisions with identical region timestamps."""
    level = compound("", compound(
        "Data", field(8, "LevelName", string("Meadow")), field(3, "GameType", pack(">i", 1)),
        field(4, "LastPlayed", pack(">q", CLOCK + revision)),
        compound("Version", field(8, "Name", string("26.3")), field(3, "Id", pack(">i", 5023))),
    ))
    biome = "sample_1:meadow" if modded else "minecraft:plains"
    inline = terrain(-1, "minecraft:stone" if revision == 0 else "minecraft:gold_block", biome)
    external = terrain(-2, "minecraft:dirt" if revision == 0 else "minecraft:iron_block", biome)
    data = bytearray(4 * 4096)
    pack_into(">II", data, 30 * 4, 3 * 256 + 1, 2 * 256 + 1)
    pack_into(">III", data, 4096 + 29 * 4, 7, 8, 9)
    pack_into(">IB", data, 8192, len(inline) + 1, 2)
    data[8197:8197 + len(inline)] = inline
    pack_into(">IB", data, 12288, 1, 130)
    return {
        "level.dat": gzip.compress(level, mtime=0),
        "session.lock": b"",
        f"{REGION}/r.-1.0.mca": bytes(data),
        f"{REGION}/c.-2.0.mcc": external,
        f"{DIM}/data/horizon_far_terrain/r.-1.0.hlod": cache(),
    }


def verify(world, expected):
    files = {p.relative_to(world).as_posix(): p.read_bytes() for p in world.rglob("*") if p.is_file()}
    if files != expected:
        raise ValueError("changed save or far terrain")


def verify_backup(path, expected):
    wanted = {f"fixture/{name}": data for name, data in expected.items() if name != "session.lock"}
    with zipfile.ZipFile(path) as archive:
        entries = archive.infolist()
        if len(entries) != len(wanted) or {e.filename: archive.read(e) for e in entries} != wanted:
            raise ValueError("wrong world backup")


def verify_listing(invoke, revision, expected):
    [entry] = json.loads(invoke("list_world", "list", "--json", command="worlds"))
    if entry["size"] != sum(map(len, expected.values())):
        raise ValueError("wrong world size")
    if (entry["folder"], entry["name"], entry["mode"], entry["version"], entry["last_played_ms"]) != (
        "fixture", "Meadow", "Creative", "26.3", CLOCK + revision
    ):
        raise ValueError("wrong world or revision")


def advance(world, invoke, revision, modded):
    expected = snapshot(revision, modded)
    for name, data in expected.items():
        path = world / name
        path.parent.mkdir(parents=True, exist_ok=True)
        if not path.exists() or path.read_bytes() != data:
            path.write_bytes(data)
    summary = audit(world)
    if (not summary["ok"] or summary["full_chunks"] != 2 or summary["possible_deletions"] != 1
            or summary["external_bytes"] != len(expected[f"{REGION}/c.-2.0.mcc"])):
        raise ValueError("missing or corrupt world fixture")
    verify_listing(invoke, revision, expected)
    reply = invoke("backup", "backup", "fixture", "--json", command="worlds")
    backup = Path(json.loads(reply)["backup"])
    verify_backup(backup, expected)
    verify(world, expected)
    return expected, backup
