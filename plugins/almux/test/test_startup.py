"""Deterministic tests for the startup rewriter (plugins/almux/startup). Stdlib only."""
import copy
import contextlib
import email.message
import io
import json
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

from startup import layers, match, request, worker  # noqa: E402

LONG = ("Collect the weekly figures from every regional dashboard and format them into a tidy summary "
        "table that the whole team can read before the Monday meeting, then send that table to every "
        "regional lead together with a short note on anything that moved by more than five percent")
SESSIONS_DDL = """CREATE TABLE startup_sessions (
    profile TEXT, session TEXT, role TEXT NOT NULL, token TEXT NOT NULL UNIQUE, policy TEXT NOT NULL,
    PRIMARY KEY(profile,session))"""


def reminder(*parts):
    return {"type": "text", "text": "<system-reminder>\n" + "\n\n".join(parts) + "\n\n</system-reminder>"}


def skill_list(entries):
    return layers.SKILL_MARK + "\n\n" + "\n".join(f"- {n}: {d}" for n, d in entries)


def agent_list(entries):
    return layers.AGENT_MARK + "\n" + "\n".join(f"- {n}: {d}" for n, d in entries)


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


class Harness(unittest.TestCase):
    def setUp(self):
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


class TestSkillsLayer(Harness):
    def entries(self):
        return [("alpha", LONG), ("beta", LONG), ("gamma", LONG), ("delta", LONG), ("short", "Tiny one.")]

    def test_stubs_long_descriptions_and_adds_note(self):
        self.pin()
        body = make_body(reminder(skill_list(self.entries())))
        self.assertIs(self.go(body), body)
        text = text_of(body)
        self.assertIn(layers.SKILL_NOTE, text)
        self.assertNotIn(LONG, text)
        self.assertIn("- alpha: " + layers.stub(LONG, 60), text)
        self.assertTrue(layers.stub(LONG, 60).endswith("…"))
        self.assertIn("- short: Tiny one.", text)  # already short: untouched

    def test_disabled_leaves_listing(self):
        self.pin({"skills": {"enabled": False}})
        body = make_body(reminder(skill_list(self.entries())))
        self.assertIsNone(self.go(body))
        self.assertIn(LONG, text_of(body))

    def test_always_full_keeps_description(self):
        self.pin({"skills": {"always_full": ["alpha"]}})
        body = make_body(reminder(skill_list(self.entries())))
        self.go(body)
        text = text_of(body)
        self.assertIn("- alpha: " + LONG, text)
        self.assertNotIn("- beta: " + LONG, text)

    def test_matching_message_gets_full_description(self):
        self.pin()
        deploy = "Deploys the billing service to production once the smoke tests and the canary rollout are green"
        entries = [("deploy-billing", deploy), ("beta", LONG), ("gamma", LONG)]
        body = make_body(reminder(skill_list(entries)), typed="please deploy billing to production")
        self.go(body)
        blocks = request.blocks(body["messages"][0])
        self.assertIn(layers.SkillsLayer.HEADER, blocks[-2]["text"])
        self.assertIn("- deploy-billing: " + deploy, blocks[-2]["text"])
        self.assertEqual(blocks[-1]["text"], "please deploy billing to production")

    def test_sub_agent_listing_is_names_only(self):
        self.pin()
        body = make_body(reminder(skill_list(self.entries())))
        self.go(body, SUB)
        text = text_of(body)
        self.assertIn(layers.SKILL_NOTE_NAMES, text)
        self.assertIn("\n- alpha\n", text)
        self.assertNotIn("Tiny one.", text)


