import json
import os
import sys

# One file per worker process: concurrent appends to a shared file can lose lines on Windows.
log = open(os.environ["FAKE_ALMNC_LOG"] + "." + str(os.getpid()), "a", encoding="utf-8")
for line in sys.stdin:
    msg = json.loads(line)
    log.write(json.dumps(msg) + "\n")
    log.flush()
    call = msg.get("call")
    die = os.environ["FAKE_ALMNC_LOG"] + ".die"
    if call == "rewrite" and "DIE" in msg["body"] and os.path.exists(die):
        os.remove(die)
        sys.exit(0)
    if call == "hello":
        reply = {"ok": True, "protocol": 2, "capabilities": ["rewrite", "observe", "startup_only", "hints"]}
    elif call == "rewrite" and "REFUSE" in msg["body"]:
        error = {"type": "error", "error": {"type": "invalid_request_error",
                                            "message": "prompt is too long: 9 tokens > 1 maximum"}}
        reply = {"ok": True, "reply": {"status": 400, "body": json.dumps(error)}}
    elif call == "rewrite":
        body = json.loads(msg["body"])
        body["messages"][0]["content"] = "[stub]" + body["messages"][0]["content"]
        reply = {"ok": True, "body": json.dumps(body, ensure_ascii=False, separators=(",", ":")), "beta": ""}
    else:
        reply = {"ok": True, "hints": {}}
    sys.stdout.write(json.dumps({"id": msg["id"], **reply}) + "\n")
    sys.stdout.flush()
