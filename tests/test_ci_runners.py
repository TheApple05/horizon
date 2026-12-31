"""Which jobs may run on our own runners (docs/ci-runners.md).

- horizon-light (playhorizon's and other small runners, which refuse a fork's pull request): main's own scripts only.
- horizon-checks (isolated runners that take any pull request, forks included): no secret and no token that writes.
- Neither takes a job that holds a secret or whose token can push, publish or start workflows: playhorizon is a
  partner's server, and a checks runner keeps what a fork's job left behind.
"""
import os
import re
import shutil
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"
BASH = shutil.which("bash") if os.name != "nt" else shutil.which(
    "bash", path=str(Path(shutil.which("git") or "git").resolve().parents[1] / "bin"))
LIGHT = ("horizon-light", "playhorizon-light", "playhorizon-ci")
CHECKS = ("horizon-checks",)
FORK_GUARD = "github.event.pull_request.head.repo.full_name == github.repository"
TRUSTED_WRITES = re.compile(r"^\s*(contents|actions|packages|id-token|deployments|attestations): write", re.M)
# actions: write can start workflows too; cancel-on-close needs it to cancel runs and runs no checkout at all.
CANCELS_RUNS = {"cancel-on-close.yml cancel"}


def jobs(text):
    """(name, block) for each job of a workflow, by indentation (two spaces under `jobs:`)."""
    body = text.split("\njobs:\n", 1)[1]
    parts = re.split(r"^  ([A-Za-z0-9_-]+):\n", body, flags=re.M)
    return list(zip(parts[1::2], parts[2::2]))


def triggers(text):
    head = text.split("\njobs:\n", 1)[0]
    on = re.search(r"^on:\n((?:[ #].*\n|\n)*)", head, re.M)
    return set(re.findall(r"^  ([a-z_]+):", on.group(1), re.M)) if on else set()


def runs_on(block):
    """The job's runs-on value, a folded (`>-`) one included."""
    lines = block.splitlines()
    for i, line in enumerate(lines):
        if line.strip().startswith("runs-on:"):
            value = line.split("runs-on:", 1)[1].strip()
            if value in (">-", ">", "|"):
                indent = len(line) - len(line.lstrip()) + 2
                # The folded lines right under it.
                folded = []
                for l in lines[i + 1:]:
                    if not l.startswith(" " * indent):
                        break
                    folded.append(l.strip())
                value = " ".join(folded)
            return value
    return ""


def routed():
    """(where, triggers, workflow text, job block, runs-on, pools) for every job that can run on our runners."""
    for path in sorted(WORKFLOWS.glob("*.yml")):
        text = path.read_text()
        on = triggers(text)
        for name, block in jobs(text):
            value = runs_on(block)
            pools = {pool for pool, labels in (("light", LIGHT), ("checks", CHECKS))
                     if any(f'"{label}"' in value for label in labels)}
            if pools:
                yield f"{path.name} {name}", on, text, block, value, pools


class OwnRunnerTests(unittest.TestCase):
    def test_every_job_on_our_runners_can_go_back_to_github(self):
        count = 0
        for where, _, _, _, value, pools in routed():
            count += 1
            self.assertIn("vars.SELF_HOSTED_CI != 'off'", value, where)
            self.assertTrue(value.endswith("|| 'ubuntu-latest' }}"), where)
            if "checks" in pools:
                # The desktop paused: every checks job back to GitHub, the bots stay.
                self.assertIn("vars.SELF_HOSTED_CI != 'light'", value, where)
        self.assertGreaterEqual(count, 10)

    def test_light_runners_take_main_code_only(self):
        for where, on, _, block, _, pools in routed():
            if "light" not in pools:
                continue
            if "pull_request" in on:
                job_if = next((l for l in block.splitlines() if l.strip().startswith("if:")), "")
                self.assertIn(FORK_GUARD, job_if, f"{where}: a fork's pull request")
            if "pull_request_target" in on:
                # main's code only: every checkout is main's.
                self.assertEqual(block.count("uses: actions/checkout"), block.count("ref: main"), where)

    def test_no_secret_or_writing_token_on_our_runners(self):
        for where, _, text, block, _, pools in routed():
            self.assertNotIn("secrets.", block, where)
            self.assertNotIn("environment:", block, where)
            head = text.split("\njobs:\n", 1)[0]
            for part in (block, head):
                writes = {m.group(1) for m in TRUSTED_WRITES.finditer(part)}
                if where in CANCELS_RUNS:
                    writes -= {"actions"}
                    self.assertNotIn("actions/checkout", block, where)
                self.assertEqual(writes, set(), where)
            if "checks" in pools:
                # A checks runner keeps what a fork's job left: its jobs' tokens write nothing at all.
                self.assertNotRegex(block, r":\s*write", where)
                self.assertNotRegex(head, r":\s*write", where)

    def test_checks_split_between_both_pools(self):
        ci = (WORKFLOWS / "ci.yml").read_text()
        verify = dict(jobs(ci))["verify"]
        value = runs_on(verify)
        # A pull request by the last digit of its number unless SELF_HOSTED_CI=all; main's pushes keep GitHub's cache.
        self.assertIn("github.event_name == 'pull_request' && (", value)
        self.assertIn("vars.SELF_HOSTED_CI == 'all'", value)
        self.assertIn("endsWith(format('{0}', github.event.pull_request.number), '0')", value)
        self.assertNotIn(FORK_GUARD, value)
        self.assertEqual(value, runs_on(dict(jobs(ci))["launcher"]))

    def test_the_light_runners_refuse_forks_themselves(self):
        script = (ROOT / "tools/ci/checks-runners.sh").read_text()
        self.assertIn("ACTIONS_RUNNER_HOOK_JOB_STARTED=$shared/job-started.sh", script)
        self.assertIn('.pull_request.head.repo.full_name // "unknown"', script)
        self.assertIn('if [ "$head" != "${GITHUB_REPOSITORY:-}" ]', script)


