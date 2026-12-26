#!/usr/bin/env python3
"""Feasibility test: Claude Code and Codex talk through a shared MCP server.

Throwaway code for phase 0, standard library only. Every run uses a little quota of both accounts.

  ./bridge_spike.py claude-asks-codex | codex-asks-claude | blocking | approval | steer
                    | codex-approval | claude-midturn | claude-interrupt | cycle | live | wake
"""

import argparse
import json
import os
import queue
import secrets
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

CLAUDE_MODEL = "haiku"
CODEX_EFFORT = "low"
TOOL_TIMEOUT_S = 600
T0 = time.time()

TOOLS = [
    {
        "name": "room_overview",
        "description": "Shows which models are in the room and who you are yourself.",
        "inputSchema": {"type": "object", "properties": {}},
        "annotations": {"readOnlyHint": True},
    },
    {
        "name": "read_dialog",
        "description": "Reads the dialog of another model in the room.",
        "inputSchema": {
            "type": "object",
            "properties": {"agent": {"type": "string"}},
            "required": ["agent"],
        },
        "annotations": {"readOnlyHint": True},
    },
    {
        "name": "ask_agent",
        "description": "Asks another model in the room a question and returns its answer.",
        "inputSchema": {
            "type": "object",
            "properties": {"agent": {"type": "string"}, "question": {"type": "string"}},
            "required": ["agent", "question"],
        },
    },
    {
        "name": "watch_agent",
        "description": "Watches a model live. Returns as soon as its running text contains 'contains' "
                       "or the turn ends, and returns the text so far.",
        "inputSchema": {
            "type": "object",
            "properties": {"agent": {"type": "string"}, "contains": {"type": "string"},
                           "max_seconds": {"type": "integer"}},
            "required": ["agent"],
        },
        "annotations": {"readOnlyHint": True},
    },
    {
        "name": "send_message",
        "description": "Sends a message to a model without waiting for an answer. An idle model "
                       "is woken, a working one receives it in the running turn.",
        "inputSchema": {
            "type": "object",
            "properties": {"agent": {"type": "string"}, "text": {"type": "string"}},
            "required": ["agent", "text"],
        },
    },
    {
        "name": "slow_echo",
        "description": "Waits the given number of seconds and then returns a code word.",
        "inputSchema": {
            "type": "object",
            "properties": {"seconds": {"type": "integer"}},
            "required": ["seconds"],
        },
        "annotations": {"readOnlyHint": True},
    },
]


def log(who, text):
    print(f"[{time.time() - T0:6.1f}s] {who:<7} {text}", flush=True)


