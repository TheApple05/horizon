#!/usr/bin/env python3
"""Reject local game artifacts even when somebody uses git add -f."""

import argparse
from pathlib import PurePosixPath
import subprocess
import sys

PRIVATE_ROOTS = {".local", "decompiled", "minecraft", "assets", "run", "logs"}
PRIVATE_EXTENSIONS = {".jar", ".class", ".jfr", ".hprof", ".java"}
ORIGINAL_JDK_TOOLS = {"tools/JfrSummary.java", "tests/java/JfrFixture.java"}
# The prepared folder's files in one file (crates/horizon-core/src/prepared_files.rs): Mojang's data.
PRIVATE_NAMES = {"horizon-data.bin"}


# Older development branches carry original tooling absent from main. The
# all-ref audit can identify those exact versions without granting a path
# exception to current checkouts, pull requests or pushes.
ARCHIVED_TOOLS = {
    "tools/JavaCharacterTables.java": {"b13273ac4e9c1d07ccfcbc442dedbad10f2a9537"},
    "tools/fixtures/paper-trace-plugin/PaperTrace.java": {
        "1e6a5fbdf1bace2e331d813073fa2a20f387e64b",
        "7cc3c14ab92dc1b7c6e673791fd2fc45263c9ed1",
        "dfcb96b83e064220373e3ab5fbcb10018bb90d32",
    },
    "tools/refactors/api-pr3/JsonNbtOracle.java": {"a295e34d28203d94dc71576720f262a9c36e7654"},
}


def archived_tool_only(path):
    accepted = ARCHIVED_TOOLS.get(path)
    if not accepted:
        return False
    command = ["git", "--no-replace-objects", "log", "--full-history", "--no-renames", "-m", "--root"]
    # Never excuse a file introduced in the checked out branch, even if it
    # was later removed. Only other refs can contain these historical tools.
    if subprocess.check_output([*command, "-1", "--format=%H", "HEAD", "--", path]):
        return False
    raw = subprocess.check_output([*command, "--format=", "--raw", "--no-abbrev", "-z",
                                   "--all", "--", path])
    fields = raw.split(b"\0")
    if not raw or fields.pop() or len(fields) % 2:
        return False
    seen = False
    for header, name in zip(fields[::2], fields[1::2]):
        parts = header.lstrip(b"\n").split()
        if name != path.encode() or len(parts) != 5 or not parts[0].startswith(b":"):
            return False
        before, after, old, new, _ = parts
        for mode, oid in [(before[1:], old), (after, new)]:
            if mode == b"000000" and oid == b"0" * 40:
                continue
            if mode != b"100644" or oid.decode("ascii") not in accepted:
                return False
            seen = True
    return seen


def prohibited(path):
    parsed = PurePosixPath(path)
    # Original JDK-only tools are an exact allowlist; recovered game Java stays private.
    if path in ORIGINAL_JDK_TOOLS:
        return False
    # Original Horizon mod sources may also be tracked.
    if parsed.suffix == ".java" and path.startswith(("mods/horizon/src/", "mods/horizon-lab/src/")):
        return not ("/dev/horizonlab/" in path)
    return (
        bool(parsed.parts and parsed.parts[0] in PRIVATE_ROOTS)
        or parsed.suffix.lower() in PRIVATE_EXTENSIONS
        or parsed.name in PRIVATE_NAMES
    )


def paths_in_repository(history=False, revisions=None):
    if not history:
        result = subprocess.check_output(["git", "ls-files", "-z"])
        return result.decode("utf-8").split("\0")
    # An empty push (including deletions only) must not fall back to HEAD or --all.
    if revisions is not None and not revisions:
        return []
    roots = ["--all"] if revisions is None else revisions
    # Include diffs against merge parents so merge-resolution-only artifacts are caught.
    # Git pushes the stored objects, not the history presented by local replace refs.
    result = subprocess.check_output(["git", "--no-replace-objects", "log", "--format=", "--name-only",
                                      "--no-renames", "-z", "-m", *roots, "--"])
    return [path.lstrip("\n") for path in result.decode("utf-8").split("\0")]


def pushed_revisions(stream):
    """Read Git's pre-push ref updates and retain the non-deleted local object IDs."""
    revisions = []
    for line in stream:
        _local_ref, local_oid, _remote_ref, _remote_oid = line.split()
        if local_oid.strip("0"):
            revisions.append(local_oid)
    return revisions


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--history", action="store_true", help="Inspect paths in all local Git history")
    mode.add_argument("--pre-push", action="store_true", help="Inspect history reachable from Git's ref updates on stdin")
    # CI's pull requests: only the commits a merge would add, not every ref's whole history.
    mode.add_argument("--range", metavar="BASE..HEAD", help="Inspect the commits of a revision range")
    args = parser.parse_args()
    revisions = pushed_revisions(sys.stdin) if args.pre_push else [args.range] if args.range else None
    history = args.history or args.pre_push or bool(args.range)
    paths = paths_in_repository(history, revisions)
    rejected = sorted({path for path in paths if path and prohibited(path)})
    if any(p == "roadmap/1to1/evidence" or p.startswith("roadmap/1to1/evidence/") for p in paths):
        if __package__:
            from .horizon_proof.packet_files import git_packets
        else:
            from horizon_proof.packet_files import git_packets
        try:
            git_packets(history, revisions)
        except (ValueError, KeyError, TypeError, AttributeError):
            print("Unsafe or incomplete public evidence packet.", file=sys.stderr)
            return 1
    if args.history:
        rejected = [path for path in rejected if not archived_tool_only(path)]
    if rejected:
        print("Private game/profiling artifacts must stay outside Git:", file=sys.stderr)
        for path in rejected:
            print(f"  {path}", file=sys.stderr)
        return 1
    print("Public tree check passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