class TestAgentsLayer(Harness):
    SPECIAL = ("Reviews pull requests for correctness, style and missing tests, and reports each finding with a file and line number, "
               "then re-checks the fixes the author pushes afterwards and keeps a running list of what is still open for the next pass")

    def entries(self):
        return [("reviewer", self.SPECIAL + " (Tools: Read, Grep)"), ("helper", "Small helper. (Tools: Read)")]

    def test_stubs_long_agent_and_drops_tools_suffix(self):
        self.pin()
        body = make_body(reminder(agent_list(self.entries())))
        self.assertIs(self.go(body), body)
        text = text_of(body)
        self.assertIn(layers.AGENT_NOTE, text)
        self.assertIn("- reviewer: " + layers.stub(self.SPECIAL, 160), text)
        self.assertNotIn("(Tools: Read, Grep)", text)
        self.assertIn("- helper: Small helper. (Tools: Read)", text)  # short: kept whole

    def test_note_added_even_when_nothing_is_shortened(self):
        self.pin()
        body = make_body(reminder(agent_list([("helper", "Small helper. (Tools: Read)")])))
        self.assertIs(self.go(body), body)
        self.assertIn(layers.AGENT_NOTE, text_of(body))

    def test_agent_chars_zero_disables(self):
        self.pin({"startup": {"agent_chars": 0}})
        body = make_body(reminder(agent_list(self.entries())))
        self.assertIsNone(self.go(body))
        self.assertNotIn(layers.AGENT_NOTE, text_of(body))


class TestForceAgentsLayer(Harness):
    def body(self, description="Launch a new agent."):
        return make_body(reminder(agent_list([("general-purpose", "Anything. (Tools: *)"), ("reviewer", "Reviews. (Tools: Read)")])),
                         tools=[agent_tool(description)])

    def test_enum_required_and_note(self):
        self.pin({"startup": {"force_agents": True, "force_agents_skip": ["general-purpose"], "agent_chars": 0}})
        body = self.body()
        self.assertIs(self.go(body), body)
        tool = body["tools"][0]
        self.assertEqual(tool["input_schema"]["properties"]["subagent_type"]["enum"], ["reviewer"])
        self.assertEqual(tool["input_schema"]["required"], ["prompt", "subagent_type"])
        self.assertTrue(tool["description"].endswith(layers.FORCE_NOTE))

    def test_off_by_default(self):
        self.pin({"startup": {"agent_chars": 0}})
        body = self.body()
        self.assertIsNone(self.go(body))
        self.assertNotIn("enum", body["tools"][0]["input_schema"]["properties"]["subagent_type"])

    def test_fork_added_when_tool_mentions_it(self):
        self.pin({"startup": {"force_agents": True, "force_agents_skip": ["general-purpose"], "agent_chars": 0}})
        body = self.body('Launch an agent, or omit subagent_type with "fork" to fork yourself.')
        self.go(body)
        self.assertEqual(body["tools"][0]["input_schema"]["properties"]["subagent_type"]["enum"], ["reviewer", "fork"])

    def test_no_specialists_leaves_tool_alone(self):
        self.pin({"startup": {"force_agents": True, "force_agents_skip": ["general-purpose", "reviewer"], "agent_chars": 0}})
        body = self.body()
        self.assertIsNone(self.go(body))

    def test_strip_spawn_rule(self):
        self.pin({"startup": {"strip_spawn_rule": True, "agent_chars": 0}})
        body = self.body("Intro line.\n\n" + layers.SPAWN_RULE + "\n\nUsage notes.")
        self.assertIs(self.go(body), body)
        self.assertEqual(body["tools"][0]["description"], "Intro line.\n\nUsage notes.")


