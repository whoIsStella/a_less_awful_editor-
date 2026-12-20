"""Reuse the worker backend only when its stamp, bytes and mode agree."""
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest


SPEC = importlib.util.spec_from_file_location("ale_worker_build", Path(__file__).with_name("build.py"))
build = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(build)


class BackendCache(unittest.TestCase):
    def setUp(self):
        cache = tempfile.TemporaryDirectory()
        self.addCleanup(cache.cleanup)
        self.binary = Path(cache.name) / "backend"
        self.binary.write_bytes(b"fixture")
        self.binary.chmod(0o700)
        self.stamp = Path(cache.name) / "stamp.json"
        self.metadata = {
            "revision": build.REVISION,
            "fingerprint": "inputs",
            "backend_sha256": hashlib.sha256(b"fixture").hexdigest(),
        }
        self.stamp.write_text(json.dumps(self.metadata))

    def current(self):
        return build.current_backend(self.binary, self.stamp, "inputs")

    def test_cached_binary_must_be_executable_and_intact(self):
        self.assertTrue(self.current())
        self.binary.chmod(0o600)
        self.assertFalse(self.current())
        self.binary.chmod(0o700)
        self.binary.write_bytes(b"partial")
        self.assertFalse(self.current())
        self.binary.unlink()
        self.assertFalse(self.current())

    def test_incomplete_or_stale_metadata_forces_relink(self):
        self.stamp.unlink()
        self.assertFalse(self.current())
        for contents in ("{", "[]", "{}", json.dumps(self.metadata | {"revision": "old"}),
                         json.dumps(self.metadata | {"fingerprint": "old"})):
            with self.subTest(contents=contents):
                self.stamp.write_text(contents)
                self.assertFalse(self.current())


if __name__ == "__main__":
    unittest.main()
