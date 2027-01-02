"""Run from the checkout with python -B tools/riverlight/test_install.py."""

import hashlib
import io
import json
from pathlib import Path
import struct
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from zipfile import ZipFile
import zlib

import install


def archive(entries):
    out = io.BytesIO()
    with ZipFile(out, "w") as pack:
        for name, data in entries.items():
            pack.writestr(name, data)
    return out.getvalue()


def digest(data):
    return hashlib.sha256(data).hexdigest()


class InstallTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        base = Path(tmp.name)
        self.game = base / "game dir"
        self.game.mkdir()
        (self.game / "options.txt").write_bytes(b"selected")
        root = base / "riverlight"
        self.pack = root / "pack"
        (self.pack / "passes").mkdir(parents=True)
        (self.pack / "horizon-shaders.toml").write_text('id = "riverlight"')
        (self.pack / "passes" / "surface.wgsl").write_bytes(b"shader")
        self.maps = {
            f"assets/minecraft/textures/block/dirt{suffix}.png": suffix.encode() + b"pixels"
            for suffix in ("", "_n", "_s")
        }
        materials = archive({
            **self.maps,
            "pack.mcmeta": b'{"pack":{"description":"reference","min_format":[84,0]}}',
        })
        (root / "inputs").mkdir()
        (root / "inputs" / "RiverlightMaterials-1.0.zip").write_bytes(materials)
        self.image = b"lookup data"
        shaders = archive({
            "shaders/textures/sky.png": self.image,
            "shaders/world0/default.fsh": b"must stay in the archive",
        })
        self.complete = base / "complete.zip"
        self.complete.write_bytes(archive({
            "resourcepacks/RiverlightMaterials-1.0.zip": materials,
            "shaderpacks/Riverlight-1.0.zip": shaders,
            "mods/blades.jar": b"ignored",
        }))
        pins = patch.multiple(
            install,
            ROOT=root,
            COMPLETE_SHA=digest(self.complete.read_bytes()),
            MATERIALS_SHA=digest(materials),
            TEXTURES={"sky.png": digest(self.image)},
        )
        pins.start()
        self.addCleanup(pins.stop)

    def test_resources_are_reproducible_across_install_times(self):
        with patch("time.time", return_value=1_600_000_000):
            install.run("install", self.game, self.complete)
        first = (self.game / install.RESOURCE).read_bytes()
        install.run("uninstall", self.game)
        with patch("time.time", return_value=1_700_000_000):
            install.run("install", self.game, self.complete)
        self.assertEqual((self.game / install.RESOURCE).read_bytes(), first)

    def test_complete_archive_round_trip(self):
        install.run("install", self.game, self.complete)
        shader = self.game / "shaderpacks/Riverlight"
        resource = self.game / "resourcepacks/Riverlight-Materials.zip"
        self.assertEqual((shader / "textures/sky.png").read_bytes(), self.image)
        self.assertEqual((shader / "passes/surface.wgsl").read_bytes(), b"shader")
        self.assertFalse(list(self.game.rglob("*.jar")))
        self.assertFalse(list(self.game.rglob("*.fsh")))
        with ZipFile(resource) as pack:
            for name, data in self.maps.items():
                self.assertEqual(pack.read(name), data)
            meta = json.loads(pack.read("pack.mcmeta"))["pack"]
            self.assertEqual(meta["description"], "reference")
            self.assertEqual(meta["min_format"], [104, 0])
            self.assertEqual(meta["max_format"], [104, 0])
            marker = json.loads(pack.read("assets/riverlight/geometry.json"))
            self.assertEqual(marker, {"version": 1})
            png = pack.read("assets/riverlight/textures/block/blade.png")
            self.assertEqual(struct.unpack(">IIBB", png[16:26]), (16, 16, 8, 0))
            rows = zlib.decompress(png[png.index(b"IDAT") + 4:])
            self.assertEqual(rows[:17], b"\0" + b"\xff" * 16)
            self.assertEqual(rows[-17:], b"\0" + b"\xcd" * 16)
        install.run("verify", self.game)
        install.run("uninstall", self.game)
        self.assertFalse(resource.exists())
        self.assertFalse(shader.exists())
        self.assertEqual((self.game / "options.txt").read_bytes(), b"selected")

    def test_bundled_texture_and_modified_install(self):
        (self.pack / "textures").mkdir()
        image = self.pack / "textures/sky.png"
        image.write_bytes(b"bad")
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            install.run("install", self.game)
        self.assertEqual([p.name for p in self.game.iterdir()], ["options.txt"])
        image.write_bytes(self.image)
        install.run("install", self.game)
        local = self.game / "shaderpacks/Riverlight/passes/surface.wgsl"
        local.write_bytes(b"personal edits")
        with self.assertRaisesRegex(ValueError, "changed"):
            install.run("uninstall", self.game)
        self.assertEqual(local.read_bytes(), b"personal edits")

    def test_wrong_release_and_collision_are_non_destructive(self):
        self.complete.write_bytes(b"wrong version")
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            install.run("install", self.game, self.complete)
        existing = self.game / "resourcepacks/Riverlight-Materials.zip"
        existing.parent.mkdir()
        existing.write_bytes(b"existing")
        with self.assertRaises(FileExistsError):
            install.run("install", self.game, self.complete)
        self.assertEqual(existing.read_bytes(), b"existing")
        self.assertFalse((self.game / "shaderpacks").exists())

    def test_profiles_keep_other_options_and_encode_choices_as_indices(self):
        real = Path(__file__).resolve().parents[2] / "riverlight/pack/horizon-shaders.toml"
        (self.pack / "horizon-shaders.toml").write_bytes(real.read_bytes())
        install.run("install", self.game, self.complete)
        path = self.game / "shaderpacks/.horizon-options/riverlight.txt"
        path.parent.mkdir()
        path.write_text("EXPOSURE=1.2\nBOUNCED_LIGHT=0\n")
        for i, name in enumerate(("fast", "river", "cinema", "still")):
            install.set_profile(self.game, name)
            lines = path.read_text().splitlines()
            values = dict(line.split("=") for line in lines)
            self.assertEqual(len(lines), len(values))
            self.assertEqual(values["shadowMapResolution"], str(i))
            self.assertEqual(values["shadowDistance"], str((0, 1, 3, 4)[i]))
            self.assertEqual(values["BOUNCED_LIGHT"], str(int(i > 0)))
            self.assertEqual(values["EXPOSURE"], "1.2")

    def test_reject_install_within_shader_source(self):
        with self.assertRaisesRegex(ValueError, "outside"):
            install.run("install", self.pack / "passes", self.complete)


if __name__ == "__main__":
    unittest.main()
