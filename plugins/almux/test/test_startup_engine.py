"""startupEngine: almux's copy stays the default; almnc's result is used or compared without deleting almux's."""
import json
import unittest
from unittest import mock

from test_startup import Harness, make_body
from startup import worker, engine_almnc

TOOLS = [{"name": "ToolSearch", "input_schema": {}}, {"name": "Artifact", "input_schema": {}}]


class TestEngine(Harness):
    def run_engine(self, engine, sent):
        self.pin(startupEngine=engine) if engine else self.pin()
        with mock.patch.object(engine_almnc, "rewrite", return_value=sent) as call, \
             mock.patch.object(engine_almnc, "compare") as cmp:
            out = worker.rewrite(self.db, self.sessions, "tok", {}, make_body(tools=TOOLS))
        return out, call, cmp

    def test_default_never_calls_almnc(self):
        out, call, _ = self.run_engine(None, None)
        call.assert_not_called()
        self.assertTrue(out["tools"][1]["defer_loading"])

    def test_almnc_body_is_sent(self):
        theirs = make_body(tools=[{"name": "ToolSearch", "input_schema": {}}])
        out, call, _ = self.run_engine("almnc", theirs)
        args = call.call_args.args
        self.assertEqual((args[3], args[4]), ("prof", "generic"))
        self.assertEqual(out["tools"], theirs["tools"])

    def test_almnc_failure_falls_back(self):
        out, _, _ = self.run_engine("almnc", None)
        self.assertTrue(out["tools"][1]["defer_loading"])

    def test_compare_sends_almux_and_logs(self):
        out, call, cmp = self.run_engine("compare", make_body(tools=[]))
        self.assertTrue(out["tools"][1]["defer_loading"])
        cmp.assert_called_once()

    def test_compare_record(self):
        engine_almnc.compare(self.home, "s1", "L", {"a": 1}, {"a": 2})
        engine_almnc.compare(self.home, "s1", "L", {"a": 1}, {"a": 1})
        rows = [json.loads(x) for x in (self.home / "startup-compare.jsonl").read_text().splitlines()]
        self.assertEqual([r["same"] for r in rows], [False, True])
        self.assertEqual(rows[0]["differs"], ["a"])


if __name__ == "__main__":
    unittest.main()