class TestToolsLayer(Harness):
    def tools(self):
        return [{"name": n, "input_schema": {}} for n in ("Read", "ToolSearch", "Artifact", "ListAgents")]

    def test_defers_cold_tools_and_adds_reminder(self):
        self.pin()
        body = make_body(tools=self.tools())
        self.assertIs(self.go(body), body)
        flags = {t["name"]: t.get("defer_loading") for t in body["tools"]}
        self.assertEqual(flags, {"Read": None, "ToolSearch": None, "Artifact": True, "ListAgents": True})
        first = request.blocks(body["messages"][0])[0]["text"]
        self.assertTrue(first.startswith("<system-reminder>\n" + layers.DEFER_MARK))
        self.assertTrue(first.rstrip().endswith("Artifact\nListAgents\n</system-reminder>"))

    def test_names_go_into_the_clients_existing_list(self):
        self.pin()
        existing = reminder(layers.DEFER_MARK + "\nWebFetch")
        body = make_body(existing, tools=self.tools())
        self.go(body)
        self.assertIn(layers.DEFER_MARK + "\nWebFetch\nArtifact\nListAgents", text_of(body))
        self.assertEqual(len(request.blocks(body["messages"][0])), 2)  # no extra reminder block

    def test_no_tool_search_no_deferral(self):
        self.pin()
        body = make_body(tools=[{"name": "Read", "input_schema": {}}, {"name": "Artifact", "input_schema": {}}])
        self.assertIsNone(self.go(body))
        self.assertNotIn("defer_loading", body["tools"][1])

    def test_tool_already_called_stays_loaded(self):
        self.pin()
        msgs = [{"role": "user", "content": "hi"},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "1", "name": "Artifact", "input": {}}]}]
        body = make_body(tools=self.tools(), messages=msgs)
        self.go(body)
        flags = {t["name"]: t.get("defer_loading") for t in body["tools"]}
        self.assertIsNone(flags["Artifact"])
        self.assertTrue(flags["ListAgents"])

    def test_hot_and_disabled(self):
        self.pin({"tools": {"hot": ["Artifact"]}})
        body = make_body(tools=self.tools())
        self.go(body)
        self.assertIsNone(body["tools"][2].get("defer_loading"))
        self.assertTrue(body["tools"][3]["defer_loading"])
        self.pin({"tools": {"enabled": False}}, token="t2", session="s2")
        body = make_body(tools=self.tools())
        self.assertIsNone(self.go(body, token="t2"))

    def test_sub_agent_defers_agent_tool_and_collapses_mcp_names(self):
        self.pin()
        names = [f"mcp__srv__tool{i}" for i in range(8)]
        deferred = reminder(layers.DEFER_TEXT + "\n" + "\n".join(names))
        tools = self.tools() + [agent_tool()]
        body = make_body(deferred, tools=tools)
        self.go(body, SUB)
        self.assertTrue(next(t for t in body["tools"] if t["name"] == "Agent")["defer_loading"])
        text = text_of(body)
        self.assertIn("mcp__srv__* (8 tools;", text)
        self.assertNotIn("mcp__srv__tool3", text)


class TestSubTtlLayer(Harness):
    def body(self):
        mark = lambda: {"type": "ephemeral"}
        return make_body(system=[{"type": "text", "text": "sys", "cache_control": mark()}],
                         tools=[{"name": "Read", "input_schema": {}, "cache_control": mark()}],
                         messages=[{"role": "user", "content": [{"type": "text", "text": "hi", "cache_control": mark()}]}])

    def test_sub_agent_prefix_marks_get_one_hour(self):
        self.pin()
        body = self.body()
        self.assertIs(self.go(body, SUB), body)
        self.assertEqual(body["system"][0]["cache_control"]["ttl"], "1h")
        self.assertEqual(body["tools"][0]["cache_control"]["ttl"], "1h")
        self.assertNotIn("ttl", body["messages"][0]["content"][0]["cache_control"])  # messages keep the client's ttl

    def test_main_thread_untouched(self):
        self.pin()
        body = self.body()
        self.assertIsNone(self.go(body))
        self.assertNotIn("ttl", body["system"][0]["cache_control"])

    def test_empty_sub_ttl_disables(self):
        self.pin({"startup": {"sub_ttl": ""}})
        body = self.body()
        self.assertIsNone(self.go(body, SUB))


