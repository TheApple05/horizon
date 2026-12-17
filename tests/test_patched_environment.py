import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

from tests.environment import patched_environment

ROOT = Path(__file__).resolve().parents[1]


class PatchedEnvironmentTests(unittest.TestCase):
    def test_overlays_the_environment_and_restores_it(self):
        original = os.environ.get("HORIZON_TEST_ENVIRONMENT")
        with patched_environment({"HORIZON_TEST_ENVIRONMENT": "inside"}) as environment:
            self.assertEqual(environment["HORIZON_TEST_ENVIRONMENT"], "inside")
            self.assertIs(os.environ, environment)
        self.assertEqual(os.environ.get("HORIZON_TEST_ENVIRONMENT"), original)

        with patched_environment({"ONLY": "kept"}, clear=True):
            self.assertEqual(os.environ, {"ONLY": "kept"})
        self.assertEqual(os.environ.get("HORIZON_TEST_ENVIRONMENT"), original)

    def test_environment_overrides_reach_child_processes_and_restore(self):
        original = os.environ.get("HORIZON_TEST_ENVIRONMENT")
        with patched_environment({"HORIZON_TEST_ENVIRONMENT": "inside"}):
            self.assertEqual(self.child_environment(), "inside")
        self.assertEqual(os.environ.get("HORIZON_TEST_ENVIRONMENT"), original)

        os.environ["HORIZON_REMOVED_BY_CLEAR"] = "present"
        try:
            with patched_environment({"ONLY": "kept"}, clear=True):
                self.assertEqual(self.child_environment("ONLY"), "kept")
                self.assertEqual(self.child_environment("HORIZON_REMOVED_BY_CLEAR"), "None")
        finally:
            os.environ.pop("HORIZON_REMOVED_BY_CLEAR", None)
        self.assertEqual(self.child_environment("HORIZON_REMOVED_BY_CLEAR"), "None")

    def test_empty_inherited_git_setting_still_reaches_later_git_commands(self):
        env = os.environ.copy()
        index = int(env.get("GIT_CONFIG_COUNT", "0"))
        env["GIT_CONFIG_COUNT"] = str(index + 1)
        env[f"GIT_CONFIG_KEY_{index}"] = "horizon.fixture"
        env[f"GIT_CONFIG_VALUE_{index}"] = ""

        script = textwrap.dedent("""\
            import os
            import subprocess
            import sys
            import tempfile
            from tests.environment import patched_environment

            for clear in (False, True):
                with patched_environment({"HORIZON_TEST_ENVIRONMENT": "inside"}, clear=clear):
                    assert os.environ["HORIZON_TEST_ENVIRONMENT"] == "inside"
                    assert subprocess.run(
                        [sys.executable, "-c", "import os; print(os.environ.get('HORIZON_TEST_ENVIRONMENT'))"],
                        capture_output=True, text=True, check=True).stdout.strip() == "inside"
                with tempfile.TemporaryDirectory() as folder:
                    subprocess.run(["git", "init", "-q"], cwd=folder, check=True)
        """)
        result = subprocess.run([sys.executable, "-c", script], cwd=ROOT, env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)

    @staticmethod
    def child_environment(name="HORIZON_TEST_ENVIRONMENT"):
        return subprocess.run(
            [sys.executable, "-c", f"import os; print(os.environ.get({name!r}))"],
            capture_output=True, text=True, check=True).stdout.strip()


if __name__ == "__main__":
    unittest.main()