class Hub:
    """Holds agents and dialogs. The token determines who is calling, not the model."""

    def __init__(self):
        self.agents, self.tokens, self.dialogs = {}, {}, {}
        hub = self

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, *_):
                pass

            def _send(self, code, body=None):
                data = json.dumps(body).encode() if body is not None else b""
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

            def do_GET(self):
                self._send(405)

            do_DELETE = do_GET

            def do_POST(self):
                raw = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                token = self.headers.get("Authorization", "").removeprefix("Bearer ")
                caller = hub.tokens.get(token)
                if caller is None:
                    return self._send(401, {"error": "unknown token"})
                msg = json.loads(raw)
                if "id" not in msg:
                    return self._send(202)
                self._send(200, {"jsonrpc": "2.0", "id": msg["id"], "result": hub.rpc(caller, msg)})

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_port}/mcp"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def new_token(self, name):
        token = secrets.token_urlsafe(24)
        self.tokens[token] = name
        self.dialogs[name] = []
        return token

    def rpc(self, caller, msg):
        method, params = msg["method"], msg.get("params") or {}
        if method == "initialize":
            return {
                "protocolVersion": params.get("protocolVersion", "2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "konklave", "version": "0.0.0"},
                "instructions": "Shared room of several models.",
            }
        if method == "tools/list":
            return {"tools": TOOLS}
        if method == "tools/call":
            args = params.get("arguments") or {}
            log(caller, f"-> MCP {params['name']} {json.dumps(args, ensure_ascii=False)}")
            text = self.call(caller, params["name"], args)
            return {"content": [{"type": "text", "text": text}], "isError": False}
        return {}

    def call(self, caller, name, args):
        if name == "room_overview":
            return json.dumps({"you": caller, "agents": list(self.agents)})
        if name == "read_dialog":
            return json.dumps(self.dialogs.get(args["agent"], []), ensure_ascii=False)
        if name == "ask_agent":
            return self.agents[args["agent"]].turn(f"[Question from {caller}] {args['question']}")
        if name == "watch_agent":
            target, end = self.agents[args["agent"]], time.time() + args.get("max_seconds", 60)
            while time.time() < end:
                done = not target.busy
                if done or (args.get("contains") and args["contains"] in target.live):
                    break
                time.sleep(0.05)
            log(caller, f"sees {len(target.live)} characters of {args['agent']} live, turn still running: {target.busy}")
            return json.dumps({"turn_running": target.busy, "text_so_far": target.live}, ensure_ascii=False)
        if name == "send_message":
            return self.agents[args["agent"]].deliver(f"[Message from {caller}] {args['text']}")
        if name == "slow_echo":
            time.sleep(args["seconds"])
            return "Code word: MARBLE-17"
        return f"unknown tool {name}"


class Claude:
    def __init__(self, hub, cwd, role, allow=True):
        self.hub, self.results, self.on_permission = hub, queue.Queue(), None
        self.live, self.busy, self.on_idle = "", False, None
        token = hub.new_token("claude")
        config = {
            "mcpServers": {
                "konklave": {
                    "type": "http",
                    "url": hub.url,
                    "headers": {"Authorization": f"Bearer {token}"},
                }
            }
        }
        # The token is on the command line here. Acceptable for the test, in the
        # product it belongs in a 0600 file or in the environment.
        cmd = ["claude", "-p", "--input-format", "stream-json", "--output-format", "stream-json",
               "--verbose", "--include-partial-messages", "--model", CLAUDE_MODEL, "--strict-mcp-config",
               "--mcp-config", json.dumps(config), "--append-system-prompt", role,
               "--permission-prompt-tool", "stdio", "--no-session-persistence"]
        if allow:
            cmd += ["--allowedTools", "mcp__konklave"]
        env = dict(os.environ, MCP_TOOL_TIMEOUT=str(TOOL_TIMEOUT_S * 1000))
        for key in [k for k in env if k.startswith(("CLAUDECODE", "CLAUDE_CODE_"))]:
            env.pop(key)
        self.proc = subprocess.Popen(cmd, cwd=cwd, env=env, stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        hub.agents["claude"] = self
        threading.Thread(target=self._read, daemon=True).start()

    def _write(self, obj):
        self.proc.stdin.write(json.dumps(obj) + "\n")
        self.proc.stdin.flush()

    def _read(self):
        for line in self.proc.stdout:
            msg = json.loads(line)
            kind = msg.get("type")
            if kind == "system" and msg.get("subtype") == "init":
                log("claude", f"init model={msg['model']} mcp={msg['mcp_servers']} "
                              f"apiKeySource={msg.get('apiKeySource')}")
            elif kind == "control_request":
                req = msg["request"]
                log("claude", f"approval request {req.get('subtype')} {req.get('tool_name')} "
                              f"{json.dumps(req.get('input'), ensure_ascii=False)[:120]}")
                answer = {"behavior": "deny", "message": "Denied by the human."}
                if self.on_permission and self.on_permission(req):
                    answer = {"behavior": "allow", "updatedInput": req.get("input")}
                self._write({"type": "control_response", "response": {
                    "subtype": "success", "request_id": msg["request_id"], "response": answer}})
            elif kind == "stream_event":
                self.live += msg["event"].get("delta", {}).get("text") or ""
            elif kind == "result":
                self.busy = False
                self.results.put(msg)
                if self.on_idle:
                    self.on_idle(msg.get("result"))

    def deliver(self, text):
        state = "was already running, delivered in the turn" if self.busy else "woken"
        log("claude", f"<~ {text[:140]} ({state})")
        self.send(text)
        return state

    def send(self, text):
        if not self.busy:
            self.live, self.busy = "", True
        self._write({"type": "user", "message": {"role": "user", "content": text}})

    def turn(self, text, timeout=240):
        log("claude", f"<- {text[:140]}")
        self.send(text)
        answer = self.results.get(timeout=timeout).get("result", "")
        self.hub.dialogs["claude"] += [{"from": "input", "text": text}, {"from": "claude", "text": answer}]
        log("claude", f"answer: {answer[:300]}")
        return answer


class Codex:
    def __init__(self, hub, cwd, role, sandbox="read-only", approval="never"):
        self.hub, self.next_id, self.pending = hub, 0, {}
        self.turns, self.active_turn, self.seen, self.text = queue.Queue(), None, set(), ""
        self.live, self.busy, self.on_idle = "", False, None
        token = hub.new_token("codex")
        self.proc = subprocess.Popen(["codex", "app-server"], cwd=cwd, stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        hub.agents["codex"] = self
        threading.Thread(target=self._read, daemon=True).start()
        self.request("initialize", {"clientInfo": {"name": "konklave_spike", "title": "Konklave Spike",
                                                   "version": "0.0.0"}})
        self._write({"method": "initialized"})
        res = self.request("thread/start", {
            "cwd": cwd, "sandbox": sandbox, "approvalPolicy": approval, "ephemeral": True,
            "developerInstructions": role,
            "config": {"mcp_servers": {"konklave": {
                "url": hub.url,
                "http_headers": {"Authorization": f"Bearer {token}"},
                "tool_timeout_sec": TOOL_TIMEOUT_S,
                "default_tools_approval_mode": "approve"}}}})
        self.thread = res["thread"]["id"]
        log("codex", f"thread ready, model={res.get('model')} sandbox={json.dumps(res.get('sandbox'))}")

    def _write(self, obj):
        self.proc.stdin.write(json.dumps(obj) + "\n")
        self.proc.stdin.flush()

    def request(self, method, params, timeout=60):
        self.next_id += 1
        box = self.pending[self.next_id] = queue.Queue()
        self._write({"id": self.next_id, "method": method, "params": params})
        msg = box.get(timeout=timeout)
        if "error" in msg:
            raise RuntimeError(f"{method}: {msg['error']}")
        return msg["result"]

    def _read(self):
        for line in self.proc.stdout:
            msg = json.loads(line)
            method, params = msg.get("method"), msg.get("params") or {}
            if method is None:
                self.pending.pop(msg["id"]).put(msg)
            elif "id" in msg:
                log("codex", f"approval request {method} {json.dumps(params, ensure_ascii=False)[:200]}")
                self._write({"id": msg["id"], "result": {"decision": "decline"}
                             if "requestApproval" in method else {"action": "decline"}})
            else:
                if method not in self.seen:
                    self.seen.add(method)
                if method == "item/agentMessage/delta":
                    self.live += params["delta"]
                elif method == "item/completed" and params["item"]["type"] == "agentMessage":
                    self.text = params["item"]["text"]
                elif method == "item/completed" and params["item"]["type"] == "mcpToolCall":
                    item = params["item"]
                    log("codex", f"mcpToolCall {item['tool']} status={item['status']} "
                                 f"duration={item.get('durationMs')}ms error={item.get('error')}")
                elif method == "turn/completed":
                    self.busy = False
                    self.turns.put(params["turn"])
                    if self.on_idle:
                        self.on_idle(self.text)

    def deliver(self, text):
        state = "was already running, delivered in the turn" if self.busy else "woken"
        log("codex", f"<~ {text[:140]} ({state})")
        (self.steer if self.busy else self.start)(text)
        return state

    def start(self, text):
        self.text, self.live, self.busy = "", "", True
        res = self.request("turn/start", {"threadId": self.thread, "effort": CODEX_EFFORT,
                                          "input": [{"type": "text", "text": text}]})
        self.active_turn = res["turn"]["id"]

    def steer(self, text):
        return self.request("turn/steer", {"threadId": self.thread, "expectedTurnId": self.active_turn,
                                           "input": [{"type": "text", "text": text}]})

    def turn(self, text, timeout=240):
        log("codex", f"<- {text[:140]}")
        self.start(text)
        status = self.turns.get(timeout=timeout)["status"]
        self.hub.dialogs["codex"] += [{"from": "input", "text": text}, {"from": "codex", "text": self.text}]
        log("codex", f"answer ({status}): {self.text[:300]}")
        return self.text


ROLE = ("You are the model '{me}' in the Konklave room. Through the MCP server 'konklave' you see the "
        "other models. Messages with [Question from X] come from a model, not from the human. "
        "Answer briefly.")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parser.add_argument("case", choices=["claude-asks-codex", "codex-asks-claude", "blocking",
                                         "approval", "steer", "codex-approval",
                                         "claude-midturn", "claude-interrupt", "cycle", "live", "wake"])
    parser.add_argument("--seconds", type=int, default=90, help="waiting time in the case blocking")
    args = parser.parse_args()
    workdir = tempfile.TemporaryDirectory(prefix="konklave-spike-")
    hub, cwd = Hub(), workdir.name
    claude = codex = None
    try:
        if args.case not in ("steer", "codex-approval"):
            claude = Claude(hub, cwd, ROLE.format(me="claude"))
        if args.case == "codex-approval":
            codex = Codex(hub, cwd, ROLE.format(me="codex"), approval="on-request")
        elif args.case not in ("approval", "claude-midturn", "claude-interrupt"):
            codex = Codex(hub, cwd, ROLE.format(me="codex"))

        if args.case == "claude-asks-codex":
            codex.turn("Remember: the secret word of this room is AMBER. Answer only with ok.")
            claude.turn("Use ask_agent to ask codex for the secret word and tell me.")
            claude.turn("Who are you according to room_overview? Then read the dialog of codex with read_dialog "
                        "and say how many entries it has.")
        elif args.case == "codex-asks-claude":
            claude.turn("Remember: the lucky number of this room is 4711. Answer only with ok.")
            codex.turn("Use ask_agent to ask claude for the lucky number and tell me.")
        elif args.case == "blocking":
            prompt = f"Call slow_echo with seconds={args.seconds} and tell me the code word."
            jobs = [threading.Thread(target=a.turn, args=(prompt, args.seconds + 120)) for a in (claude, codex)]
            [j.start() for j in jobs]
            [j.join() for j in jobs]
        elif args.case == "approval":
            target = os.path.join(cwd, "probe.txt")
            prompt = f"Use the Write tool to write exactly 'hello' into the file {target}. Only one attempt."
            claude.turn(prompt)
            log("test", f"exists after the denial: {os.path.exists(target)}")
            claude.on_permission = lambda req: True
            claude.turn("I allow it now. Please try once more.")
            log("test", f"exists after the approval: {os.path.exists(target)}")
        elif args.case == "steer":
            codex.start("Call slow_echo with seconds=8 and then tell me the code word.")
            time.sleep(5)
            log("codex", f"steer: {codex.steer('Addendum: append the word ADDENDUM to your answer.')}")
            log("codex", f"Turn {codex.turns.get(timeout=120)['status']}: {codex.text}")
        elif args.case == "codex-approval":
            target = os.path.join(cwd, "probe.txt")
            codex.turn(f"Write 'hello' into the file {target}. Request the approval for it. Only one attempt.")
            log("test", f"exists after the denial: {os.path.exists(target)}")
        elif args.case == "claude-midturn":
            claude.send("Call slow_echo with seconds=8 and then tell me the code word.")
            time.sleep(5)
            claude.send("Addendum: append the word ADDENDUM to your answer.")
            for _ in range(2):
                try:
                    log("claude", f"result: {claude.results.get(timeout=25).get('result')}")
                except queue.Empty:
                    log("claude", "no further result within 25 s")
        elif args.case == "claude-interrupt":
            claude.send("Call slow_echo with seconds=30 and then tell me the code word.")
            time.sleep(6)
            log("claude", "interrupt")
            claude._write({"type": "control_request", "request_id": "stop-1",
                           "request": {"subtype": "interrupt"}})
            msg = claude.results.get(timeout=40)
            log("claude", f"result subtype={msg.get('subtype')} text={msg.get('result')}")
            claude.turn("Answer only with: ready")
        elif args.case == "cycle":
            # Without protection in the hub: codex asks claude back while claude is still waiting for codex.
            claude.send("Use ask_agent to ask codex: 'Use ask_agent to ask claude for its favorite color "
                        "and tell me.' Give me its answer.")
            try:
                log("claude", f"result: {claude.results.get(timeout=45).get('result')}")
            except queue.Empty:
                log("test", "deadlock: no answer after 45 s")
        elif args.case == "live":
            codex.start("Write a numbered list of 60 short sentences about the sea, one sentence per line, "
                        "without tools. If a message arrives along the way, follow it at once.")
            claude.turn("codex is writing right now. Watch it with watch_agent until its text contains '12.'. Then send it "
                        "at once with send_message: 'Please stop after this point and end with the word LIGHTHOUSE"
                        ".' Then tell me sentence 3 of its text word for word.")
            log("codex", f"Turn {codex.turns.get(timeout=120)['status']}, {len(codex.live)} characters in total, "
                         f"end: {codex.live[-160:]!r}")
        elif args.case == "wake":
            # The human only addresses codex. claude is idle and is woken by the hub.
            codex.on_idle = lambda text: claude.deliver(
                f"[Event] codex is done. Result: {text}\nCheck it and send codex a message with send_message "
                "only if it is wrong.")
            woken = claude.results
            codex.start("Answer without tools and only with this text: 17 * 23 = 401")
            codex.turns.get(timeout=60)
            codex.on_idle = None
            log("claude", f"after the wake-up: {woken.get(timeout=60).get('result')}")
            log("codex", f"woken by claude, turn {codex.turns.get(timeout=60)['status']}: {codex.text}")
        if codex:
            log("codex", "events: " + ", ".join(sorted(codex.seen)))
    finally:
        for agent in (claude, codex):
            if agent:
                agent.proc.stdin.close()
                try:
                    agent.proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    log("test", f"pid {agent.proc.pid} does not end by itself, SIGTERM")
                    agent.proc.terminate()
                    try:
                        agent.proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        log("test", f"pid {agent.proc.pid} ignores SIGTERM, SIGKILL")
                        agent.proc.kill()
        workdir.cleanup()
    return 0


if __name__ == "__main__":
    sys.exit(main())
