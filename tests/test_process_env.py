import os
from pathlib import Path
import subprocess
import sys
import textwrap
import unittest

from tests.process_env import patch_environ


class ProcessEnvironmentTests(unittest.TestCase):
    def test_unrelated_empty_git_setting_still_reaches_git(self):
        # Give a fresh interpreter an actual inherited empty value, even on Windows.
        env = os.environ.copy()
        index = int(env.get("GIT_CONFIG_COUNT", "0"))
        env.update({"GIT_CONFIG_COUNT": str(index + 1), f"GIT_CONFIG_KEY_{index}": "fixture.empty",
                    f"GIT_CONFIG_VALUE_{index}": ""})
        script = textwrap.dedent("""
            import subprocess
            from tests.process_env import patch_environ

            with patch_environ({"GIT_CONFIG_NOSYSTEM": "1"}):
                pass
            subprocess.run(["git", "config", "--get", "fixture.empty"], check=True)
        """)
        result = subprocess.check_output([sys.executable, "-c", script], env=env, text=True,
                                         cwd=Path(__file__).resolve().parents[1])
        self.assertEqual(result, "\n")

    def test_nested_overrides_reach_children_and_unwind_on_error(self):
        with patch_environ({"HORIZON_TEST_OUTER": "outer"}) as env:
            env.pop("HORIZON_TEST_INNER", None)
            with self.assertRaisesRegex(ValueError, "inside"):
                with patch_environ({"HORIZON_TEST_INNER": "inner"}):
                    del os.environ["HORIZON_TEST_OUTER"]
                    child = "import os; print(os.environ['HORIZON_TEST_INNER'], 'HORIZON_TEST_OUTER' in os.environ)"
                    self.assertEqual(subprocess.check_output([sys.executable, "-c", child], text=True), "inner False\n")
                    raise ValueError("inside")
            self.assertEqual(os.environ["HORIZON_TEST_OUTER"], "outer")
            self.assertNotIn("HORIZON_TEST_INNER", os.environ)