class TestSysPrefixLayer(Harness):
    OFF = {"skills": {"enabled": False}, "startup": {"agent_chars": 0, "system_prefix": True}}

    def body(self):
        text = ("Session notes.\n\n" + agent_list([("reviewer", "Reviews.")]) + "\n\n"
                + skill_list([("alpha", "Does alpha.")]))
        return make_body(system=[{"type": "text", "text": "You are Claude.", "cache_control": {"type": "ephemeral"}}],
                         messages=[{"role": "system", "content": [{"type": "text", "text": text}]},
                                   {"role": "user", "content": "hello there"}])

    def test_moves_listings_to_last_system_block_in_fixed_order(self):
        self.pin(self.OFF)
        body = self.body()
        self.assertIs(self.go(body), body)
        self.assertEqual(len(body["system"]), 2)
        self.assertNotIn("cache_control", body["system"][0])
        moved = body["system"][1]
        self.assertEqual(moved["cache_control"], {"type": "ephemeral"})
        self.assertLess(moved["text"].index(layers.AGENT_MARK), moved["text"].index(layers.SKILL_MARK))
        self.assertEqual(body["messages"][0]["content"][0]["text"], "Session notes.\n\n")

    def test_off_unless_enabled(self):
        self.pin({**self.OFF, "startup": {"agent_chars": 0}})
        body = self.body()
        self.assertIsNone(self.go(body))
        self.assertEqual(len(body["system"]), 1)

    def test_sub_agent_not_moved(self):
        self.pin(self.OFF)
        body = self.body()
        self.go(body, SUB)  # only the sub-agent ttl rewrite applies
        self.assertEqual(len(body["system"]), 1)
        self.assertIn(layers.SKILL_MARK, body["messages"][0]["content"][0]["text"])

    def test_same_bytes_every_request(self):
        self.pin(self.OFF)
        a, b = self.body(), self.body()
        self.go(a)
        self.go(b)
        self.assertEqual(request.dumps(a), request.dumps(b))


class TestFrozenDecisions(Harness):
    def skill_body(self, typed="hello there"):
        return make_body(reminder(skill_list([("alpha", LONG), ("beta", LONG), ("gamma", LONG), ("delta", LONG)])), typed=typed)

    def test_same_lane_keeps_decision_after_policy_change(self):
        self.pin({"skills": {"always_full": ["alpha"]}, "startup": {"force_agents": True, "force_agents_skip": ["general-purpose"]}})
        agents = reminder(agent_list([("general-purpose", "Any."), ("reviewer", "Reviews."), ("tester", "Tests.")]))
        first = self.skill_body()
        first["messages"][0]["content"].insert(0, agents)
        first["tools"].append(agent_tool())
        self.go(first)
        rows = self.db.execute("SELECT count(*) FROM startup_decisions").fetchone()[0]
        self.repolicy({"skills": {"always_full": ["beta"]}, "startup": {"force_agents": True, "force_agents_skip": ["reviewer"]}})
        second = self.skill_body()
        second["messages"][0]["content"].insert(0, agents)
        second["tools"].append(agent_tool())
        self.go(second)
        self.assertEqual(request.dumps(first), request.dumps(second))
        self.assertIn("- alpha: " + LONG, text_of(second))
        self.assertEqual(second["tools"][1]["input_schema"]["properties"]["subagent_type"]["enum"], ["reviewer", "tester"])
        self.assertEqual(self.db.execute("SELECT count(*) FROM startup_decisions").fetchone()[0], rows)

    def test_new_lane_decides_afresh(self):
        self.pin({"skills": {"always_full": ["alpha"]}})
        self.go(self.skill_body("first topic"))
        self.repolicy({"skills": {"always_full": ["beta"]}})
        other = self.skill_body("another topic")
        self.go(other)
        self.assertIn("- beta: " + LONG, text_of(other))
        self.assertNotIn("- alpha: " + LONG, text_of(other))

    def test_lane_key_depends_on_session_agent_and_first_text(self):
        msgs = [{"role": "user", "content": "one"}]
        base = request.lane_key("s", "", msgs)
        self.assertEqual(base, request.lane_key("s", "", msgs))
        self.assertNotEqual(base, request.lane_key("s2", "", msgs))
        self.assertNotEqual(base, request.lane_key("s", "a1", msgs))
        self.assertNotEqual(base, request.lane_key("s", "", [{"role": "user", "content": "two"}]))


