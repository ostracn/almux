"""Deterministic tests for the startup rewriter (plugins/almux/startup). Stdlib only."""
import copy
import contextlib
import email.message
import io
import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

from startup import request, worker  # noqa: E402

LONG = ("Collect the weekly figures from every regional dashboard and format them into a tidy summary "
        "table that the whole team can read before the Monday meeting, then send that table to every "
        "regional lead together with a short note on anything that moved by more than five percent")
SESSIONS_DDL = """CREATE TABLE startup_sessions (
    profile TEXT, session TEXT, role TEXT NOT NULL, token TEXT NOT NULL UNIQUE, policy TEXT NOT NULL,
    PRIMARY KEY(profile,session))"""


def reminder(*parts):
    return {"type": "text", "text": "<system-reminder>\n" + "\n\n".join(parts) + "\n\n</system-reminder>"}


def make_body(*blocks, typed="hello there", tools=None, system=None, messages=None):
    body = {"tools": tools if tools is not None else [{"name": "Read", "input_schema": {}}],
            "messages": messages if messages is not None else [
                {"role": "user", "content": [*blocks, {"type": "text", "text": typed}]}]}
    if system is not None:
        body["system"] = system
    return body


def agent_tool(description="Launch a new agent."):
    return {"name": "Agent", "description": description,
            "input_schema": {"properties": {"subagent_type": {"type": "string"}}, "required": ["prompt"]}}


def text_of(body, at=0):
    return "\n".join(b.get("text", "") for b in request.blocks(body["messages"][at]))


SUB = {"x-claude-code-agent-id": "a1", "x-claude-code-agent-type": "reviewer"}


def fake_almnc(body, *args):
    """Stands in for almnc in these tests: defers the cold Artifact tool, as almnc's startup layers do."""
    out = copy.deepcopy(body)
    for tool in out.get("tools") or []:
        if tool.get("name") == "Artifact":
            tool["defer_loading"] = True
    return out


class Harness(unittest.TestCase):
    def setUp(self):
        patcher = mock.patch("startup.almnc.rewrite", side_effect=fake_almnc)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.home = Path(self.tmp.name)
        self.sessions = sqlite3.connect(self.home / "almux.db")
        self.sessions.execute(SESSIONS_DDL)
        self.db = sqlite3.connect(":memory:")
        worker.initialize(self.db)
        self.addCleanup(lambda: self.sessions.close())
        self.addCleanup(self.db.close)

    def pin(self, rewrite=None, role="generic", token="tok", session="s1", **policy):
        policy = {"cwd": "/proj", "rewrite": rewrite or {}, **policy}
        self.sessions.execute("INSERT OR REPLACE INTO startup_sessions VALUES(?,?,?,?,?)",
                              ("prof", session, role, token, json.dumps(policy)))
        self.sessions.commit()

    def repolicy(self, rewrite, token="tok"):
        self.sessions.execute("UPDATE startup_sessions SET policy=? WHERE token=?",
                              (json.dumps({"cwd": "/proj", "rewrite": rewrite}), token))
        self.sessions.commit()

    def go(self, body, headers=None, token="tok"):
        return worker.rewrite(self.db, self.sessions, token, headers or {}, body)

    def usage(self):
        return set(self.db.execute("SELECT profile,role,project,agent,kind,name FROM startup_usage"))



def fake_modules(**attrs):
    pkg = types.ModuleType("getalmnc")
    pkg.__path__ = []
    mods = {"getalmnc": pkg}
    for name, ns in attrs.items():
        mod = types.ModuleType("getalmnc." + name)
        mod.__dict__.update(ns)
        setattr(pkg, name, mod)
        mods["getalmnc." + name] = mod
    return mods


