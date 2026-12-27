"""Synthetic launcher and CI trees for the read-only preparation diagnostic."""
from contextlib import redirect_stderr, redirect_stdout
import hashlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from tools import prepare_output as strict, prepare_output_explain as explain


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data if isinstance(data, bytes) else json.dumps(data).encode())


def checksum(data):
    return hashlib.sha1(data).hexdigest()


class Diagnostic(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.prepared = self.root / "launcher output"
        self.client = self.root / "client.jar"
        self.version = self.root / "version.json"
        self.index = self.prepared / "asset-index.json"
        self.lock = self.root / "research-lock.json"
        self.manifest = self.prepared / strict.MANIFEST
        self.tags = self.prepared / "block-tags.json"
        self.argv = [str(self.prepared), "--client-jar", str(self.client),
                     "--version-json", str(self.version), "--asset-index", str(self.index)]
        sandbox = patch.object(strict, "ROOT", self.root)
        sandbox.start()
        self.addCleanup(sandbox.stop)

        panorama = [f"textures/gui/title/background/panorama_{i}.png" for i in (*range(6), "overlay")]
        base = panorama + ["font/include/unifont.json"]
        extra = ["font/unifont.zip", "font/unifont_pua.zip", "font/unifont_jp.zip",
                 "font/include/unifont_pua.json", "resourcepacks/high_contrast.zip",
                 "resourcepacks/programmer_art.zip"]
        self.names = ["assets/minecraft/" + name for name in base + extra]
        with zipfile.ZipFile(self.client, "w") as jar:
            for name in self.names[:8]:
                data = b"{}" if name.endswith(".json") else b"placeholder"
                jar.writestr(name, data)
                write(self.prepared / name, data)
        self.client_bytes = self.client.read_bytes()
        self.lf = b'{\n  "fixture": 1\n}\n'
        self.write_tags(self.lf)
        write(self.prepared / strict.STAMP, {"output_version": 1})
        self.expected, self.count = strict.digest(self.prepared)
        write(self.root / strict.LIB, b"pub const OUTPUT_VERSION: u32 = 1;\n")
        write(self.root / strict.VERSIONS, f"1 {self.expected}\n".encode())

        self.write_tags(self.lf.replace(b"\n", b"\r\n"))
        objects = {}
        for name in self.names + ["assets/minecraft/font/other.zip"]:
            data = json.dumps({"object": name}).encode()
            if name in self.names:
                write(self.prepared / name, data)
            objects[name[7:]] = {"hash": checksum(data), "size": len(data)}
        write(self.index, {"objects": objects})
        client_hash, server_hash = checksum(self.client_bytes), checksum(b"server")
        write(self.version, {"id": "fixture", "assetIndex": {"sha1": checksum(self.index.read_bytes())},
                             "downloads": {"client": {"sha1": client_hash}, "server": {"sha1": server_hash}}})
        write(self.lock, {"minecraft": {"version": "fixture", "manifest_sha1": checksum(self.version.read_bytes()),
                                       "client_sha1": client_hash, "server_sha1": server_hash}})

    def write_tags(self, data):
        write(self.tags, data)
        write(self.manifest, {"minecraft": "fixture", "schema": 7, "resource_files": 8,
                              "client_sha256": hashlib.sha256(self.client_bytes).hexdigest(),
                              "block_tags_sha256": hashlib.sha256(data).hexdigest()})

    def run_diagnostic(self, expected_exit):
        with redirect_stdout(io.StringIO()) as stream:
            status = explain.main(self.argv)
        self.assertEqual(status, expected_exit, stream.getvalue())
        return json.loads(stream.getvalue())

    def test_explained_is_distinct_from_a_strict_pass_and_writes_nothing(self):
        def snapshot():
            return {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()}

        before = snapshot()
        result = self.run_diagnostic(0)
        self.assertTrue(result["diagnostic_only"])
        self.assertFalse(result["raw_match"])
        self.assertTrue(result["projected_match"])
        self.assertEqual(result["pins"]["asset_index_sha1"], checksum(self.index.read_bytes()))
        self.assertTrue(result["block_tags_crlf"])
        self.assertEqual((result["raw_digest"], result["raw_files"]), strict.digest(self.prepared))
        self.assertEqual((result["projected_digest"], result["projected_files"]), (self.expected, self.count))
        self.assertEqual(result["jar_replacements"], sorted(self.names[:8]))
        self.assertEqual(result["index_additions"], sorted(self.names[8:]))
        with patch.object(sys, "argv", ["prepare_output.py", "check", str(self.prepared)]), \
                redirect_stderr(io.StringIO()):
            self.assertEqual(strict.main(), 1)
        self.assertEqual(before, snapshot())

    def test_republished_manifest_and_index_must_be_locked_independently(self):
        pins = json.loads(self.lock.read_bytes())
        game = pins["minecraft"]
        game["accepted_asset_index_sha1"] = [checksum(self.index.read_bytes())]
        version = json.loads(self.version.read_bytes())
        version["assetIndex"]["sha1"] = checksum(b"older")
        write(self.version, version)
        game["accepted_manifest_sha1"] = [checksum(self.version.read_bytes())]
        write(self.lock, pins)
        self.assertTrue(self.run_diagnostic(0)["projected_match"])
        del game["accepted_asset_index_sha1"]
        write(self.lock, pins)
        self.assertIn("asset index", self.run_diagnostic(2)["error"])

    def test_missing_or_corrupt_inputs_cannot_be_projected(self):
        for path in [self.client, self.version, self.index, self.tags, self.lock,
                     *(self.prepared / n for n in self.names)]:
            raw = path.read_bytes()
            with self.subTest(name=path.name, kind="missing"):
                path.unlink()
                self.assertIsNone(self.run_diagnostic(2)["projected_match"])
            with self.subTest(name=path.name, kind="damaged"):
                path.write_bytes(raw[:-1] + b"X")
                self.assertIsNone(self.run_diagnostic(2)["projected_match"])
            path.write_bytes(raw)

    def test_new_content_or_rehashed_semantic_changes_still_differ(self):
        self.write_tags(self.lf.replace(b"1", b"2"))
        self.assertFalse(self.run_diagnostic(1)["projected_match"])
        self.write_tags(self.lf)
        self.assertFalse(self.run_diagnostic(0)["block_tags_crlf"])
        name = "assets/minecraft/font/other.zip"
        write(self.prepared / name, {"object": name})
        result = self.run_diagnostic(1)
        self.assertNotIn(name, result["index_additions"])

    def test_index_and_objects_cannot_attest_to_themselves(self):
        index = json.loads(self.index.read_bytes())
        name = self.names[0]
        write(self.prepared / name, b"corrupt")
        index["objects"][name[7:]] = {"size": 7, "hash": checksum(b"corrupt")}
        write(self.index, index)
        self.assertIn("unrecognized asset index", self.run_diagnostic(2)["error"])

    def test_raw_tag_hash_and_client_identity_are_mandatory(self):
        for field in ("client_sha256", "block_tags_sha256"):
            manifest = json.loads(self.manifest.read_bytes())
            write(self.manifest, {**manifest, field: "0" * 64})
            self.assertIsNone(self.run_diagnostic(2)["projected_match"])
            write(self.manifest, manifest)
        self.write_tags(self.lf.replace(b"\n", b"\r\n", 1))
        self.assertIn("line endings", self.run_diagnostic(2)["error"])

    def test_a_missing_pin_and_an_inconsistent_size_are_unsupported(self):
        original = json.loads(self.index.read_bytes())
        for field in ("missing", "size"):
            index = json.loads(json.dumps(original))
            path = self.names[-1][7:]
            if field == "missing":
                del index["objects"][path]
            else:
                index["objects"][path]["size"] += 1
            write(self.index, index)
            pins = json.loads(self.lock.read_bytes())
            pins["minecraft"]["accepted_asset_index_sha1"] = [checksum(self.index.read_bytes())]
            write(self.lock, pins)
            with self.subTest(field=field):
                self.assertIsNone(self.run_diagnostic(2)["projected_match"])
