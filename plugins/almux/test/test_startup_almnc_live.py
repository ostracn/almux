"""The listings are shortened by the installed almnc through almux's worker (skipped when almnc is not importable)."""
import os
import sys
import unittest
from importlib.util import find_spec
from unittest import mock

from test_startup import Harness, make_body
from startup import almnc, worker


@unittest.skipUnless(find_spec("getalmnc"), "almnc not installed")
class TestLiveAlmnc(Harness):
    def test_worker_defers_cold_tool_through_almnc(self):
        self.pin()
        mock.patch.stopall()  # use the real almnc here
        orig = almnc.subprocess.Popen
        with mock.patch.dict(os.environ, {"ALMNC_HOME": str(self.home / "almnc")}), mock.patch.object(almnc.subprocess, "Popen", lambda cmd, **k: orig([sys.executable, "-B", "-m", "getalmnc", "worker"], **k)):
            almnc._worker = None
            almnc._incompatible = False
            out = worker.rewrite(self.db, self.sessions, "tok", {}, make_body(tools=[{"name": "ToolSearch", "input_schema": {}}, {"name": "Artifact", "input_schema": {}}]))
        if almnc._worker:
            almnc._worker.kill()
            almnc._worker.wait(10)
        almnc._worker = None
        self.assertTrue(out["tools"][1]["defer_loading"])


if __name__ == "__main__":
    unittest.main()