class TestMemoryRecall(Harness):
    def stub(self, recall):
        calls = []

        class Store:
            def __init__(self, path):
                calls.append(("store", str(path)))

            def close(self):
                calls.append(("close",))

        class Memory:
            def __init__(self, store):
                pass

            def recall(self, project, text, lane, budget, agent_type=None):
                calls.append(("recall", project, text, budget, agent_type))
                return recall()

        mods = fake_modules(memory={"Memory": Memory}, project={"describe": lambda cwd: (f"proj:{cwd}", None)},
                            store={"Store": Store})
        return mods, calls

    def body(self):
        return make_body(tools=[{"name": "Read", "input_schema": {}}, {"name": "ToolSearch", "input_schema": {}},
                                {"name": "Artifact", "input_schema": {}}], typed="remember the plan")

    def test_note_inserted_before_typed_text_main_budget(self):
        self.pin(memory=True, memoryHome=str(self.home / "mem"))
        mods, calls = self.stub(lambda: "NOTE: earlier plan")
        body = make_body(typed="remember the plan")
        body["messages"][0]["content"] = "remember the plan"
        with mock.patch.dict(sys.modules, mods):
            self.assertIs(self.go(body), body)
        self.assertEqual(body["messages"][0]["content"], [
            {"type": "text", "text": "NOTE: earlier plan"}, {"type": "text", "text": "remember the plan"}])
        self.assertIn(("recall", "proj:/proj", "remember the plan", 2400, None), calls)
        self.assertEqual(calls[0], ("store", str(self.home / "mem" / "almnc.db")))
        self.assertEqual(calls[-1], ("close",))

    def test_sub_budget_and_agent_type(self):
        self.pin(memory=True, memoryHome=str(self.home), role="worker", token="w", session="w1")
        mods, calls = self.stub(lambda: "N")
        with mock.patch.dict(sys.modules, mods):
            self.go(make_body(typed="do it"), token="w")
        self.assertIn(("recall", "proj:/proj", "do it", 800, "worker"), calls)

    def test_failing_recall_does_not_break_rewrite(self):
        self.pin(memory=True, memoryHome=str(self.home))
        def boom():
            raise RuntimeError("db locked")
        mods, calls = self.stub(boom)
        body = self.body()
        err = io.StringIO()
        with mock.patch.dict(sys.modules, mods), contextlib.redirect_stderr(err):
            self.assertIs(self.go(body), body)  # tools still deferred
        self.assertTrue(body["tools"][2]["defer_loading"])
        self.assertIn("almux memory recall unavailable: RuntimeError", err.getvalue())
        self.assertEqual(calls[-1], ("close",))  # the store is closed on failure too
        self.assertNotIn("NOTE", text_of(body))
        self.assertNotIn("db locked", text_of(body))

    def test_missing_module_does_not_break_rewrite(self):
        self.pin(memory=True, memoryHome=str(self.home))
        body = self.body()
        gone = {k: None for k in ("getalmnc", "getalmnc.memory", "getalmnc.project", "getalmnc.store")}
        with mock.patch.dict(sys.modules, gone), contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertIs(self.go(body), body)
        self.assertIn("ModuleNotFoundError", err.getvalue())
        self.assertEqual(len(request.blocks(body["messages"][0])), 1)  # typed text only, no note

    def test_failure_is_frozen_for_the_conversation(self):
        self.pin(memory=True, memoryHome=str(self.home))
        def boom():
            raise RuntimeError("x")
        mods, _ = self.stub(boom)
        with mock.patch.dict(sys.modules, mods), contextlib.redirect_stderr(io.StringIO()):
            self.go(self.body())
        mods, calls = self.stub(lambda: "NOTE: now works")
        again = self.body()
        with mock.patch.dict(sys.modules, mods):
            self.go(again)
        self.assertEqual(calls, [])  # cache stability: no retry within the lane
        self.assertNotIn("NOTE", text_of(again))

    def test_memory_off_never_imports(self):
        self.pin()
        mods, calls = self.stub(lambda: "NOTE")
        with mock.patch.dict(sys.modules, mods):
            self.go(self.body())
        self.assertEqual(calls, [])


