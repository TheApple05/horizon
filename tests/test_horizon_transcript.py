"""Generated raw observations for the offline verifier. No Java or native gameplay result."""
import hashlib
import json
import shutil
import subprocess
import tempfile
import unittest

from tools.horizon_proof import transcript, workload

if __package__:
    from . import test_horizon_workload, test_lod_replay_audit
else:
    import test_horizon_workload, test_lod_replay_audit


def digest(data):
    return hashlib.sha256(data).hexdigest()


def lines(*objects):
    return b"".join((json.dumps(o, separators=(",", ":"), sort_keys=True) + "\n").encode() for o in objects)


class Transcript(unittest.TestCase):
    def setUp(self):
        fixture = test_horizon_workload.Workloads()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        self.root = fixture.root.resolve()
        self.lock = self.root / "workload-lock.json"
        self.world = fixture.spec / "world.jsonl"
        shutil.copytree(fixture.spec / "world", self.root / "world")
        shutil.copyfile(fixture.spec / "steps.txt", self.root / "inputs.bin")
        shutil.copyfile(fixture.spec / "observer.py", self.root / "observer.bin")
        registry = b"generated registry 0 air 1 stone 2 leaves 3 plains"
        (self.root / "registry.bin").write_bytes(registry)
        header = dict(schema="mapping-world-1", epoch=22, revision="epoch-22", registry_sha256=digest(registry),
                      world_sha256=workload.fingerprint(fixture.spec, "world"), bounds={"world": [-1, 0, 1, 1]})
        spans, columns = [], b""
        for i, x in enumerate((-1, 0)):
            span = dict(dimension="world", x0=x, x1=x+1, z=0, revision=f"chunk-{x}")
            chunk = lines(dict(**span, schema="horizon-columns-1", height=[-64, 320], registry_sha256=digest(registry)),
                          *(dict(column=j, runs=[[65+j%2, 1+i, 3, 0, 0], [320, 0, 3, 0, 15]]) for j in range(256)))
            columns += chunk
            spans.append(dict(**span, expected=digest(chunk)))
        self.columns = self.root / "columns.jsonl"
        self.columns.write_bytes(columns)
        self.world.write_bytes(lines(header, *spans))
        source = digest(b"horizon-source-1\n" + hashlib.sha256(self.world.read_bytes()).digest()
                        + b"".join(bytes.fromhex(s["expected"]) for s in spans))
        spec = fixture.spec / "spec.json"
        fixture.data["duration_ns"] = 10**9
        fixture.data["settings"]["framebuffer"] = [32, 18]
        settings = fixture.spec / "settings.json"
        settings.write_bytes(lines(dict(json.loads(settings.read_bytes()), framebuffer=[32, 18])))
        spec.write_bytes(lines(fixture.data))
        frozen = workload.freeze(spec, self.lock)
        client = digest((fixture.spec / "candidate.py").read_bytes())
        reference = digest((transcript.replay.ROOT / "research-lock.json").read_bytes())
        pins, lod = {}, {}
        for route in ("integrated", "lan", "dedicated"):
            lod[route] = dict(distance=1024, effective_distance=1024,
                              source="server" if route == "dedicated" else "integrated")
            for mode in ("vanilla", "off", "on"):
                folder = self.root / route / mode
                folder.mkdir(parents=True)
                head = dict(schema="lod-replay-1", route=route, mode=mode, run=digest((route+mode).encode()),
                            reference_sha256=reference, workload_sha256=frozen)
                if mode != "vanilla":
                    head.update(candidate_sha256=client, vanilla_sha256=pins[route])
                events, observed = [], [dict(run=head["run"])]
                for tick in range(1, 21):
                    kinds = ["tick", "rng", "network", "visual"]
                    if tick == 1:
                        kinds[1:1] = "chunk input collision interaction light save".split()
                    if tick == 2:
                        kinds.insert(1, "reopen")
                    for kind in kinds:
                        seq = len(events)
                        if kind == "chunk":
                            value = source
                        elif kind == "input":
                            value = digest((fixture.spec / "steps.txt").read_bytes())
                        elif kind == "save":
                            value = test_lod_replay_audit.world(folder / f"save-{seq}", 42)
                        elif kind == "visual":
                            pixels = bytes([tick, 2, 3, 255]) * 32 * 18
                            (folder / f"visual-{seq}.rgba").write_bytes(pixels)
                            value = digest(pixels)
                        else:
                            data = lines([route, tick, seq, kind])
                            observed.append(dict(seq=seq, hex=data.hex()))
                            value = digest(data)
                        event = dict(seq=seq, tick=tick, kind=kind, sha256=value)
                        if kind == "tick" and mode != "vanilla":
                            event["lod"] = (dict(lod[route], active_tiles=8, resident_quads=32) if mode == "on" else
                                            dict(distance=0, effective_distance=0, source="none",
                                                 active_tiles=0, resident_quads=0))
                            observed[-1]["lod"] = event["lod"]
                        events.append(event)
                (folder / "events.jsonl").write_bytes(lines(head, *events))
                (folder / "observations.jsonl").write_bytes(lines(*observed))
                if mode == "vanilla":
                    pins[route] = digest(lines(head, *events))
        self.profile = self.root / "authority.json"
        self.profile.write_bytes(lines(dict(schema="horizon-authority-1", kind="synthetic", scenario="W08",
                                            cell="test", device="machine", workload_sha256=frozen,
                                            reference="generated", settings="tiny",
                                            heights={"world": [-64, 320]}, reference_sha256=reference, lod=lod,
                                            first_tick=1, ticks=20, framebuffer=[32, 18], vanilla_sha256=pins)))
        self.pins = dict(authority=digest(self.profile.read_bytes()), workload_sha256=frozen, cell="test",
                         scenario="W08", device="machine", client=client, synthetic=True,
                         reference="generated", settings_label="tiny", candidate="cd" * 20)
        self.receipt = self.root / "receipt.jsonl"
        self.on = self.root / "dedicated/on"

    def check(self, **kw):
        with tempfile.TemporaryFile() as stream:
            return transcript.verify(self.root, self.lock, self.world, self.profile, stream, **dict(self.pins, **kw))

    def review(self, **kw):
        with self.receipt.open("rb") as receipt:
            return transcript.verify(None, self.lock, self.world, self.profile, receipt, **dict(self.pins, **kw))

    def test_checked_bytes(self):
        result = self.check()
        self.assertEqual(result["kind"], "synthetic")
        self.assertEqual(result["source"]["chunks"], 2)
        self.assertEqual(result["pairs_checked"], 9)
        for route in result["routes"].values():
            self.assertEqual(route["on"]["active_ticks"], 20)
            for stream in route.values():
                self.assertEqual(stream["counts"]["visual"], 20)
        self.assertEqual(result, transcript.export(self.root, self.lock, self.world, self.profile,
                                                   self.receipt, **self.pins))
        self.assertEqual(result, self.review())
        data = self.receipt.read_bytes()
        self.assertNotIn(b"generated", data)
        self.assertNotIn(b"observations", data)
        for changed in [b"x", data[:-1], data+b"x", data.replace(b'"active_tiles":8', b'"active_tiles":0'),
                        data.replace(b'"kind":"network"', b'"kind":"rng"')]:
            self.receipt.write_bytes(changed)
            with self.assertRaises(ValueError):
                self.review()

    def test_public_commitments(self):
        output = transcript.export(self.root, self.lock, self.world, self.profile, self.receipt, **self.pins)
        data = self.receipt.read_bytes()
        streams = json.loads(self.lock.read_bytes())["files"]
        for pin in [output["source"]["sha256"], streams["inputs"], self.pins["client"]]:
            self.receipt.write_bytes(data.replace(pin.encode(), digest(b"other").encode()))
            with self.assertRaises(ValueError):
                self.review()
        rows = data.splitlines(keepends=True)
        # Both Horizon modes agree on an altered gameplay event. Java disagrees.
        for i in (3, 5):
            rows[i] = lines(dict(json.loads(rows[i]), sha256=digest(b"changed tick")))
        self.receipt.write_bytes(b"".join(rows))
        with self.assertRaisesRegex(ValueError, "parity mismatch"):
            self.review()

    def test_registered_rejects_synthetic(self):
        transcript.export(self.root, self.lock, self.world, self.profile, self.receipt, **self.pins)
        mapping = self.root / "mapping.jsonl"
        mapping.touch()
        shutil.copyfile(self.world, self.root / "world-inventory.jsonl")
        evidence = {role: dict(file=p.name, sha256=digest(p.read_bytes()))
                    for role, p in dict(mapping=mapping, authority=self.profile, parity=self.receipt).items()}
        planned = dict(reference_review=self.pins["authority"], captures=dict(workload=self.pins["workload_sha256"]),
                       workload="W08", device="machine", reference="generated", settings="tiny")
        with self.assertRaisesRegex(ValueError, "wrong acquisition"):
            transcript.registered(self.root, "test", planned, dict(evidence=evidence), self.pins["client"],
                                  self.pins["candidate"])

    def test_independent_approval(self):
        key = self.root / "synthetic-only"
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "synthetic", "-f", str(key)],
                       check=True)
        reviewer = " ".join(key.with_suffix(".pub").read_text().split()[:2])
        signature = self.root / "approval.sig"
        result = transcript.export(self.root, self.lock, self.world, self.profile, self.receipt, **self.pins)
        data = self.receipt.read_bytes()
        message = transcript.statement(result, digest(data), reviewer)
        signed = subprocess.run(["ssh-keygen", "-Y", "sign", "-f", str(key), "-n", "horizon-parity-1"],
                                input=message, check=True, capture_output=True)
        signature.write_bytes(signed.stdout)
        transcript.approved(self.review(), digest(data), reviewer, signature)
        for field in ("candidate", "observer_sha256", "workload_sha256", "authority_sha256", "binary_sha256"):
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "changed parity"):
                transcript.approved(dict(result, **{field: digest(b"other")}), digest(data), reviewer, signature)
        for mode in ("off", "on"):
            # All six Horizon tokens can change without disturbing Java or any gameplay event.
            for route in ("integrated", "lan", "dedicated"):
                token = digest((route+mode).encode()).encode()
                data = data.replace(token, digest(token).encode())
        self.receipt.write_bytes(data)
        with self.assertRaisesRegex(ValueError, "changed parity"):
            transcript.approved(self.review(), digest(data), reviewer, signature)

    def test_raw_observer_and_activity(self):
        transcript.export(self.root, self.lock, self.world, self.profile, self.receipt, **self.pins)
        self.receipt.write_bytes(self.receipt.read_bytes().replace(b'"active_tiles":8', b'"active_tiles":0', 1))
        with self.assertRaisesRegex(ValueError, "incomplete loaded"):
            self.review()
        path = self.on / "events.jsonl"
        data = path.read_bytes()
        path.write_bytes(data.replace(b'"active_tiles":8', b'"active_tiles":7'))
        with self.assertRaisesRegex(ValueError, "observed LOD"):
            self.check()
        path.write_bytes(data.replace(digest(b"dedicatedon").encode(), digest(b"foreign").encode()))
        with self.assertRaisesRegex(ValueError, "observed run"):
            self.check()

    def test_scope(self):
        for name, value in dict(synthetic=False, client=digest(b"wrong client"), cell="other", device="other",
                                reference="other", settings_label="other", scenario="W01", candidate="ef"*20,
                                authority=digest(b"x"), workload_sha256=digest(b"foreign")).items():
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.check(**{name: value})
        original = json.loads(self.profile.read_bytes())
        for field, value in dict(ticks=2, framebuffer=[8, 8], heights={"world": [0, 320]}).items():
            self.profile.write_bytes(lines(dict(original, **{field: value})))
            with self.subTest(field=field), self.assertRaises(ValueError):
                self.check(authority=digest(self.profile.read_bytes()))
        self.profile.write_bytes(b"x")
        with self.assertRaises(ValueError):
            self.check(authority=digest(b"x"))

    def test_full_height(self):
        rows = list(map(json.loads, self.columns.read_bytes().splitlines()))
        for key, value in dict(block=2, sky=17, height=319, column=True, omission=None).items():
            changed = list(map(json.loads, lines(*rows).splitlines()))
            if key == "column":
                changed[2]["column"] = value
            elif key == "omission":
                changed.pop()
            else:
                index = dict(block=1, sky=4, height=0)[key]
                changed[-1]["runs"][-1][index] = value
            self.columns.write_bytes(lines(*changed))
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.check()

    def test_colluding_modes(self):
        for mode in ("off", "on"):
            folder = self.root / "dedicated" / mode
            events = folder / "events.jsonl"
            rows = list(map(json.loads, events.read_bytes().splitlines()))
            visual = next(e for e in rows if e.get("kind") == "visual")
            pixels = folder / f"visual-{visual['seq']}.rgba"
            pixels.write_bytes(b"x" + pixels.read_bytes()[1:])
            visual["sha256"] = digest(pixels.read_bytes())
            events.write_bytes(lines(*rows))
        with self.assertRaisesRegex(ValueError, "parity mismatch"):
            self.check()

    def test_raw(self):
        files = [self.root / "registry.bin", self.root / "inputs.bin", self.root / "world/state",
                 self.root / "observer.bin",
                 self.on / "observations.jsonl", self.on / "save-6/level.dat",
                 self.on / "visual-9.rgba", self.on / "events.jsonl", self.world, self.lock]
        for path in files:
            original = path.read_bytes()
            path.write_bytes(b"x")
            with self.subTest(file=path.name), self.assertRaises(ValueError):
                self.check()
            path.write_bytes(original)
