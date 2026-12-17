import os
from unittest import mock

_ABSENT = object()


class patched_environment:
    """Patch the Python environment and native child environment without dropping empty inherited values.

    mock.patch.dict(os.environ, ...) restores os.environ by clearing it and re-adding every saved item.
    On Windows, restoring an empty inherited value such as GIT_CONFIG_VALUE_0 drops it from the native
    environment, so later Git commands see the matching GIT_CONFIG_COUNT and GIT_CONFIG_KEY_0 without a
    value and fail. Change only the keys being patched, and swap the Python mapping so the native
    environment keeps every untouched empty value.
    """

    def __init__(self, values=None, clear=False, **overrides):
        self.values = dict(values or {})
        self.values.update(overrides)
        self.clear = clear
        self.patch = None
        self.original = None
        self.saved = {}
        self.removed = {}

    def start(self):
        self.original = os.environ
        if self.clear:
            replacement = dict(self.values)
            for key in list(self.original):
                if key not in self.values and self.original[key] != "":
                    self.removed[key] = self.original[key]
                    del self.original[key]
        else:
            replacement = {**self.original, **self.values}
        for key, value in self.values.items():
            self.saved[key] = self.original.get(key, _ABSENT)
            self.original[key] = value
        self.patch = mock.patch.object(os, "environ", replacement)
        self.patch.start()
        return replacement

    def stop(self):
        if self.patch is None:
            return
        self.patch.stop()
        for key in self.removed:
            self.original[key] = self.removed[key]
        for key, original in self.saved.items():
            if original is _ABSENT:
                self.original.pop(key, None)
            else:
                self.original[key] = original
        self.patch = None

    def __enter__(self):
        return self.start()

    def __exit__(self, *exc_info):
        self.stop()
        return False