class TestWorkerProcess(Harness):
    def test_stdio_protocol(self):
        self.pin(token="good")
        body = make_body(tools=[{"name": "ToolSearch", "input_schema": {}}, {"name": "Artifact", "input_schema": {}}])
        lines = [json.dumps({"token": "good", "headers": {}, "body": body}),
                 json.dumps({"token": "bogus", "headers": {}, "body": body}),
                 "not json",
                 json.dumps({"token": "good", "headers": {"x-claude-code-request-class": "title"}, "body": body})]
        self.sessions.close()
        run = subprocess.run([sys.executable, "-B", "-m", "startup.worker", str(self.home)], cwd=ROOT,
                             input=("\n".join(lines) + "\n").encode(), capture_output=True, timeout=60,
                             env={**os.environ, "ALMUX_ALMNC": str(self.home / "no-almnc")})  # never the owner's almnc
        self.sessions = sqlite3.connect(self.home / "almux.db")
        self.assertEqual(run.returncode, 0, run.stderr)
        replies = [json.loads(x) for x in run.stdout.decode().splitlines()]
        self.assertEqual(len(replies), 4)
        self.assertIsNone(replies[0]["body"])  # without almnc the request goes unshortened
        self.assertEqual(replies[1], {"error": "startup rewrite failed"})
        self.assertEqual(replies[2], {"error": "startup rewrite failed"})
        self.assertEqual(replies[3], {"body": None})  # a title request is not a thread
        self.assertIn("Unknown startup session", run.stderr.decode())
        self.assertTrue((self.home / "startup.db").exists())



def load_native():
    class Tunneled:
        pass

    class Handler:
        def _reply(self, code, payload):
            self.replied = (code, payload)

    mods = fake_modules(config={}, launcher={}, tls={}, proxy={"Tunneled": Tunneled, "Handler": Handler, "ROUTES": {"/v1/messages"}})
    with mock.patch.dict(sys.modules, mods):
        sys.modules.pop("startup.native_https", None)
        from startup import native_https
        sys.modules.pop("startup.native_https", None)
    return native_https


class TestNativeHttps(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.mod = load_native()

    def request(self, method, path, **headers):
        req = object.__new__(self.mod.NativeRequest)
        req.command, req.path = method, path
        req.headers = email.message.Message()
        for k, v in headers.items():
            req.headers[k.replace("_", "-")] = v
        req.log = []
        req._body = lambda: b"{}"
        req._drop = lambda: req.log.append("drop")
        req._pipe = lambda response, tee: req.log.append(("pipe", tee))
        req._upgrade = lambda body: req.log.append("upgrade")
        seen = {}

        def send(body, identity):
            seen["server"] = req.server
            seen["token"] = req.headers["x-almux-startup"]
            seen["identity"] = identity
            return contextlib.nullcontext("resp")
        req._send = send
        original = types.SimpleNamespace(almux="ALMUX", startup_token="secret")
        req.server = original
        return req, original, seen

    def test_local_route_gets_token_and_almux_proxy(self):
        req, original, seen = self.request("POST", "/v1/messages?beta=1", x_almux_startup="spoofed", x_almux_other="1")
        req.forward()
        self.assertEqual(seen["token"], "secret")  # a client-sent header cannot pick the session
        self.assertEqual(seen["server"].proxy, "ALMUX")
        self.assertIs(req.server, original)
        self.assertFalse(seen["identity"])
        self.assertIsNone(req.headers["x-almux-other"])
        self.assertEqual(req.log, [("pipe", False), "drop"])

    def test_other_requests_pass_through_without_token(self):
        req, original, seen = self.request("GET", "/v1/models")
        req.forward()
        self.assertIsNone(req.headers["x-almux-startup"])
        self.assertIs(seen["server"], original)

    def test_get_on_a_route_is_not_local(self):
        req, original, seen = self.request("GET", "/v1/messages")
        req.forward()
        self.assertIsNone(req.headers["x-almux-startup"])

    def test_upgrade_is_tunnelled(self):
        req, original, seen = self.request("GET", "/ws", upgrade="websocket")
        req.forward()
        self.assertEqual(req.log, ["upgrade", "drop"])
        self.assertEqual(seen, {})

    def test_connect_only_rejects_everything_else(self):
        handler = object.__new__(self.mod.ConnectOnly)
        handler.reject()
        self.assertTrue(handler.close_connection)
        self.assertEqual(handler.replied, (405, {"error": "CONNECT required"}))
        for verb in ("GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"):
            self.assertIs(getattr(self.mod.ConnectOnly, "do_" + verb), self.mod.ConnectOnly.do_GET)
            self.assertIs(getattr(self.mod.NativeRequest, "do_" + verb), self.mod.NativeRequest.forward)


if __name__ == "__main__":
    unittest.main()
