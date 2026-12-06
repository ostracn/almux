"""Inspector regression tests for startupEngine: almnc must never block a request or send what an almnc without
host startup-only support produces. Each fake almnc is reached the way users reach it, through ALMUX_ALMNC."""
import os
import sys
import tempfile
import textwrap
import threading
import unittest
from pathlib import Path
from unittest import mock

from test_startup import make_body
from startup import engine_almnc

# Answers exactly as almnc 0.2.0 on main does: hello without any startup-only capability, and a rewrite that ignores
# "layers" and "settings" and returns its whole pipeline's body (here, routing changed the model).
OLD_ALMNC = """
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("call") == "hello":
        reply = {"ok": True, "name": "almnc", "version": "0.2.0", "protocol": 1, "capabilities": ["rewrite", "observe"]}
    elif msg.get("call") == "rewrite":
        body = json.loads(msg["body"])
        body["model"] = "routed-by-full-pipeline"
        reply = {"ok": True, "body": json.dumps(body), "beta": ""}
    else:
        reply = {"ok": False, "error": "unknown call %r" % msg.get("call")}
    print(json.dumps({"id": msg.get("id"), **reply}), flush=True)
"""

# Starts and reads every request but never answers, as an almnc stuck on a locked store would.
HUNG_ALMNC = """
import sys
for line in sys.stdin:
    pass
"""


class TestAlmncEngineGuards(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        engine_almnc._worker = None
        self.addCleanup(self.stop_worker)

    def stop_worker(self):
        proc = getattr(engine_almnc, "_worker", None)
        for kill in (lambda: proc.stdin.close(), lambda: proc.kill(), lambda: proc.wait(10)):
            try:
                kill()
            except Exception:
                pass
        engine_almnc._worker = None

    def fake(self, source):
        script = self.dir / "fake_almnc.py"
        script.write_text(textwrap.dedent(source), encoding="utf-8")
        if os.name == "nt":
            launcher = self.dir / "almnc.bat"
            launcher.write_text(f'@"{sys.executable}" -B "{script}" %*\r\n', encoding="utf-8")
        else:
            launcher = self.dir / "almnc"
            launcher.write_text(f'#!/bin/sh\nexec "{sys.executable}" -B "{script}" "$@"\n', encoding="utf-8")
            launcher.chmod(0o755)
        return mock.patch.dict(os.environ, {"ALMUX_ALMNC": str(launcher)})

    def call(self):
        body = make_body(tools=[{"name": "ToolSearch", "input_schema": {}}])
        body["model"] = "claude-opus-4-5"
        return engine_almnc.rewrite(body, "s1", {}, "prof", "generic", {"startup": {}, "skills": {}, "tools": {}})

    def test_almnc_without_startup_only_support_is_not_used(self):
        with self.fake(OLD_ALMNC):
            sent = self.call()
        self.assertIsNone(sent, "an almnc that ignores layers:startup ran its whole pipeline and its body would be sent: "
                                f"{sent and sent.get('model')}")

    def test_hung_almnc_falls_back_within_the_proxys_budget(self):
        # The proxy gives the whole startup exchange 20s (crates/proxy/src/startup.rs) and answers 503 after that.
        result = []
        with self.fake(HUNG_ALMNC):
            thread = threading.Thread(target=lambda: result.append(self.call()), daemon=True)
            thread.start()
            thread.join(15)
        self.assertFalse(thread.is_alive(), "engine_almnc.rewrite still waits on a silent almnc after 15s")
        self.assertEqual(result, [None])


if __name__ == "__main__":
    unittest.main()
