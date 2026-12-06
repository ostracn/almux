"""Local stdio worker. Only the proxy knows its pipes. No network or model calls."""
import json
import sqlite3
import sys
from pathlib import Path
from types import SimpleNamespace

from . import request
from . import almnc

DEFAULTS = {
    "startup": {"agent_chars":160,"sub_skill_chars":0,"force_agents":False,"strip_spawn_rule":False,
                "force_agents_skip":[],"sub_cold":["Agent","Task"],"sub_ttl":"1h"},
    "skills": {"enabled":True,"stub_chars":60,"max_full":6,"always_full":[],"on_demand":[],"skill_window":0},
    "tools": {"enabled":True,"cold":["Artifact","ListAgents","ReportFindings","ScheduleWakeup","SendFeedback"],
              "hot":[],"promote_after":2}
}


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
            request.insert_before_last(messages[turns[0]],note)
    sent = almnc.rewrite(body, session, headers, profile, role, cfg)  # almnc shortens the listings and keeps usage
    if sent is not None:
        body.clear()
        body.update(sent)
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
