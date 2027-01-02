"""Deterministic ACP peer; production framing belongs to the official SDK."""
import json
import os
import sys
import time

mode = sys.argv[1]
pending = None
session = "fixture-session"
isolated = mode.startswith("isolated-")
if isolated:
    session = f"fixture-session-{os.getpid()}"
    mode = mode.removeprefix("isolated-")
selected_model = "model-a" if mode == "config-launch-delayed" else "model-b"
selected_effort = "balanced" if mode == "config-launch-delayed" else "quick"
selected_policy = "safe"
selected_mode = "plan"
selected_fast = False
permission_replies = set()
permission_count = 0
prompt_count = 0
probe_client = False
if os.environ.get("MORINO_ACP_FIXTURE_PID_FILE"):
    with open(os.environ["MORINO_ACP_FIXTURE_PID_FILE"], "w") as file:
        file.write(str(os.getpid()))


def send(value):
    print(json.dumps(value), flush=True)


def result(request_id, value):
    send({"jsonrpc": "2.0", "id": request_id, "result": value})


def update(value, owner=None):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {
        "sessionId": owner or session, "update": value,
    }})


def configuration(model="model-a", effort="balanced", reasoning=True):
    values = [{"value": "model-a", "name": "Model A"},
              {"value": "model-b", "name": "Model B"}]
    options = [{"id": "opaque-model-key", "name": "Model", "category": "model",
                "type": "select", "currentValue": model,
                "options": [{"group": "fixture", "name": "Fixture models", "options": values}]}]
    if reasoning:
        levels = ["balanced", "deep"] if model == "model-a" else ["quick"]
        options.append({"id": "opaque-effort-key", "name": "Effort", "category": "thought_level",
                        "type": "select", "currentValue": effort,
                        "options": [{"value": value, "name": value.title()} for value in levels]})
    return options


def extra_configuration():
    return [
        {"id": "approval-key", "name": "Approval policy", "category": "mode", "type": "select",
         "currentValue": selected_policy, "options": [{"group": "policies", "name": "Policies", "options": [
             {"value": "safe", "name": "Ask first", "description": "Confirm risky work"},
             {"value": "auto", "name": "Automatic"}]}]},
        {"id": "fast-key", "name": "Fast mode", "category": "model_config", "type": "boolean",
         "currentValue": selected_fast},
    ]


def auto_approve_configuration():
    return [
        {"id": "mode", "name": "Mode", "category": "mode", "type": "select",
         "currentValue": selected_mode, "options": [
             {"value": "default", "name": "Default", "description": "Ask before edits and commands."},
             {"value": "auto", "name": "Auto", "description": "Approve edits and safe commands."},
             {"value": "plan", "name": "Plan", "description": "Plan before executing."}]},
        {"id": "opaque-model-key", "name": "Model", "category": "model", "type": "select",
         "currentValue": selected_model, "options": [
             {"value": "model-a", "name": "Model A"}, {"value": "model-b", "name": "Model B"}]},
    ]


def v2_configuration(model="model-a", effort="balanced", fast=False):
    levels = ["balanced", "deep"] if model == "model-a" else ["quick"]
    return [
        {"configId": "opaque-model-key", "name": "Model", "category": "model",
         "type": "select", "currentValue": model,
         "options": [{"groupId": "fixture", "name": "Fixture models", "options": [
             {"value": "model-a", "name": "Model A"},
             {"value": "model-b", "name": "Model B"}]}]},
        {"configId": "opaque-effort-key", "name": "Effort", "category": "thought_level",
         "type": "select", "currentValue": effort,
         "options": [{"value": value, "name": value.title()} for value in levels]},
        {"configId": "fast-key", "name": "Fast mode", "category": "model_config",
         "type": "boolean", "currentValue": fast},
    ]


is_v2 = mode.startswith("v2-")
v2_permission_mode = mode == "v2-permission"

