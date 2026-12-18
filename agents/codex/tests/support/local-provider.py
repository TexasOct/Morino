#!/usr/bin/env python3
"""Installed Codex transport control with an isolated, scripted Responses peer.

This is not provider-quality acceptance or an OS network sandbox. No real login,
credentials, model service or user config participates. Native App Server still
owns every thread/turn/item notification and persisted thread read.
"""
import http.server
import json
import os
import subprocess
import sys
import threading
from pathlib import Path

native, home_arg, evidence_arg, *args = sys.argv[1:]
home = Path(home_arg)
home.mkdir(parents=True, exist_ok=True)
evidence = Path(evidence_arg)
lock = threading.Lock()
count = len(evidence.read_text().splitlines()) if evidence.exists() else 0


class Provider(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def do_POST(self):
        global count
        length = int(self.headers.get("Content-Length", "0"))
        if not 0 < length <= 4 * 1024 * 1024:
            self.send_error(413)
            return
        body = json.loads(self.rfile.read(length))
        with lock:
            count += 1
            number = count
            with evidence.open("a") as output:
                output.write(json.dumps({"path": self.path, "request": body}) + "\n")
        text = f"Native Codex fixture reply {number}"
        message = {"id": f"native-answer-{number}", "type": "message", "role": "assistant",
                   "phase": "final_answer", "content": [{"type": "output_text", "text": text}]}
        reasoning = {"id": f"native-reasoning-{number}", "type": "reasoning",
                     "summary": [{"type": "summary_text", "text": "Check the fixture."}]}
        events = [
            {"type": "response.created", "response": {"id": f"response-{number}"}},
            {"type": "response.output_item.added", "output_index": 0,
             "item": {**reasoning, "summary": []}},
            {"type": "response.reasoning_summary_part.added", "item_id": reasoning["id"],
             "output_index": 0, "summary_index": 0, "part": {"type": "summary_text", "text": ""}},
            {"type": "response.reasoning_summary_text.delta", "item_id": reasoning["id"],
             "output_index": 0, "summary_index": 0, "delta": "Check the fixture."},
            {"type": "response.output_item.done", "output_index": 0, "item": reasoning},
            {"type": "response.output_item.added", "output_index": 1,
             "item": {**message, "content": []}},
            {"type": "response.output_text.delta", "item_id": message["id"],
             "output_index": 1, "content_index": 0, "delta": text},
            {"type": "response.output_item.done", "output_index": 1, "item": message},
            {"type": "response.completed", "response": {"id": f"response-{number}",
             "usage": {"input_tokens": 20, "input_tokens_details": {"cached_tokens": 5},
                       "output_tokens": 8, "output_tokens_details": {"reasoning_tokens": 3},
                       "total_tokens": 28}}},
        ]
        tool_mode = os.environ.get("MORINO_CODEX_FIXTURE_TOOLS")
        if tool_mode in ("1", "background") and number == 1:
            # Native exec_command and its App Server item are produced by Codex,
            # not injected as fabricated Octarium tool notifications.
            command = "printf octarium_native_tool | tee octarium-native-write.txt"
            if tool_mode == "background":
                command = "sleep 2; " + command
            arguments = {"cmd": command, "yield_time_ms": 1000,
                         "max_output_tokens": 100}
            if shell := os.environ.get("MORINO_CODEX_FIXTURE_SHELL"):
                arguments.update(shell=shell, login=False, tty=False)
            events = [events[0], {
                "type": "response.output_item.done",
                "item": {"type": "function_call", "call_id": "native-command-call",
                         "name": "exec_command",
                         "arguments": json.dumps(arguments)},
            }, events[-1]]
        response = "".join(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n" for event in events).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Provider)
port = server.server_address[1]
hook_fixture = os.environ.get("MORINO_CODEX_FIXTURE_HOOKS") == "1"
hook_config = 'features = { hooks = true }\n' if hook_fixture else ''
if hook_fixture:
    (home / "hooks.json").write_text(json.dumps({"hooks": {"PreToolUse": [{
        "matcher": "Bash", "hooks": [{"type": "command", "command": "sleep 2", "timeout": 1}]
    }]}}))
(home / "config.toml").write_text(f'''{hook_config}model = "gpt-5.4"
model_provider = "octarium-fixture"
model_reasoning_effort = "medium"
[model_providers.octarium-fixture]
name = "Octarium local transport fixture"
base_url = "http://127.0.0.1:{port}/v1"
wire_api = "responses"
requires_openai_auth = false
supports_websockets = false
request_max_retries = 0
stream_max_retries = 0
[analytics]
enabled = false
[feedback]
enabled = false
''')
threading.Thread(target=server.serve_forever, daemon=True).start()
env = dict(os.environ, CODEX_HOME=str(home))
for key in ("OPENAI_API_KEY", "CODEX_API_KEY", "CODEX_THREAD_ID"):
    env.pop(key, None)
try:
    # Same owned process group; parent stop/reaper controls this whole fixture.
    if hook_fixture:
        # Approve only our generated hook, using the native catalog's content
        # hash in this disposable home. Production trust policy is untouched.
        bootstrap = subprocess.Popen([native, "app-server", "--listen", "stdio://"],
                                     stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, text=True, env=env)
        def request(value):
            bootstrap.stdin.write(json.dumps(value) + "\n")
            bootstrap.stdin.flush()
            for line in bootstrap.stdout:
                frame = json.loads(line)
                if frame.get("id") == value["id"]:
                    return frame["result"]
            raise RuntimeError("native hook catalog closed before response")
        try:
            request({"id":1, "method":"initialize", "params":{
                "clientInfo":{"name":"octarium-hook-fixture", "version":"1"},
                "capabilities":{"experimentalApi":True}}})
            bootstrap.stdin.write(json.dumps({"method":"initialized", "params":{}}) + "\n")
            catalog = request({"id":2, "method":"hooks/list", "params":{"cwds":[os.getcwd()]}})
            hooks = [hook for group in catalog["data"] for hook in group["hooks"]
                     if hook["sourcePath"] == str((home / "hooks.json").resolve())]
            assert len(hooks) == 1, "fixture must approve exactly its own hook"
            with (home / "config.toml").open("a") as config:
                for hook in hooks:
                    config.write(f'\n[hooks.state.{json.dumps(hook["key"])}]\ntrusted_hash = {json.dumps(hook["currentHash"])}\n')
        finally:
            bootstrap.terminate()
            bootstrap.wait(timeout=5)
    result = subprocess.run([native, *args], env=env)
finally:
    server.shutdown()
    server.server_close()
sys.exit(result.returncode)
