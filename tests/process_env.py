"""Temporary process environment changes for tests that also run child processes."""
import os
from contextlib import contextmanager


@contextmanager
def patch_environ(values=None):
    """Restore only changed entries. patch.dict clears and rewrites even untouched
    entries, and on Windows writing an empty value removes it from the environment
    inherited by children (for example, Git's GIT_CONFIG_VALUE_0).
    """
    before = os.environ.copy()
    try:
        if values:
            os.environ.update(values)
        yield os.environ
    finally:
        for key in os.environ.keys() - before.keys():
            del os.environ[key]
        for key, value in before.items():
            if os.environ.get(key) != value:
                os.environ[key] = value
