"""Local stdio worker. Only the proxy knows its pipes. No network or model calls."""
import copy
import json
import sqlite3
import sys
from pathlib import Path
from types import SimpleNamespace

from .prefix import SysPrefixLayer
from . import request
from . import engine_almnc
from .layers import AgentsLayer, ForceAgentsLayer, SkillsLayer, SubTtlLayer, ToolsLayer

DEFAULTS = {
    "startup": {"agent_chars":160,"sub_skill_chars":0,"force_agents":False,"strip_spawn_rule":False,
                "force_agents_skip":[],"sub_cold":["Agent","Task"],"sub_ttl":"1h"},
    "skills": {"enabled":True,"stub_chars":60,"max_full":6,"always_full":[],"on_demand":[],"skill_window":0},
    "tools": {"enabled":True,"cold":["Artifact","ListAgents","ReportFindings","ScheduleWakeup","SendFeedback"],
              "hot":[],"promote_after":2}
}
LAYERS = [SkillsLayer(), AgentsLayer(), ForceAgentsLayer(), ToolsLayer(), SubTtlLayer(), SysPrefixLayer()]


class Decisions:
    def __init__(self, db, token):
        self.db, self.token = db, token

    def frozen(self, name, compute):
        row = self.db.execute("SELECT value FROM startup_decisions WHERE token=? AND name=?", (self.token,name)).fetchone()
        if row:
            return json.loads(row[0])
        value = compute()
        self.db.execute("INSERT INTO startup_decisions VALUES (?,?,?)", (self.token,name,json.dumps(value)))
        return value


def initialize(db):
    db.executescript("""
      CREATE TABLE IF NOT EXISTS startup_decisions(token TEXT, name TEXT, value TEXT, PRIMARY KEY(token,name));
      CREATE TABLE IF NOT EXISTS startup_usage(profile TEXT,role TEXT,project TEXT,agent TEXT,kind TEXT,
        lane TEXT,name TEXT,updated INTEGER, PRIMARY KEY(profile,role,project,agent,kind,lane,name));
    """)


def rewrite(db, sessions, token, headers, body):
    row = sessions.execute("SELECT profile,role,session,policy FROM startup_sessions WHERE token=?", (token,)).fetchone()
    if not row:
        raise ValueError("Unknown startup session")
    profile, role, session, policy = row
    policy = json.loads(policy)
    prefs = policy.get("rewrite", {})
    cfg = {key: {**defaults, **prefs.get(key,{})} for key,defaults in DEFAULTS.items()}
    agent = headers.get("x-claude-code-agent-id") or headers.get("x-claude-code-parent-agent-id","")
    ctx = SimpleNamespace(cfg=cfg, kind="messages", klass=headers.get("x-claude-code-request-class",""),
        agent=agent, agent_type=headers.get("x-claude-code-agent-type",""), stats={}, state=Decisions(db,token),
        memory_store=(db,profile,role), cwd=policy.get("cwd") or request.working_dir(body))
    ctx.thread = request.thread(ctx,body)
    if not ctx.thread:
        return None
    messages = body.get("messages") or []
    ctx.lane = request.lane_key(session,agent,messages)
    ctx.frozen_lane = request.lane_key(session,"",messages) if ctx.thread == "fork" else ctx.lane
    before = request.dumps(body)
    turns = request.human_turns(messages)
    if policy.get("memory") and turns:
        def recall():
            from getalmnc.memory import Memory
            from getalmnc.project import describe
            from getalmnc.store import Store
            store = Store(Path(policy["memoryHome"]) / "almnc.db")
            try:
                sub = ctx.thread == "sub" or role not in ("generic", "orchestrator")
                return Memory(store).recall(describe(ctx.cwd)[0], request.human_text(messages[turns[0]]),
                    ctx.frozen_lane, 800 if sub else 2400, agent_type=(ctx.agent_type or role) if sub else None)
            finally:
                store.close()
        def optional_recall():
            try:
                return recall()
            except Exception as error:
                print(f"almux memory recall unavailable: {type(error).__name__}",file=sys.stderr)
                return ""
        note = ctx.state.frozen("recall:"+ctx.frozen_lane, optional_recall)
        if note:
            from .layers import _insert_before_last
            _insert_before_last(messages[turns[0]],note)
    engine = policy.get("startupEngine") or "almux"
    if engine == "almux":
        for layer in LAYERS:
            layer.transform(body,ctx)
    else:
        sent = engine_almnc.rewrite(body, session, headers, profile, role, cfg)
        if engine == "compare" or sent is None:  # almux's copy decides what is sent until the two agree
            ours = copy.deepcopy(body)
            for layer in LAYERS:
                layer.transform(ours,ctx)
            if engine == "compare":
                engine_almnc.compare(Path(sys.argv[1]) if len(sys.argv) > 1 else Path("."), session, ctx.lane, ours, sent)
            body.clear()
            body.update(ours)
        else:
            body.clear()
            body.update(sent)
    uses = set()
    for msg in messages:
        for block in request.blocks(msg):
            name = block.get("name")
            if block.get("type") == "tool_use" and isinstance(name,str):
                uses.add(("tool",name))
                args = block.get("input") or {}
                if isinstance(args,dict):
                    kind, value = ("skill",args.get("skill")) if name == "Skill" else ("agent",args.get("subagent_type")) if name in ("Agent","Task") else (None,None)
                    if isinstance(value,str):
                        uses.add((kind,value))
    db.executemany("INSERT OR IGNORE INTO startup_usage VALUES(?,?,?,?,?,?,?,unixepoch())",
        [(profile,role,ctx.cwd,ctx.agent_type if ctx.thread=="sub" else "",kind,ctx.lane,name) for kind,name in uses])
    return body if request.dumps(body) != before else None


def main():
    home = Path(sys.argv[1])
    sessions = sqlite3.connect(home / "almux.db")
    db = sqlite3.connect(home / "startup.db")
    initialize(db)
    for line in sys.stdin.buffer:
        try:
            data = json.loads(line)
            with db:
                db.execute("BEGIN IMMEDIATE")
                result = rewrite(db,sessions,data["token"],data["headers"],data["body"])
            reply = {"body":result}
        except Exception as error:
            print(f"almux startup: {type(error).__name__}: {error}", file=sys.stderr)
            reply = {"error":"startup rewrite failed"}
        print(json.dumps(reply,separators=(",",":")),flush=True)


if __name__ == "__main__":
    main()
