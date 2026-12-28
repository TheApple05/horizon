"""Allow only review inputs and outputs. Never walk through links to discover a packet."""

from contextlib import contextmanager
from hashlib import sha256
import json
from pathlib import PurePosixPath
import re
import stat
import subprocess

from .frames import COLUMNS
from .frontier import COSTS
from .proof_check import EVIDENCE, require, unique

ROOT = "roadmap/1to1/evidence"
SUFFIX = dict(authority=".json", parity=".jsonl", parity_approval=(".sig", ".sshsig"),
              presentation=".json", input=".csv", native_frames=".csv", comparisons=".json",
              bound_review=".json", counterexample_search=".json")
PROFILES = dict(mapping=("mapping-plan.jsonl", "workload-lock.json", "world-inventory.jsonl"),
                presentation=("profile.json", *(key + ".csv" for key in COLUMNS)),
                mods=("mods-profile.json",), storage=("storage-profile.json",),
                comparisons=("review-profile.json", "baseline-observations.json"))


def check(names, open_blob):
    """Check relative POSIX file names before opening any declared path."""
    wanted = set()

    def expect(name):
        require(name in names, "missing or unsafe packet file")
        wanted.add(name)
        return name

    def document(name):
        with open_blob(expect(name)) as stream:
            return json.load(stream, object_pairs_hook=unique)

    plans = document("plan.json")["cells"]
    cells = document("report.json")["cells"]
    require(set(plans) == set(cells) and cells, "wrong packet cells")
    for cell, plan in plans.items():
        refs = cells[cell]["evidence"]
        roles = set(EVIDENCE)
        if "reference_reviewer" in plan:
            roles.add("parity_approval")
        if "mapping_compute" in plan["captures"]:
            roles.update(("mapping_residency", "mapping_compute"))
        require(set(refs) == roles, "unexpected or missing packet role")
        for key, ref in refs.items():
            require(set(ref) == {"file", "sha256"}, "unexpected packet attachment")
            file = PurePosixPath(expect(ref["file"]))
            require(file.name.endswith(SUFFIX.get(key, ".jsonl")), "wrong packet file type")
            siblings = PROFILES.get(key, ())
            if key in {"compute", "residency", "mapping_compute", "mapping_residency"}:
                siblings = (key.removeprefix("mapping_") + "-profile.json",)
            for other in siblings:
                expect(str(file.with_name(other)))

        # Only the reviewed non-null bounds and named challenges have companions.
        review = PurePosixPath(refs["comparisons"]["file"]).parent
        profile = document(str(review / "review-profile.json"))
        for key, value in profile["bounds"].items():
            if value is not None:
                require(key in COSTS, "invalid bound ID")
                expect(str(review / f"bound-source-{key}.json"))
        for key in profile["challenges"]:
            require(re.fullmatch("[a-z0-9_-]{1,40}", key), "invalid challenge ID")
            expect(str(review / f"challenge-{key}.jsonl"))

        # The storage reducer separately verifies every live filename, size and
        # digest against the final ledger. Do not allow the entire image tree.
        storage = PurePosixPath(refs["storage"]["file"]).parent
        image = storage / "storage-image"
        for path in document(str(storage / "storage-profile.json"))["canonical"]:
            require(re.fullmatch(r"[0-9]+/r\.-?[0-9]+\.-?[0-9]+\.hlod", path), "invalid public region")
            expect(str(image / path))
        # The generated image can include the index in the final allocation
        # ledger. Never infer permission from the presence of an index file.
        extras = dict(plan.get("public_storage", {}))
        live = {}
        with open_blob(refs["storage"]["file"]) as stream:
            while line := stream.readline(65537):
                require(len(line) <= 65536, "oversized ledger event")
                event = json.loads(line, object_pairs_hook=unique)
                path = event.get("path")
                if path and not path.endswith(".hlod"):
                    if event["sha256"] is None:
                        live.pop(path, None)
                    else:
                        live[path] = event["sha256"]
        if "index" in live:
            extras.setdefault("index", live["index"])
        require(extras == live, "unlisted or changed storage companion")
        for path, pin in extras.items():
            require(re.fullmatch(r"(?:[0-9]+/)?(?:index|dictionary|rollback)(?:[.-][0-9]+)?", path),
                    "unsupported storage companion")
            with open_blob(expect(str(image / path))) as stream:
                checksum = sha256()
                for block in iter(lambda: stream.read(1 << 20), b""):
                    checksum.update(block)
                require(checksum.hexdigest() == pin, "changed storage companion")
    require(wanted == names, "unlisted packet file")


def validate(names, open_blob):
    folded = set()
    for name in names:
        path = PurePosixPath(name)
        require(path.as_posix() == name and not path.is_absolute() and ".." not in path.parts
                and "\\" not in name and name.isprintable() and name.casefold() not in folded,
                "unsafe packet path")
        folded.add(name.casefold())
        require(path.name.casefold() not in ("columns.jsonl", "observations.jsonl")
                and path.suffix.casefold() not in (".rgba", ".nbt", ".mca", ".mcc", ".mcr", ".dat",
                                                   ".dat_old", ".bin"), "private capture in packet")
    check(names, open_blob)


def directory(root):
    require(root.resolve() == root and root.is_dir(), "linked or missing packet")
    names = set()
    folders = [root]
    while folders:
        entries = list(folders.pop().iterdir())
        require(entries, "empty packet directory")
        for item in entries:
            info = item.lstat()
            if stat.S_ISDIR(info.st_mode):
                folders.append(item)
            else:
                require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1, "linked or special packet entry")
                names.add(item.relative_to(root).as_posix())
    validate(names, lambda name: (root / name).open("rb"))


def git_packets(history, revisions):
    """Inspect the index or each change, including files removed before the final checkout."""
    def git(*args):
        return subprocess.check_output(["git", "--no-replace-objects", *args])

    if history:
        roots = ["--all"] if revisions is None else revisions
        commits = git("log", "--full-history", "-m", "--format=%H", *roots, "--", ROOT)
        snapshots = (git("ls-tree", "-rz", commit, "--", ROOT) for commit in set(commits.decode().split()))
    else:
        snapshots = [git("ls-files", "--stage", "-z", "--", ROOT)]
    for snapshot in snapshots:
        runs = {}
        for record in snapshot.split(b"\0"):
            if not record:
                continue
            header, path = record.decode().split("\t", 1)
            mode, middle, end = header.split()
            require(mode in ("100644", "100755") and (history or end == "0"), "linked or special packet entry")
            run, sep, rel = path.removeprefix(ROOT + "/").partition("/")
            require(sep and re.fullmatch("[a-z0-9][a-z0-9_-]{0,79}", run), "invalid packet location")
            runs.setdefault(run, {})[rel] = end if history else middle
        for files in runs.values():
            @contextmanager
            def open_blob(name):
                args = ["git", "--no-replace-objects", "cat-file", "blob", files[name]]
                with subprocess.Popen(args, stdout=subprocess.PIPE) as proc:
                    with proc.stdout:
                        yield proc.stdout
                    require(proc.wait() == 0, "unreadable packet blob")

            validate(set(files), open_blob)
