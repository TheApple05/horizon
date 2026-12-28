"""Reject colluding attachment summaries even after their file digests update."""

import copy
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from tools.horizon_proof import frontier, review_receipts
from tools.horizon_proof.proof_check import Inventory, digest


class ReviewReceipts(unittest.TestCase):
    def setUp(self):
        self.scratch = TemporaryDirectory()
        self.addCleanup(self.scratch.cleanup)
        self.root = Path(self.scratch.name).resolve()
        self.base, self.client, self.commit = "ab" * 32, "bc" * 32, "c" * 40
        identity = dict(device="gpu", workload="W08", settings="full", reference="java")
        self.planned = dict(identity, frontier_review="")
        self.summary = {key: 20 for key in review_receipts.METRIC.values()}
        self.baseline = dict(cell="case", identity=identity, design="baseline",
                             binary=self.base, correct=True,
                             costs={key: [10, 10] for key in frontier.COSTS})
        self.candidate = dict(cell="case", identity=identity, design="candidate",
                              binary=self.client, correct=True,
                              costs={key: [20, 20] for key in frontier.COSTS})
        self.put("baseline-observations.json", self.baseline)
        (self.root / "challenge-missed-edit.jsonl").write_text('{"revision":2}\n')
        (self.root / "bound-source-map_ns.json").write_text('{"mandatory":1}\n')
        bounds = dict.fromkeys(frontier.COSTS)
        bounds["map_ns"] = dict(mandatory_work=1, max_rate_per_second=100_000_000,
                                source_sha256=digest(self.root / "bound-source-map_ns.json"))
        profile = dict(schema="horizon-frontier-review-1", cell="case", identity=identity,
                       baseline_binary=self.base,
                       baseline_capture=digest(self.root / "baseline-observations.json"),
                       bounds=bounds,
                       challenges={"missed-edit": digest(self.root / "challenge-missed-edit.jsonl")})
        self.put("review-profile.json", profile)
        self.planned["frontier_review"] = digest(self.root / "review-profile.json")
        self.put("compare.json", dict(schema="horizon-frontier-result-1",
                                      profile_sha256=self.planned["frontier_review"],
                                      candidate_commit=self.commit, candidate_binary=self.client,
                                      baseline_sha256=profile["baseline_capture"],
                                      rows=[self.baseline, self.candidate]))
        self.put("bound.json", dict(schema="horizon-frontier-bound-1",
                                    profile_sha256=self.planned["frontier_review"],
                                    lower={key: 10 if key == "map_ns" else None
                                           for key in frontier.COSTS}))
        self.put("challenges.json", dict(schema="horizon-frontier-challenges-1",
                                         profile_sha256=self.planned["frontier_review"],
                                         attempts=[dict(id="missed-edit", outcome="rejected",
                                                        note="changed source revision")]))
        self.refill()

    def put(self, name, value):
        (self.root / name).write_text(json.dumps(value, sort_keys=True))

    def refill(self):
        self.summary["evidence"] = {
            role: dict(file=name, sha256=digest(self.root / name))
            for role, name in (("comparisons", "compare.json"),
                               ("bound_review", "bound.json"),
                               ("counterexample_search", "challenges.json"))
        }

    def replay(self):
        return review_receipts.replay(self.root, "case", self.planned, self.summary,
                                      candidate=self.commit, client=self.client,
                                      inventory=Inventory())

    def test_full_pair_and_frozen_challenge(self):
        result = self.replay()
        self.assertEqual(result["candidate_upper_minus_bound"]["case"]["map_ns"], 10)
        self.assertEqual(result["ceiling"], "OPEN")

    def test_digest_only_attachments_and_colluding_totals_fail(self):
        for file, mutate in (
            ("compare.json", lambda o: o["rows"][1]["costs"]["cpu_ns"].__setitem__(1, 19)),
            ("compare.json", lambda o: o["rows"][1]["costs"].pop("gpu_ns")),
            ("bound.json", lambda o: o["lower"].__setitem__("map_ns", 9)),
            ("challenges.json", lambda o: o.__setitem__("attempts", [])),
        ):
            with self.subTest(file=file, mutate=mutate):
                original = json.loads((self.root / file).read_text())
                changed = copy.deepcopy(original)
                mutate(changed)
                self.put(file, changed)
                self.refill()
                with self.assertRaises(ValueError):
                    self.replay()
                self.put(file, original)
                self.refill()
        (self.root / "challenge-missed-edit.jsonl").write_text("?\n")
        with self.assertRaises(ValueError):
            self.replay()

    def test_baseline_and_bound_source_are_frozen(self):
        (self.root / "baseline-observations.json").write_text("?\n")
        with self.assertRaises(ValueError):
            self.replay()
        self.put("baseline-observations.json", self.baseline)
        (self.root / "bound-source-map_ns.json").write_text("?\n")
        with self.assertRaises(ValueError):
            self.replay()

    def test_rate_witness_cannot_claim_bytes_or_energy(self):
        originals = {name: (self.root / name).read_bytes() for name in
                     ("review-profile.json", "compare.json", "bound.json", "challenges.json")}
        for cost in ("peak_bytes", "lod_bytes", "energy_uj"):
            with self.subTest(cost=cost):
                for name, contents in originals.items():
                    (self.root / name).write_bytes(contents)
                profile = json.loads((self.root / "review-profile.json").read_text())
                profile["bounds"][cost] = copy.deepcopy(profile["bounds"]["map_ns"])
                self.put("review-profile.json", profile)
                self.planned["frontier_review"] = digest(self.root / "review-profile.json")
                for name in ("compare.json", "bound.json", "challenges.json"):
                    document = json.loads((self.root / name).read_text())
                    document["profile_sha256"] = self.planned["frontier_review"]
                    if name == "bound.json":
                        document["lower"][cost] = 10
                    self.put(name, document)
                self.refill()
                with self.assertRaisesRegex(ValueError, "wrong units"):
                    self.replay()


if __name__ == "__main__":
    unittest.main()
