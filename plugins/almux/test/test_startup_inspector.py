"""Inspector regression tests: the startup suite must pass where almnc is not installed (as CI runs it), must not
launch the almnc the environment points at, and an almnc without startup-only support is launched only once."""
import importlib
import io
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

import test_startup  # noqa: F401  puts plugins/almux on sys.path
from test_startup import make_body
from startup import almnc

HERE = Path(__file__).resolve().parent

# An almnc from before startup-only support: records each launch, answers hello without "startup_only".
OLD_ALMNC = """
import json, sys
with open(sys.argv[1], "a", encoding="utf-8") as out:
    print("launched", file=out)
for line in sys.stdin:
    msg = json.loads(line)
    reply = {"ok": True, "name": "almnc", "version": "0.2.0", "protocol": 1, "capabilities": ["rewrite", "observe"]}
    print(json.dumps({"id": msg.get("id"), **reply}), flush=True)
"""


def launcher(folder, source, marker):
    """A fake almnc reached the way users reach it, through ALMUX_ALMNC."""
    script = folder / "fake_almnc.py"
    script.write_text(textwrap.dedent(source), encoding="utf-8")
    if os.name == "nt":
        path = folder / "almnc.bat"
        path.write_text(f'@"{sys.executable}" -B "{script}" "{marker}"\r\n', encoding="utf-8")
    else:
        path = folder / "almnc"
        path.write_text(f'#!/bin/sh\nexec "{sys.executable}" -B "{script}" "{marker}"\n', encoding="utf-8")
        path.chmod(0o755)
    return path


class TestNativeRoutingWithoutAlmnc(unittest.TestCase):
    def test_native_routing_does_not_error_without_getalmnc(self):
        # startup/native_https.py imports getalmnc at module level; CI does not install it.
        with mock.patch.dict(sys.modules, {"getalmnc": None}):
            sys.modules.pop("test_startup_regressions", None)
            sys.modules.pop("startup.native_https", None)
            module = importlib.import_module("test_startup_regressions")
            result = unittest.TextTestRunner(stream=io.StringIO()).run(
                unittest.defaultTestLoader.loadTestsFromTestCase(module.NativeRouting))
        self.assertEqual([str(test) for test, _ in result.errors + result.failures], [],
                         "NativeRouting errors where getalmnc is not installed")


class TestSuiteDoesNotNeedInstalledAlmnc(unittest.TestCase):
    def test_worker_and_recall_tests_pass_without_launching_almnc(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            marker = tmp / "launches.txt"
            env = {**os.environ, "ALMUX_ALMNC": str(launcher(tmp, OLD_ALMNC, marker)), "ALMNC_HOME": str(tmp / "home")}
            # -S hides any installed getalmnc, as on CI.
            run = subprocess.run([sys.executable, "-B", "-S", "-m", "unittest",
                                  "test_startup.TestMemoryRecall", "test_startup.TestWorkerProcess"],
                                 cwd=HERE, env=env, capture_output=True, text=True, timeout=300)
            launched = marker.exists()
        self.assertEqual(run.returncode, 0, "these tests need a current almnc installed:\n" + run.stderr[-3000:])
        self.assertFalse(launched, "these tests launch the almnc the environment points at (the owner's real store)")


class TestIncompatibleAlmncLaunchedOnce(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        almnc._worker = None
        self.addCleanup(self.stop_worker)

    def stop_worker(self):
        proc = getattr(almnc, "_worker", None)
        for step in (lambda: proc.kill(), lambda: proc.wait(10)):
            try:
                step()
            except Exception:
                pass
        almnc._worker = None

    def test_almnc_without_startup_only_is_not_relaunched_every_request(self):
        marker = self.dir / "launches.txt"
        settings = {"startup": {}, "skills": {}, "tools": {}}
        with mock.patch.dict(os.environ, {"ALMUX_ALMNC": str(launcher(self.dir, OLD_ALMNC, marker))}), \
             mock.patch("sys.stderr", io.StringIO()):
            first = almnc.rewrite(make_body(), "s1", {}, "prof", "generic", settings)
            second = almnc.rewrite(make_body(), "s1", {}, "prof", "generic", settings)
        self.assertEqual((first, second), (None, None))
        launches = marker.read_text(encoding="utf-8").splitlines() if marker.exists() else []
        self.assertLessEqual(len(launches), 1, "an almnc known to lack startup_only is launched again for every request")


if __name__ == "__main__":
    unittest.main()