class LauncherReleaseBoundaryTests(unittest.TestCase):
    def setUp(self):
        self.workflow = (WORKFLOWS / "launcher.yml").read_text()
        self.workflow_jobs = dict(jobs(self.workflow))

    def test_non_main_source_uses_main_workflow(self):
        head = self.workflow.split("\njobs:\n", 1)[0]
        self.assertEqual(triggers(self.workflow), {"push", "schedule", "repository_dispatch"})
        self.assertIn("branches: [main]", head)
        self.assertNotIn("workflow_dispatch:", head)
        decide = self.workflow_jobs["decide"]
        self.assertEqual(decide.count("uses: actions/checkout"), 1)
        self.assertIn('git check-ref-format "refs/heads/$REQUESTED_REF"', decide)
        self.assertIn('git rev-parse --verify "refs/remotes/origin/$REQUESTED_REF^{commit}"', decide)
        self.assertIn("HEAD_SHA: ${{ steps.source.outputs.head ||", decide)

    @unittest.skipUnless(BASH, "the release decision runs in Bash")
    def test_only_main_releases_get_authority(self):
        mode = self.workflow_jobs["decide"].split("- id: mode\n", 1)[1].split("- id: source\n", 1)[0]
        script = textwrap.dedent(mode.split("run: |\n", 1)[1].split("\n      #", 1)[0])
        for event, branch, source, dry, trusted in [
            ("push", "main", "", "", True),
            ("schedule", "main", "", "", True),
            ("push", "launcher", "", "", False),
            ("repository_dispatch", "main", "", "null", False),
            ("repository_dispatch", "main", "main", "true", False),
            ("repository_dispatch", "main", "main", '"false"', False),
            ("repository_dispatch", "main", "launcher", "false", False),
            ("repository_dispatch", "main", "main", "false", True),
        ]:
            with self.subTest(event=event, branch=branch, source=source, dry=dry), tempfile.TemporaryDirectory() as temp:
                env = dict(os.environ, GITHUB_EVENT_NAME=event, GITHUB_REF=f"refs/heads/{branch}",
                           REQUESTED_REF=source, REQUESTED_DRY_RUN=dry, GITHUB_OUTPUT="output")
                subprocess.run([BASH, "-eu", "-c", script], env=env, cwd=temp, check=True)
                outputs = dict(line.split("=") for line in (Path(temp) / "output").read_text().splitlines())
                self.assertEqual(outputs, {"trusted": str(trusted).lower(), "dry_run": str(not trusted).lower()})

    def test_release_authority_requires_trusted_decision(self):
        build = self.workflow_jobs["build"]
        runner = runs_on(build)
        self.assertIn("needs.decide.outputs.trusted == 'true' && (vars.MAC_RUNNER", runner)
        self.assertIn("|| 'macos-latest'", runner)
        self.assertNotIn("horizon-nightly", runner)
        self.assertIn("needs.decide.outputs.trusted == 'true' && secrets.HORIZON_CURSEFORGE_API_KEY", build)
        self.assertIn("needs.decide.outputs.trusted == 'true' && github.token", build)
        self.assertNotIn("rust-cache", build)
        self.assertIn("if: runner.os == 'macOS' && needs.decide.outputs.trusted == 'true'", build)
        self.assertIn("MACOS_SIGN_IDENTITY: ${{ needs.decide.outputs.trusted == 'true'", build)
        sign = self.workflow_jobs["sign"]
        self.assertIn("needs.decide.outputs.trusted == 'true' && secrets.RELEASE_SIGNING_KEY", sign)
        self.assertIn("needs.decide.outputs.trusted == 'true' && 'release'", sign)
        writers = [name for name, job in self.workflow_jobs.items() if TRUSTED_WRITES.search(job)]
        self.assertEqual(writers, ["release"])
        release = self.workflow_jobs["release"]
        self.assertIn("if: needs.decide.outputs.trusted == 'true' && github.ref == 'refs/heads/main'", release)
        self.assertNotIn("actions/checkout", release)


if __name__ == "__main__":
    unittest.main()
