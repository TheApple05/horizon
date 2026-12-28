"""The required verify job exercises both the live register and the verifier."""

from pathlib import Path
import re
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
from tools.horizon_proof import proof_check as pc, registry as reg


class Roadmap(unittest.TestCase):
    def test_live_contract_and_every_registered_packet(self):
        count, _, _ = reg.verify()
        self.assertEqual(count, 57)
        folder = Path(pc.__file__).parent
        for kind in ["plan", "report"]:
            template = pc.load(folder / f"{kind}.template.json")
            self.assertEqual(template["verifier_sha256"], pc.digest(Path(pc.__file__)))

    def test_evidence_must_link_to_a_real_section(self):
        register = reg.PLAN / "implementation.md"
        read = Path.read_text
        original = read(register, encoding="utf-8")
        link = re.search(r"\]\(([^)#]+\.md)#[^)]+\)", original)
        self.assertIsNotNone(link)
        for anchor in ("", "unrecorded-result", "unrecorded-result-7"):
            altered = original.replace(link[0], f"]({link[1]}#{anchor})", 1)

            def edited(path, *args, **kwargs):
                return altered if path == register else read(path, *args, **kwargs)

            with self.subTest(anchor=anchor), patch.object(Path, "read_text", edited):
                with self.assertRaisesRegex(ValueError, "bad implementation section"):
                    reg.implementation_ids()

    def test_examples_cannot_supply_missing_evidence(self):
        with TemporaryDirectory() as tmp:
            page = Path(tmp) / "source.md"
            page.write_text("## File scans\n````md\n## Hidden\n```\n## Still hidden\n"
                            "````\n~~~\n### Example\n~~~\n### Real result\n", encoding="utf-8")
            for anchor in ("file-scans", "real-result", "L2", "L1-L10"):
                self.assertTrue(reg.section_exists(page, anchor), anchor)
            for anchor in ("hidden", "still-hidden", "example", "L3-L2", "L0", "L11"):
                self.assertFalse(reg.section_exists(page, anchor), anchor)

    def test_hidden_or_broken_tables_cannot_document_work(self):
        read = Path.read_text
        for name in ("implementation.md", "README.md"):
            register = reg.PLAN / name
            original = read(register, encoding="utf-8")
            bad = {
                "example": "````md\n" + original + "\n````",
                "comment": "<!--\n" + original + "\n-->",
                "no separators": re.sub(r"(?m)^\| *---.*$", "", original),
                "wrong width": re.sub(r"(?m)^\| *---.*$", "|---|---|", original),
            }
            for tag in ("pre", "textarea", "script", "style", "div"):
                bad[tag] = f"<{tag}>\n{original}\n</{tag}>"
            if name == "implementation.md":
                bad.update({
                    "wrong file case": original.replace("CODEX.md", "codex.MD"),
                    "no opening bracket": original.replace("[", ""),
                    "empty labels": re.sub(r"\[[^\]]+\]\(", "[](", original),
                    "inline code": re.sub(r"\[[^\]]+\]\([^)]+\)", r"`\g<0>`", original),
                })
            for fault, altered in bad.items():
                def edited(path, *args, **kwargs):
                    return altered if path == register else read(path, *args, **kwargs)

                with self.subTest(name=name, fault=fault), patch.object(Path, "read_text", edited):
                    with self.assertRaises(ValueError):
                        reg.verify()

    def test_markdown_comments_cannot_supply_headings(self):
        with TemporaryDirectory() as tmp:
            page = Path(tmp) / "source.md"
            page.write_text("<!--\n## Hidden\n```\n-->\n## Visible\n", encoding="utf-8")
            self.assertFalse(reg.section_exists(page, "hidden"))
            self.assertTrue(reg.section_exists(page, "visible"))
            page.write_text("<PRE class='example'>\n## False result\n</PRE>\n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "raw HTML"):
                reg.section_exists(page, "false-result")

    def test_missing_cyclic_duplicate_and_unknown_tasks(self):
        for fault in ["missing", "duplicate", "cycle", "unknown", "claim"]:
            with self.subTest(fault=fault):
                rows = pc.load(reg.PLAN / "tasks.json")
                if fault == "missing":
                    rows.pop()
                elif fault == "duplicate":
                    rows.append(rows[0])
                elif fault == "cycle":
                    rows[0]["requires"] = [rows[0]["id"]]
                elif fault == "unknown":
                    rows[0]["requires"] = ["Y77"]
                else:
                    rows[0]["status"] = "PROVEN"
                with self.assertRaises(ValueError):
                    reg.validate_tasks(rows)

    def test_counterexample_or_changed_binary_requires_fresh_review(self):
        reg.check_revision(
            ["roadmap/1to1/evidence/first/plan.json", "roadmap/1to1/claims.json", "docs/benchmark.md"]
        )
        for path in [
            "crates/game/src/lib.rs",
            "tools/horizon_proof/frames.py",
            "Cargo.lock",
            "roadmap/1to1/workloads/first.json",
            "research-lock.json",
            "launcher/src/main.rs",
            "docs/modpacks/atm10-mods.csv",
            "docs/media/village.webp",
            "crates/game/data/table.md",
        ]:
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, "withdraw stale"):
                reg.check_revision([path])

    def test_active_work_requires_an_existing_record(self):
        for path in ["", "absent.md", "../README.md", "claims.json"]:
            rows = pc.load(reg.PLAN / "tasks.json")
            rows[0].update(status="ACTIVE", record=path)
            with self.assertRaises(ValueError):
                reg.validate_tasks(rows)

    def test_task_contract_cannot_be_weakened_by_register_changes(self):
        for name, change in [
            ("E01", dict(status="MEASURED", record="tasks.json")),
            ("E01", dict(status="MEASURED", run="missing")),
            ("E01", dict(record="README.md")),
            ("F04", dict(entry_point="crates/nonexistent.rs")),
            ("X06", dict(requires=[])),
            ("R04", dict(acceptance="Skipped.")),
            ("M06", dict(targets=["Q7"])),
        ]:
            rows = pc.load(reg.PLAN / "tasks.json")
            next(row for row in rows if row["id"] == name).update(change)
            with self.subTest(name=name, change=change), self.assertRaises(ValueError):
                reg.validate_tasks(rows, pc.load(reg.PLAN / "claims.json"))

    def test_no_ceiling_from_a_numeric_packet(self):
        doc = {name: dict(status="OPEN", packets=[]) for name in reg.TARGETS}
        for status, packets in [
            ("PROVEN", ["initial"]),
            ("REVIEW", []),
            ("OPEN", ["initial"]),
            ("REVIEW", ["../bad"]),
        ]:
            doc["Q5"] = dict(status=status, packets=packets)
            with self.assertRaises(ValueError):
                reg.registered(doc)
        doc["Q5"] = dict(status="REVIEW", packets=["gpu-test"])
        self.assertEqual(reg.registered(doc), {"gpu-test"})
        del doc["Q7"]
        with self.assertRaises(ValueError):
            reg.registered(doc)