class TestUsage(Harness):
    def test_rows_for_tool_skill_and_agent(self):
        self.pin()
        msgs = [{"role": "user", "content": "hi"},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "1", "name": "Read", "input": {}},
                    {"type": "tool_use", "id": "2", "name": "Skill", "input": {"skill": "alpha"}},
                    {"type": "tool_use", "id": "3", "name": "Agent", "input": {"subagent_type": "reviewer"}},
                    {"type": "tool_use", "id": "4", "name": "Task", "input": {"subagent_type": 7}}]}]
        self.assertIsNone(self.go(make_body(messages=msgs)))  # nothing rewritten, usage still recorded
        want = {("prof", "generic", "/proj", "", k, n) for k, n in [
            ("tool", "Read"), ("tool", "Skill"), ("tool", "Agent"), ("tool", "Task"), ("skill", "alpha"), ("agent", "reviewer")]}
        self.assertEqual(self.usage(), want)
        self.go(make_body(messages=copy.deepcopy(msgs)))  # a repeat adds nothing
        self.assertEqual(self.usage(), want)

    def test_sub_agent_rows_carry_agent_type(self):
        self.pin()
        msgs = [{"role": "user", "content": "hi"},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "1", "name": "Read", "input": {}}]}]
        self.go(make_body(messages=msgs), SUB)
        self.assertEqual(self.usage(), {("prof", "generic", "/proj", "reviewer", "tool", "Read")})

    def test_recorded_usage_pins_skill_full(self):
        self.pin()
        for i, session in enumerate(("u1", "u2")):  # two conversations that used alpha
            msgs = [{"role": "user", "content": f"topic {i}"},
                    {"role": "assistant", "content": [{"type": "tool_use", "id": "1", "name": "Skill", "input": {"skill": "alpha"}}]}]
            self.go(make_body(messages=msgs))
        body = make_body(reminder(skill_list([("alpha", LONG), ("beta", LONG), ("gamma", LONG), ("delta", LONG)])), typed="third topic")
        self.go(body)
        self.assertIn("- alpha: " + LONG, text_of(body))
        self.assertNotIn("- beta: " + LONG, text_of(body))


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
        self.assertEqual(len(request.blocks(body["messages"][0])), 2)  # reminder + typed text, no note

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
                             input=("\n".join(lines) + "\n").encode(), capture_output=True, timeout=60)
        self.sessions = sqlite3.connect(self.home / "almux.db")
        self.assertEqual(run.returncode, 0, run.stderr)
        replies = [json.loads(x) for x in run.stdout.decode().splitlines()]
        self.assertEqual(len(replies), 4)
        self.assertTrue(replies[0]["body"]["tools"][1]["defer_loading"])
        self.assertEqual(replies[1], {"error": "startup rewrite failed"})
        self.assertEqual(replies[2], {"error": "startup rewrite failed"})
        self.assertEqual(replies[3], {"body": None})  # a title request is not a thread
        self.assertIn("Unknown startup session", run.stderr.decode())
        self.assertTrue((self.home / "startup.db").exists())


class TestMatch(unittest.TestCase):
    def test_tokens(self):
        self.assertEqual(match.tokens("The PowerShell tool is running tests"), ["power", "shell", "tool", "test"])
        self.assertEqual(match.tokens(""), [])
        self.assertEqual(match.tokens(None), [])
        self.assertEqual(match.tokens("a I x1"), ["x1"])  # stop words and single letters dropped

    def test_index_search_and_named(self):
        docs = {"deploy-billing": "Deploys the billing service to production after smoke tests",
                "write-report": "Writes the weekly sales report from regional dashboards",
                "fix-bugs": "Finds and fixes defects in the parser module",
                "rotate-keys": "Rotates api credentials every quarter",
                "PowerShell": "Runs scripts on Windows"}
        idx = match.Index(docs)
        self.assertEqual([n for n, _ in idx.search("please deploy billing to production")], ["deploy-billing"])
        self.assertEqual(idx.search("completely unrelated words here"), [])
        self.assertEqual(idx.search(""), [])
        self.assertEqual(idx.named("powershell help"), ["PowerShell"])
        self.assertEqual(idx.named("nothing"), [])
        self.assertEqual(idx.search("weekly sales report dashboards", limit=1)[0][0], "write-report")
        self.assertEqual(idx.search("weekly sales report dashboards"), idx.search("weekly sales report dashboards"))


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