for line in sys.stdin:
    frame = json.loads(line)
    method = frame.get("method")
    request_id = frame.get("id")
    # The app's own session-free catalog probe is not a conversation; tests that
    # count this conversation's wire frames must not see it. Only `initialize`
    # names the client, so the flag holds for the rest of this process.
    params = frame.get("params") or {}
    client = params.get("clientInfo") or params.get("info") or {}
    if client.get("name") == "morino-settings-probe":
        probe_client = True
    if not probe_client and os.environ.get("MORINO_ACP_FIXTURE_METHOD_LOG"):
        with open(os.environ["MORINO_ACP_FIXTURE_METHOD_LOG"], "a") as log:
            log.write(json.dumps({"pid": os.getpid(), "method": method, "params": params}) + "\n")
    if method == "initialize":
        if mode == "startup-hang":
            continue
        if mode == "auth-required":
            send({"jsonrpc": "2.0", "id": request_id, "error": {"code": -32000, "message": "authentication required"}})
            continue
        if is_v2:
            assert params["protocolVersion"] == 2
            assert params["info"]["name"]
            session_caps = {"prompt": {"image": {}}}
            if mode == "v2-config":
                session_caps["options"] = {}
                session_caps["delete"] = {}
            result(request_id, {
                "protocolVersion": 2,
                "info": {"name": "fixture-v2", "version": "2.0"},
                "capabilities": {"session": session_caps},
            })
            continue
        if params.get("protocolVersion") == 2:
            assert params.get("info", {}).get("name")
        else:
            assert params["clientCapabilities"]["session"]["configOptions"]["boolean"] == {}
        session_caps = {"list": {}} if mode.startswith("history") else {}
        if mode in ("resume-only", "load-fallback-resume"):
            session_caps["resume"] = {}
        if mode == "close-capable":
            session_caps["close"] = {}
        auth_methods = [{"id": "oauth", "name": "OAuth"}] if mode == "new-auth-required" else []
        result(request_id, {"protocolVersion": 1, "agentCapabilities": {
            "loadSession": mode not in ("no-load", "history-no-load", "resume-only"),
            "sessionCapabilities": session_caps,
            "promptCapabilities": {"image": mode in ("images", "command-targets")},
        }, "authMethods": auth_methods, "agentInfo": {"name": "fixture", "version": "1"}})
    elif method == "session/options":
        assert is_v2
        result(request_id, {"configOptions": v2_configuration(selected_model, selected_effort, selected_fast)})
    elif method == "session/delete":
        assert is_v2
        result(request_id, {})
    elif method == "session/list":
        if is_v2:
            cwd = params["cwd"]
            cursor = params.get("cursor")
            if cursor is None:
                result(request_id, {"sessions": [{"sessionId": session, "cwd": cwd,
                       "title": "V2 historical fixture", "updatedAt": "2026-11-01T01:02:03Z"}], "nextCursor": "page-2"})
            else:
                assert cursor == "page-2"
                result(request_id, {"sessions": [{"sessionId": "fixture-other-v2", "cwd": cwd,
                       "title": "Other v2 fixture", "updatedAt": "2026-10-31T01:02:03Z"}]})
            continue
        assert mode.startswith("history")
        cwd = frame["params"]["cwd"]
        cursor = frame["params"].get("cursor")
        if cursor is None:
            result(request_id, {"sessions": [{"sessionId": session, "cwd": cwd,
                   "title": "Historical fixture", "updatedAt": "2026-11-01T01:02:03Z"}], "nextCursor": "page-2"})
        else:
            assert cursor == "page-2"
            result(request_id, {"sessions": [{"sessionId": "fixture-other", "cwd": cwd,
                   "title": "Other historical fixture", "updatedAt": "2026-10-31T01:02:03Z"}]})
    elif method == "session/new":
        if is_v2:
            result(request_id, {
                "sessionId": session,
                "configOptions": v2_configuration(selected_model, selected_effort, selected_fast),
                "availableCommands": [{"type": "command", "name": "review", "description": "Review changes"}],
            })
            continue
        if mode == "new-auth-required":
            send({"jsonrpc": "2.0", "id": request_id, "error": {"code": -32000, "message": "authentication required"}})
            continue
        if mode.startswith("history"):
            raise RuntimeError("historical activation must never replace the native session")
        if mode == "no-load":
            raise RuntimeError("resume must never fall back to session/new")
        if mode == "command-targets":
            update({"sessionUpdate": "available_commands_update", "availableCommands": [
                {"name": "new", "description": "Agent new workflow"},
                {"name": "compact", "description": "Agent compaction"},
            ]})
            result(request_id, {"sessionId": session})
        elif mode == "commands-live":
            update({"sessionUpdate": "available_commands_update", "availableCommands": [
                {"name": "foreign-command", "description": "Ignore"},
            ]}, "foreign-startup")
            update({"sessionUpdate": "available_commands_update", "availableCommands": [
                {"name": "review", "description": "Review current changes"},
            ]})
            result(request_id, {"sessionId": session})
        elif mode in ("fifo-same-settings", "fifo-changed-settings"):
            result(request_id, {"sessionId": session, "configOptions": configuration()})
        elif mode in ("options", "options-launch"):
            result(request_id, {"sessionId": session, "configOptions": extra_configuration()})
        elif mode == "launch-drops-thinking":
            result(request_id, {"sessionId": session,
                                "configOptions": configuration("model-a", "high") + extra_configuration()})
        elif mode in ("catalog-slow-enrich", "catalog-notify-enrich"):
            result(request_id, {"sessionId": session,
                                "configOptions": configuration(selected_model, selected_effort)})
        elif mode == "auto-approve":
            result(request_id, {"sessionId": session, "configOptions": auto_approve_configuration()})
        elif mode.startswith("legacy-mode"):
            result(request_id, {"sessionId": session, "modes": {
                "currentModeId": "safe", "availableModes": [
                    {"id": "safe", "name": "Safe"}, {"id": "auto", "name": "Automatic"},
                ]}})
        elif mode in ("config-settings", "config-launch-delayed", "usage-settings"):
            result(request_id, {"sessionId": session,
                                "configOptions": configuration(selected_model, selected_effort)})
            if mode == "usage-settings":
                update({"sessionUpdate": "usage_update", "used": 42, "size": 1000})
            update({"sessionUpdate": "available_commands_update", "availableCommands": [
                {"name": "review", "description": "Review current changes"},
                {"name": "compact", "description": "Compact the conversation"},
            ]})
        elif mode.startswith("config"):
            update({"sessionUpdate": "config_option_update",
                    "configOptions": configuration("model-b", "quick")}, "foreign-startup")
            update({"sessionUpdate": "config_option_update",
                    "configOptions": configuration("model-a", "deep")})
            result(request_id, {"sessionId": session, "configOptions": configuration()})
            update({"sessionUpdate": "config_option_update",
                    "configOptions": configuration("model-b", "quick")})
        else:
            result(request_id, {"sessionId": session})
    elif method == "session/load":
        assert mode != "history-no-load", "load must respect native capability"
        if mode in ("resume-only", "load-fallback-resume"):
            send({"jsonrpc": "2.0", "id": request_id, "error": {"code": -32601, "message": "session/load method not found"}})
            continue
        if mode == "load-missing":
            send({"jsonrpc": "2.0", "id": request_id, "error": {"code": -32002, "message": "native session does not exist"}})
            continue
        requested_session = frame["params"]["sessionId"]
        if isolated:
            # A restored native session keeps its old ID even though its
            # replacement transport is a different process.
            prefix = "fixture-session-"
            assert requested_session.startswith(prefix)
            assert requested_session.removeprefix(prefix).isdigit()
            session = requested_session
        else:
            assert requested_session == session
        if mode == "history-slow-replay":
            for index in range(5):
                time.sleep(0.12)
                update({"sessionUpdate": "agent_message_chunk", "messageId": f"slow-{index}",
                        "content": {"type": "text", "text": f"chunk {index}"}})
            result(request_id, {"configOptions": configuration()})
        elif mode == "history-large-record":
            update({"sessionUpdate": "user_message_chunk", "messageId": "user-0",
                    "content": {"type": "text", "text": "large history question"}})
            update({"sessionUpdate": "agent_message_chunk", "messageId": "answer-0",
                    "content": {"type": "text", "text": "x" * (1024 * 1024 + 1)}})
            result(request_id, {"configOptions": configuration()})
        elif mode.startswith("history"):
            # More than the ordinary 128 event channel; the response is the
            # authoritative replay frontier, not an inferred quiet interval.
            count = 2200 if mode == "history-large" else 150
            padding = ":" + "x" * 2048 if mode == "history-large" else ""
            for index in range(count):
                update({"sessionUpdate": "user_message_chunk", "messageId": f"user-{index}",
                        "content": {"type": "text", "text": f"history user {index}{padding}"}})
                update({"sessionUpdate": "agent_message_chunk", "messageId": f"assistant-{index}",
                        "content": {"type": "text", "text": f"history answer {index}{padding}"}})
            update({"sessionUpdate": "tool_call", "toolCallId": "historical-read", "title": "Read original file",
                    "kind": "read", "status": "in_progress", "rawInput": {"path": "original.txt"}})
            update({"sessionUpdate": "tool_call_update", "toolCallId": "historical-read",
                    "content": [{"type": "content", "content": {"type": "text", "text": "partial history"}}]})
            update({"sessionUpdate": "usage_update", "used": 42, "size": 1000})
            result(request_id, {"configOptions": configuration()})
            update({"sessionUpdate": "agent_message_chunk", "messageId": "assistant-0",
                    "content": {"type": "text", "text": " after load"}})
        else:
            result(request_id, {})
    elif method == "session/resume":
        requested_session = frame["params"]["sessionId"]
        if isolated:
            prefix = "fixture-session-"
            assert requested_session.startswith(prefix)
            assert requested_session.removeprefix(prefix).isdigit()
            session = requested_session
        else:
            assert requested_session == session
        if is_v2:
            if mode == "v2-resume-replay":
                assert params.get("replayFrom") == {"type": "start"}
                update({"sessionUpdate": "user_message_chunk", "messageId": "replayed-user",
                        "content": {"type": "text", "text": "replayed question"}})
                update({"sessionUpdate": "agent_message_chunk", "messageId": "replayed-agent",
                        "content": {"type": "text", "text": "replayed answer"}})
                update({"sessionUpdate": "replay_complete"})
            result(request_id, {"configOptions": v2_configuration(selected_model, selected_effort, selected_fast)})
            continue
        result(request_id, {"configOptions": configuration()})
    elif method == "session/close":
        assert frame["params"]["sessionId"] == session
        result(request_id, {})
    elif method == "session/set_mode":
        assert frame["params"]["sessionId"] == session
        assert frame["params"]["modeId"] in ("safe", "auto")
        if mode == "legacy-mode-refuse":
            send({"jsonrpc": "2.0", "id": request_id, "error": {"code": -32602, "message": "fixture mode refusal"}})
        elif mode == "legacy-mode-disconnect":
            os._exit(7)
        else:
            assert mode in ("legacy-mode", "legacy-mode-missing", "legacy-mode-conflict")
            if mode != "legacy-mode-missing":
                update({"sessionUpdate": "current_mode_update", "currentModeId": (
                    "safe" if mode == "legacy-mode-conflict" else frame["params"]["modeId"]
                )})
            result(request_id, {})
    elif method == "session/set_config_option":
        assert frame["params"]["sessionId"] == session
        if is_v2:
            if params["configId"] == "opaque-model-key":
                assert params["type"] == "id"
                selected_model = params["value"]
                selected_effort = "balanced" if selected_model == "model-a" else "quick"
            elif params["configId"] == "opaque-effort-key":
                assert params["type"] == "id"
                selected_effort = params["value"]
            elif params["configId"] == "fast-key":
                assert params["type"] == "boolean"
                assert isinstance(params["value"], bool)
                selected_fast = params["value"]
            result(request_id, {"configOptions": v2_configuration(selected_model, selected_effort, selected_fast)})
            continue
        if mode.startswith("history"):
            assert frame["params"]["configId"] == "opaque-model-key"
            update({"sessionUpdate": "tool_call_update", "toolCallId": "historical-read", "status": "completed",
                    "content": [{"type": "content", "content": {"type": "text", "text": "final history"}}]})
            update({"sessionUpdate": "agent_message_chunk", "messageId": "assistant-0",
                    "content": {"type": "text", "text": " before exit"}})
            result(request_id, {"configOptions": configuration(frame["params"]["value"])})
            if mode == "history-exit":
                os._exit(0)
            continue
        if mode in ("fifo-same-settings", "fifo-changed-settings"):
            assert frame["params"]["configId"] == "opaque-model-key"
            assert frame["params"]["value"] == "model-a"
            effective = configuration() if mode == "fifo-same-settings" else configuration("model-b", "quick")
            update({"sessionUpdate": "config_option_update", "configOptions": effective})
            result(request_id, {"configOptions": effective})
            result(pending, {"stopReason": "end_turn"})
            pending = None
            continue
        if mode == "catalog-notify-enrich":
            if frame["params"]["configId"] == "opaque-model-key" and frame["params"]["value"] == "model-a":
                update({"sessionUpdate": "config_option_update", "configOptions": configuration("model-a", "balanced")})
            else:
                update({"sessionUpdate": "config_option_update", "configOptions": configuration("model-b", "quick")})
            result(request_id, {"configOptions": []})
            continue
        if mode == "catalog-slow-enrich":
            if frame["params"]["configId"] == "opaque-model-key" and frame["params"]["value"] == "model-a":
                time.sleep(1.2)
                result(request_id, {"configOptions": configuration("model-a", "balanced")})
            else:
                result(request_id, {"configOptions": configuration("model-b", "quick")})
            continue
        if mode == "launch-drops-thinking":
            if frame["params"]["configId"] == "opaque-model-key":
                assert frame["params"]["value"] == "model-b"
                selected_model, selected_effort = "model-b", "quick"
                result(request_id, {"configOptions": configuration("model-b", "quick", reasoning=False)
                                    + extra_configuration()})
            else:
                assert frame["params"]["configId"] == "approval-key"
                assert frame["params"]["value"] == "auto"
                selected_policy = "auto"
                result(request_id, {"configOptions": configuration("model-b", "quick", reasoning=False)
                                    + extra_configuration()})
            continue
        if mode in ("options", "options-launch"):
            if frame["params"]["configId"] == "approval-key":
                assert frame["params"]["value"] in ("safe", "auto")
                selected_policy = frame["params"]["value"]
                assert "type" not in frame["params"]
            else:
                assert frame["params"]["configId"] == "fast-key"
                assert frame["params"]["type"] == "boolean"
                assert isinstance(frame["params"]["value"], bool)
                selected_fast = frame["params"]["value"]
            result(request_id, {"configOptions": extra_configuration()})
            continue
        if mode == "auto-approve":
            if frame["params"]["configId"] == "mode":
                assert frame["params"]["value"] in ("default", "auto", "plan")
                selected_mode = frame["params"]["value"]
            else:
                assert frame["params"]["configId"] == "opaque-model-key"
                selected_model = frame["params"]["value"]
            result(request_id, {"configOptions": auto_approve_configuration()})
            continue
        if mode == "config-launch-delayed":
            if frame["params"]["configId"] == "opaque-model-key":
                assert frame["params"]["value"] == "model-b"
                result(request_id, {"configOptions": []})
                time.sleep(0.15)
                selected_model, selected_effort = "model-b", "quick"
                changed = configuration(selected_model, selected_effort)
                changed[1]["options"].append({"value": "deep", "name": "Deep"})
                update({"sessionUpdate": "config_option_update", "configOptions": changed})
            else:
                assert selected_model == "model-b" and frame["params"]["value"] == "deep"
                selected_effort = "deep"
                changed[1]["currentValue"] = selected_effort
                result(request_id, {"configOptions": changed})
            continue
        if mode in ("config-settings", "usage-settings"):
            if frame["params"]["configId"] == "opaque-model-key":
                selected_model = frame["params"]["value"]
                assert selected_model in ("model-a", "model-b")
                selected_effort = "balanced" if selected_model == "model-a" else "quick"
            else:
                assert frame["params"]["configId"] == "opaque-effort-key"
                selected_effort = frame["params"]["value"]
                assert selected_effort in (["balanced", "deep"] if selected_model == "model-a" else ["quick"])
            result(request_id, {"configOptions": configuration(selected_model, selected_effort)})
            continue
        assert frame["params"]["configId"] == "opaque-model-key"
        assert frame["params"]["value"] in ("model-a", "model-b")
        if mode == "config-refuse":
            send({"jsonrpc": "2.0", "id": request_id, "error": {"code": -32602, "message": "fixture refusal"}})
        elif mode == "config-internal":
            send({"jsonrpc": "2.0", "id": request_id, "error": {"code": -32603, "message": "fixture uncertain"}})
        elif mode == "config-disconnect":
            os._exit(7)
        elif mode == "config-pending":
            continue
        elif mode == "config-oversized":
            result(request_id, {"configOptions": configuration(), "_meta": {"payload": "x" * (1024 * 1024 + 1)}})
        else:
            update({"sessionUpdate": "config_option_update", "configOptions": configuration("model-a", "deep")})
            result(request_id, {"configOptions": configuration("model-b", "quick", reasoning=False)})
            update({"sessionUpdate": "config_option_update", "configOptions": configuration("model-a", "balanced")})
    elif method == "session/prompt":
        if is_v2:
            prompt_count += 1
            result(request_id, {"messageId": f"prompt-{prompt_count}"})
            update({"sessionUpdate": "state_update", "state": "running"})
            tool_id = f"v2-tool-{prompt_count}"
            update({"sessionUpdate": "tool_call_update", "toolCallId": tool_id,
                    "title": "v2 command", "kind": "execute", "status": "in_progress"})
            if mode == "v2-cancel":
                pending = request_id
                continue
            if mode == "v2-permission":
                pending = request_id
                permission_count = 1
                permission_replies = set()
                send({"jsonrpc": "2.0", "id": 101, "method": "session/request_permission", "params": {
                    "sessionId": session,
                    "title": "Run command",
                    "subject": {"type": "tool_call", "toolCall": {
                        "toolCallId": tool_id, "title": "v2 command", "status": "in_progress"
                    }},
                    "options": [
                        {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                        {"optionId": "always", "name": "Allow always", "kind": "allow_always"},
                        {"optionId": "deny", "name": "Reject", "kind": "reject_once"},
                    ],
                }})
                continue
            if mode == "v2-subagents":
                update({"sessionUpdate": "subagent_update", "sessionId": "child-1",
                        "title": "Researcher", "description": "Audit protocol",
                        "state": {"state": "running"}})
                update({"sessionUpdate": "subagent_update", "sessionId": "child-2",
                        "title": "Helper", "state": {"state": "running"}}, "child-1")
                update({"sessionUpdate": "tool_call_update", "toolCallId": "child-tool-1",
                        "name": "read", "title": "Inspect schema", "status": "completed"}, "child-1")
                update({"sessionUpdate": "agent_message_chunk", "messageId": "child-msg-1",
                        "content": {"type": "text", "text": "audit complete"}}, "child-1")
                update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"}, "child-1")
            update({"sessionUpdate": "tool_call_content_chunk", "toolCallId": tool_id,
                    "content": {"type": "content", "content": {"type": "text", "text": "v2 partial"}}})
            update({"sessionUpdate": "tool_call_update", "toolCallId": tool_id, "status": "completed"})
            update({"sessionUpdate": "agent_message_chunk", "messageId": f"agent-{prompt_count}",
                    "content": {"type": "text", "text": "v2 fixture complete"}})
            update({"sessionUpdate": "usage_update", "used": 64, "size": 2000})
            update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
            continue
        if mode == "config-launch-delayed":
            assert (selected_model, selected_effort) == ("model-b", "deep")
        if mode in ("options-launch", "launch-drops-thinking"):
            assert selected_policy == "auto", f"initial permission option was not applied before the first prompt: {selected_policy}"
        if mode == "launch-drops-thinking":
            assert selected_model == "model-b"
        if mode.startswith("history") and mode != "history-input":
            raise RuntimeError("history tests must not replay or invent an input")
        if mode == "usage-settings":
            update({"sessionUpdate": "usage_update", "used": 7, "size": 2000})
        assert mode in ("images", "command-targets") or not any(block["type"] == "image" for block in frame["params"]["prompt"])
        if mode == "command-targets":
            assert frame["params"]["prompt"][0]["text"] == "/new\t  中文\nargument", "only the explicit leading target is translated"
            assert len(frame["params"]["prompt"]) == 2, "image survives target translation"
            update({"sessionUpdate": "available_commands_update", "availableCommands": []})
        if mode == "steer" and pending is not None:
            # Mirror real agy acp: superseded prompt immediately replies end_turn
            # with no usage, in-progress step-1 continues streaming, then the
            # steered step replies and finishes with end_turn.
            result(pending, {"stopReason": "end_turn"})
            update({"sessionUpdate": "agent_message_chunk", "messageId": "step-1",
                    "content": {"type": "text", "text": " continued"}})
            update({"sessionUpdate": "agent_message_chunk", "messageId": "step-3",
                    "content": {"type": "text", "text": "steered reply"}})
            result(request_id, {"stopReason": "end_turn"})
            pending = None
            continue
        pending = request_id
        prompt_count += 1
        if mode == "steer" and prompt_count == 1:
            update({"sessionUpdate": "agent_message_chunk", "messageId": "step-1",
                    "content": {"type": "text", "text": "starting"}})
            continue
        if mode in ("fifo-same-settings", "fifo-changed-settings") and prompt_count == 1:
            # The setter is an explicit fixture barrier, not a sleep: its
            # notification and this turn's completion share one inbound batch.
            continue
        if mode == "commands-live":
            update({"sessionUpdate": "available_commands_update", "availableCommands": []})
        # ACP tool IDs are session-unique, including sequential queued turns.
        tool_id = f"tool-{prompt_count}"
        if mode == "orphan":
            update({"sessionUpdate": "tool_call_update", "toolCallId": "unknown", "status": "completed"})
        if mode == "tool-snapshot":
            update({"sessionUpdate": "tool_call_update", "toolCallId": tool_id,
                    "title": "fixture command", "kind": "execute", "status": "in_progress",
                    "rawOutput": "recovered output"})
        elif mode != "permission-only":
            update({"sessionUpdate": "tool_call", "toolCallId": tool_id,
                    "title": "fixture command", "kind": "execute", "status": "in_progress"})
            update({"sessionUpdate": "tool_call_update", "toolCallId": tool_id,
                    "content": [{"type": "content", "content": {"type": "text", "text": "partial"}}]})
        if mode in ("cancel", "cancel-disconnect", "config-pending") or (
            mode == "cancel-streaming" and prompt_count == 1
        ):
            continue
        if mode.startswith("permission") or mode == "auto-approve":
            permission_replies = set()
            permission_count = 17 if mode == "permission-many" else 1
            for index in range(permission_count):
                send({"jsonrpc": "2.0", "id": 101 + index, "method": "session/request_permission", "params": {
                    "sessionId": session, "toolCall": {"toolCallId": f"tool-{index + 1}", "title": "  "},
                    "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                                {"optionId": "always", "name": "Allow always", "kind": "allow_always"},
                                {"optionId": "deny", "name": "Reject", "kind": "reject_once"},
                                {"optionId": "never", "name": "Reject always", "kind": "reject_always"}],
                }})
            if mode == "permission-requester-cancel":
                send({"jsonrpc": "2.0", "method": "$/cancel_request", "params": {"requestId": 101}})
            if mode == "permission-disconnect":
                os._exit(7)
            if mode == "permission-pressure":
                # The startup has been drained: two tool updates + one request
                # + these 125 updates fill the ordinary 128-event channel.
                for _ in range(125):
                    update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "x"}})
            continue
        if mode == "disconnect":
            os._exit(7)
        if mode == "oversized-result":
            result(request_id, {"stopReason": "end_turn", "_meta": {"payload": "x" * (1024 * 1024 + 1)}})
            continue
        if mode == "large-diff":
            update({"sessionUpdate": "tool_call_update", "toolCallId": tool_id,
                    "content": [{"type": "diff", "path": "/tmp/mount.rs",
                                 "oldText": "a" * (540 * 1024),
                                 "newText": "b" * (540 * 1024)}]})
        elif mode == "huge-update":
            update({"sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": "x" * (9 * 1024 * 1024)}})
        elif mode in ("flood", "byte-flood", "oversized"):
            size = {"flood": 1, "byte-flood": 70 * 1024, "oversized": 1024 * 1024 + 1}[mode]
            for _ in range(1 if mode == "oversized" else 300):
                update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "x" * size}})
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "foreign"}}, "different-session")
        update({"sessionUpdate": "tool_call_update", "toolCallId": tool_id, "status": "failed" if mode == "failed" else "completed"})
        update({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "fixture complete"}})
        result(request_id, {"stopReason": "end_turn"})
    elif method == "session/cancel":
        if is_v2:
            update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "cancelled"})
            pending = None
            continue
        assert pending is not None, "cancel overtook its accepted prompt"
        if mode == "cancel-disconnect":
            os._exit(7)
        if mode == "cancel-streaming":
            update({"sessionUpdate": "tool_call_update", "toolCallId": f"tool-{prompt_count}",
                    "status": "completed"})
            update({"sessionUpdate": "agent_message_chunk", "messageId": f"cancel-{prompt_count}",
                    "content": {"type": "text", "text": "trailing output before cancel settles"}})
        result(pending, {"stopReason": "cancelled"})
        pending = None
    elif request_id is not None and 101 <= request_id < 101 + permission_count and "result" in frame:
        assert request_id not in permission_replies, "permission responder answered twice"
        permission_replies.add(request_id)
        outcome = frame["result"]["outcome"]
        if mode in ("permission", "permission-requester-cancel"):
            assert outcome == {"outcome": "cancelled"}
        else:
            assert outcome == {"outcome": "cancelled"} or (
                outcome.get("outcome") == "selected" and outcome.get("optionId") in ("allow", "always", "deny", "never"))
        if mode == "permission-pressure":
            assert outcome == {"outcome": "cancelled"}
            continue
        if len(permission_replies) == permission_count and pending is not None:
            status = "completed" if (mode == "auto-approve" and selected_mode != "plan") or v2_permission_mode else "failed"
            if mode == "permission-only":
                assert outcome["outcome"] == "selected"
                status = "completed"
            if v2_permission_mode:
                update({"sessionUpdate": "tool_call_update", "toolCallId": f"v2-tool-{prompt_count}", "status": status})
                update({"sessionUpdate": "agent_message_chunk", "messageId": f"perm-{prompt_count}",
                        "content": {"type": "text", "text": f"outcome:{outcome.get('outcome')}:{outcome.get('optionId', '')}"}})
                update({"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
            else:
                update({"sessionUpdate": "tool_call_update", "toolCallId": "tool-1", "status": status})
                result(pending, {"stopReason": "end_turn"})
            pending = None
