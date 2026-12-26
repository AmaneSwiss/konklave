#!/usr/bin/env python3
"""Feasibility test: when does Claude Code ask the hub if the user has already allowed a tool?

Proves the need for the `ask` rule in crates/konklave-adapters/src/claude.rs. Uses a little quota.
"""

import json
import os
import subprocess
import tempfile

BASE = ["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose",
        "--permission-prompt-tool", "stdio", "--permission-mode", "manual", "--model", "haiku",
        "--no-session-persistence"]
ALLOW = json.dumps({"permissions": {"allow": ["Write"]}})
ASK = json.dumps({"permissions": {"ask": ["Write", "Edit", "NotebookEdit"]}})


def run(name, extra):
    with tempfile.TemporaryDirectory(dir=os.path.expanduser("~/.cache"), prefix="konklave-spike-") as folder:
        file = os.path.join(folder, "a.txt")
        claude = subprocess.Popen(BASE + extra, cwd=folder, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)

        def send(message):
            claude.stdin.write(json.dumps(message) + "\n")
            claude.stdin.flush()

        text = f"Use the Write tool to write “x” into {file}. Exactly one attempt, no other tools."
        send({"type": "user", "message": {"role": "user", "content": text}})
        asked = 0
        for line in claude.stdout:
            message = json.loads(line)
            if message["type"] == "control_request":
                asked += 1
                send({"type": "control_response", "response": {
                    "subtype": "success", "request_id": message["request_id"],
                    "response": {"behavior": "deny", "message": "denied"}}})
            if message["type"] == "result":
                break
        claude.stdin.close()
        claude.wait(20)
        print(f"{name:26} asked={asked} written={os.path.exists(file)}", flush=True)


run("without a rule", [])
run("allow in the settings", ["--settings", ALLOW])
run("--allowedTools", ["--allowedTools", "Write"])
run("--allowedTools and ask", ["--allowedTools", "Write", "--settings", ASK])
