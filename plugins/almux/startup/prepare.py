"""Prepare native Claude settings for a single launch."""
import json
import sys
from pathlib import Path

from .profile import prepare

policy = json.load(sys.stdin)
if policy.get("scanOnLaunch"):
    from getalmnc import config, skills
    skills.launch_check(config.load(), out=lambda line: print(line,file=sys.stderr))
user = prepare(Path(policy["configDir"]),Path(sys.argv[1]),policy["filter"]) if policy.get("filter") else {}
print(json.dumps(user))
