"""Mutation controls for the stamped hook and mixin declaration audit."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from tools import mod_compat_audit as audit


class Compatibility(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.old = Path(tmp.name) / "before.json"
        self.new = Path(tmp.name) / "after.json"
        self.mixin = Path(tmp.name) / "horizon-mixin.toml"
        self.hook = {"name": "hit", "target": "old::native_hit", "version": 1,
                     "side": "server", "cancellable": True, "mod_api": {"contract": "cancel", "out": "stop"}}
        self.helper = {"name": "entity_name", "target": "host::native_entity_name", "receiver": "entity"}
        self.catalog = {"hooks": [self.hook], "helpers": [self.helper]}
        self.old.write_text(json.dumps(self.catalog))

    def compare(self, injections=None):
        self.new.write_text(json.dumps(self.catalog))
        if injections is not None:
            self.mixin.write_text(injections)
        return audit.compare(self.old, self.new, self.mixin if injections is not None else None)

    def cli(self, expected):
        result = subprocess.run([sys.executable, "-B", audit.__file__, self.old, self.new],
                                capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, expected, result)
        return json.loads(result.stdout) if expected != 2 else result.stderr

    def test_additive_contract_and_preserved_named_binding(self):
        self.catalog["hooks"].insert(0, dict(self.hook, name="hit_v2", target="game::native_hit_v2"))
        result = self.compare('[[injection]]\nid="protect"\nhook="hit"\nhook_version=1')
        self.assertEqual([row["name"] for row in result["added"]], ["hit_v2"])
        self.assertFalse(result["breaking"] or result["review"])
        self.assertNotEqual(result["previous"]["sha256"], result["candidate"]["sha256"])
        self.assertEqual(self.cli(0)["added"], result["added"])

    def test_removals_and_changed_contracts_are_individually_identified(self):
        self.hook.update(version=2, side="client", cancellable=False, mod_api={"contract": "listen"})
        del self.helper["receiver"]
        result = self.compare('[[injection]]\nid="protect"\nhook="hit"\nhook_version=1')
        by_field = {item["field"]: item for item in result["breaking"] if "field" in item}
        self.assertEqual(set(by_field), {"version", "side", "cancellable", "mod_api", "receiver"})
        self.assertEqual(by_field["mod_api"]["before"], {"contract": "cancel", "out": "stop"})
        self.assertIn({"injection": "protect", "name": "hit", "required": 1, "available": 2,
                       "reason": "E_HOOK_VERSION"}, result["breaking"])
        self.assertTrue(self.cli(1)["breaking"])
        self.catalog = {"hooks": [], "helpers": []}
        errors = self.compare('[[injection]]\nid="protect"\nhook="hit"\nhook_version=1')["breaking"]
        self.assertEqual({r["group"] for r in errors if r["reason"] == "removed"}, {"hooks", "helpers"})
        self.assertIn("E_HOOK_UNKNOWN", [r["reason"] for r in errors])

    def test_relocation_needs_review_and_raw_binding_needs_migration(self):
        self.hook["target"] = "new::native_hit"
        moved = self.compare('[[injection]]\nid="protect"\nhook="hit"\nhook_version=1')
        self.assertFalse(moved["breaking"])
        self.assertEqual(self.cli(3)["review"][0]["named_binding"], 'hook = "hit"\nhook_version = 1')
        raw = self.compare('[[injection]]\nid="protect"\ntarget="old::native_hit"')
        self.assertEqual(raw["breaking"][0]["injection"], "protect")
        self.assertEqual(raw["breaking"][0]["previous_binding"], moved["review"][0]["named_binding"])
        private = self.compare('[[injection]]\nid="other"\ntarget="private::method"')
        self.assertTrue(any(row.get("raw_target") == "private::method" for row in private["review"]))

    def test_output_name_and_removed_cancellation_are_observable_changes(self):
        self.hook["mod_api"]["out"] = "other"
        del self.hook["cancellable"]
        self.assertEqual({x["field"] for x in self.compare()["breaking"]}, {"mod_api", "cancellable"})

    def test_malformed_inputs_never_report_success(self):
        for field, value in [("version", True), ("version", 0), ("side", "cli"), ("cancellable", 1),
                             ("mod_api", {"contract": "cancel"}), ("mod_api", {"contract": "listen", "out": "x"}),
                             ("target", "wrong::native_hack"), ("future", "unrecognized")]:
            self.catalog["hooks"] = [dict(self.hook, **{field: value})]
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "hit"):
                self.compare()
        self.catalog["hooks"] = [self.hook, self.hook]
        with self.assertRaisesRegex(ValueError, "duplicate name"):
            self.compare()
        self.new.write_text('{"hooks":[],"helpers":[],"hooks":[]}')
        self.assertIn("duplicate JSON key", self.cli(2))

    def test_empty_baseline_cannot_hide_deletions(self):
        self.old.write_text('{"hooks":[],"helpers":[]}')
        with self.assertRaisesRegex(ValueError, "empty baseline"):
            self.compare()

    def test_ambiguous_binding_and_booleans_are_invalid(self):
        for text in ['hook="hit"\nhook_version=true', 'target="x"\nhook="hit"\nhook_version=1',
                     'target="x"\n[[injection]]\nid="same"\ntarget="y"']:
            with self.subTest(text=text), self.assertRaises(ValueError):
                self.compare('[[injection]]\nid="same"\n' + text)

    def test_repository_catalog_accepts_the_packaged_demo(self):
        root = Path(audit.__file__).resolve().parents[1]
        catalog = root / "native-hooks.json"
        sample = root / "launcher/tests/fixtures/native-crate-demo/horizon-mixin.toml"
        report = audit.compare(catalog, catalog, sample)
        self.assertGreater(report["mixin"]["injections"], 0)
        self.assertFalse(report["added"] or report["breaking"] or report["review"])
