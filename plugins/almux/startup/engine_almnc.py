"""Run the startup listings in almnc instead of almux's own copy (startupEngine "almnc" or "compare").

almnc's worker runs only its startup layers here ("layers": "startup"), with this session's own rewrite settings,
and keeps usage under the profile and role passed to it. Any failure returns None, so almux's copy is used instead.
"""
import hashlib
import json
import os
import queue
import threading
import subprocess
import sys
import time

_worker = None
_lines = None
_n = 0
WAIT = 8  # seconds; well inside the proxy's 20s for the whole startup exchange


def _start():
    """Start almnc, and use it only if it says it can run the startup layers alone (almnc #228 and later)."""
    global _lines
    command = os.environ.get("ALMUX_ALMNC", "almnc")
    proc = subprocess.Popen([command, "worker"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                            text=True, encoding="utf-8")
    _lines = queue.Queue()
    threading.Thread(target=lambda: [_lines.put(l) for l in proc.stdout], daemon=True).start()
    proc.stdin.write(json.dumps({"id": 0, "call": "hello", "host_version": "almux"}) + "\n")
    proc.stdin.flush()
    try:
        hello = json.loads(_lines.get(timeout=WAIT))
    except Exception:
        proc.kill()
        raise
    if "startup_only" not in (hello.get("capabilities") or []):
        proc.kill()
        raise ValueError("this almnc cannot run the startup layers alone; update almnc")
    return proc


def rewrite(body, session, headers, profile, role, settings):
    """The body almnc would send, or None when almnc is unavailable or fails."""
    global _worker, _n
    try:
        if _worker is None or _worker.poll() is not None:
            _worker = _start()
        _n += 1
        call = {"id": _n, "call": "rewrite", "kind": "messages", "body": json.dumps(body),
                "headers": {"x-claude-code-session-id": session, **headers},
                "profile": profile, "role": role, "layers": "startup", "settings": settings}
        _worker.stdin.write(json.dumps(call) + "\n")
        _worker.stdin.flush()
        reply = json.loads(_lines.get(timeout=WAIT))
        if reply.get("id") != _n or not reply.get("ok") or "body" not in reply:
            raise ValueError(str(reply.get("error") or "no body"))
        return json.loads(reply["body"])
    except Exception as error:
        print(f"almux startup: almnc engine unavailable: {type(error).__name__}: {error}", file=sys.stderr)
        if _worker is not None:
            try:
                _worker.kill()
            except Exception:
                pass
        _worker = None
        return None


def _digest(body):
    return hashlib.sha256(json.dumps(body, sort_keys=True).encode()).hexdigest()[:16] if body is not None else ""


def compare(home, session, lane, ours, theirs):
    """One line per request in startup-compare.jsonl: whether almnc's body matched almux's, and where it did not."""
    same = theirs is not None and _digest(ours) == _digest(theirs)
    record = {"ts": int(time.time()), "session": session, "lane": lane, "same": same, "almux": _digest(ours), "almnc": _digest(theirs)}
    if not same and theirs is not None:
        record["differs"] = sorted(k for k in set(ours) | set(theirs) if ours.get(k) != theirs.get(k))
    try:
        with open(os.path.join(str(home), "startup-compare.jsonl"), "a", encoding="utf-8") as out:
            out.write(json.dumps(record) + "\n")
    except OSError:
        pass
