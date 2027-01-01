#!/usr/bin/env node
// Minimal Claude Code stream-json fixture: same frame vocabulary as the real
// CLI, no model. It also writes a native transcript so history paths are real.
import fs from "node:fs";
import assert from "node:assert/strict";
import path from "node:path";
import readline from "node:readline";

const mode = process.argv[2] || "rich";
const SESSION = "3f2a1b4c-5d6e-4f70-8a9b-0c1d2e3f4a5b";
const args = process.argv.slice(3);
const resumeAt = args.indexOf("--resume");
const freshAt = args.indexOf("--session-id");
const session =
  resumeAt >= 0 ? args[resumeAt + 1] : freshAt >= 0 ? args[freshAt + 1] : SESSION;
const home = process.env.CLAUDE_CONFIG_DIR;
const slug = process.cwd().replace(/[^a-zA-Z0-9]/g, "-");
const transcript = home ? path.join(home, "projects", slug, `${session}.jsonl`) : null;
let turn = 0;
let inFlightTurn = false;
let lastTool = null;
let pendingPermission = null;
const pendingPermissions = new Map();
let pendingHook = null;
let permissionAt = args.indexOf("--permission-mode");
let permissionMode = permissionAt >= 0 ? args[permissionAt + 1] : mode.startsWith("permission") ? "manual" : "default";
const allowBypass =
  args.includes("--allow-dangerously-skip-permissions") ||
  args.includes("--dangerously-skip-permissions") ||
  permissionMode === "bypassPermissions";
let selectedModel = args.includes("--model") ? args[args.indexOf("--model") + 1] : "default";
let effort = args.includes("--effort") ? args[args.indexOf("--effort") + 1] : "medium";

function emit(frame) {
  process.stdout.write(JSON.stringify(frame) + "\n");
}
function record(entry) {
  if (!transcript) return;
  fs.mkdirSync(path.dirname(transcript), { recursive: true });
  fs.appendFileSync(
    transcript,
    JSON.stringify({
      cwd: process.cwd(),
      sessionId: session,
      isSidechain: false,
      timestamp: new Date().toISOString(),
      version: "2.1.330",
      ...entry,
    }) + "\n",
  );
}
let sequence = 0;
function uuid(name) {
  return `${name}-0000-4000-8000-${String(++sequence).padStart(12, "0")}`;
}

emit({
  type: "system",
  subtype: "init",
  session_id: session,
  cwd: process.cwd(),
  model: "claude-sonnet-4-5",
  permissionMode,
  tools: ["Bash", "Read", "Write"],
  slash_commands: ["review"],
  agents: [],
  skills: [],
  plugins: [],
  mcp_servers: [],
  claude_code_version: "2.1.330",
  capabilities: [],
  uuid: uuid("init"),
});

function resultFrame(subtype, isError, text) {
  emit({
    type: "result",
    subtype,
    is_error: isError,
    result: text,
    session_id: session,
    duration_ms: 5,
    num_turns: turn,
    total_cost_usd: 0,
    permission_denials: [],
    usage: {
      input_tokens: 11,
      output_tokens: 7,
      cache_read_input_tokens: 3,
      cache_creation_input_tokens: 0,
    },
    modelUsage: {
      "claude-sonnet-4-5": {
        input_tokens: 11,
        output_tokens: 7,
        cache_read_input_tokens: 3,
        cache_creation_input_tokens: 0,
      },
    },
    uuid: uuid("result"),
  });
}

function assistantText(text, id) {
  const entryUuid = uuid("assistant");
  emit({
    type: "assistant",
    session_id: session,
    parent_tool_use_id: null,
    uuid: entryUuid,
    timestamp: new Date().toISOString(),
    message: {
      id,
      type: "message",
      role: "assistant",
      model: mode === "routed-thinking" ? "group/auto-deepseek-v4-1-flash" : "claude-sonnet-4-5",
      content: [{ type: "text", text }],
      stop_reason: "end_turn",
      usage: { input_tokens: 11, output_tokens: 7, cache_read_input_tokens: 3 },
    },
  });
  record({
    type: "assistant",
    uuid: entryUuid,
    parentUuid: null,
    message: {
      id,
      role: "assistant",
      model: mode === "routed-thinking" ? "group/auto-deepseek-v4-1-flash" : "claude-sonnet-4-5",
      content: [{ type: "text", text }],
      stop_reason: "end_turn",
      usage: { input_tokens: 11, output_tokens: 7, cache_read_input_tokens: 3 },
    },
  });
}

function assistantThinking(thinking, id) {
  const entryUuid = uuid("thinking");
  emit({
    type: "assistant",
    session_id: session,
    parent_tool_use_id: null,
    uuid: entryUuid,
    timestamp: new Date().toISOString(),
    message: {
      id,
      type: "message",
      role: "assistant",
      model: mode === "routed-thinking" ? "group/auto-deepseek-v4-1-flash" : "claude-sonnet-4-5",
      content: [{ type: "thinking", thinking }],
      stop_reason: null,
    },
  });
  record({
    type: "assistant",
    uuid: entryUuid,
    parentUuid: null,
    message: {
      id,
      role: "assistant",
      model: mode === "routed-thinking" ? "group/auto-deepseek-v4-1-flash" : "claude-sonnet-4-5",
      content: [{ type: "thinking", thinking }],
      stop_reason: null,
    },
  });
}

function runTurn(text, content) {
  turn += 1;
  const id = `msg_${turn}`;
  record({
    type: "user",
    uuid: uuid("user"),
    parentUuid: null,
    message: { role: "user", content },
  });
  if (mode === "multi-turn-thinking") {
    record({
      type: "user",
      uuid: uuid("meta"),
      parentUuid: null,
      isMeta: true,
      turnCompanion: true,
      message: {
        role: "user",
        content: [{ type: "text", text: "[Image: source: /tmp/companion.png]" }],
      },
    });
  }
  emit({ type: "system", subtype: "status", status: "requesting", session_id: session, uuid: uuid("status") });
  emit({
    type: "stream_event",
    session_id: session,
    parent_tool_use_id: null,
    api_message_id: id,
    uuid: uuid("stream"),
    event: {
      type: "message_start",
      message: {
        id,
        role: "assistant",
        model: mode === "routed-thinking" ? "group/auto-deepseek-v4-1-flash" : "claude-sonnet-4-5",
        content: [],
      },
    },
  });
  if (mode === "multi-turn-thinking") {
    assistantThinking(`thought-${turn}`, id);
  }
  emit({
    type: "stream_event",
    session_id: session,
    parent_tool_use_id: null,
    api_message_id: id,
    uuid: uuid("stream"),
    event: { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
  });
  for (const part of ["hel", "lo"]) {
    emit({
      type: "stream_event",
      session_id: session,
      parent_tool_use_id: null,
      api_message_id: id,
      uuid: uuid("stream"),
      event: { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: part } },
    });
  }
  assistantText(mode === "multi-turn-thinking" ? `reply-${turn}` : "hello", id);
  if (mode === "multi-turn-thinking") {
    record({
      type: "system",
      subtype: "stop_hook_summary",
      uuid: uuid("stop-hook"),
      parentUuid: null,
    });
  }
  for (const event of [
    { type: "content_block_stop", index: 0 },
    { type: "message_delta", delta: { stop_reason: "end_turn" } },
    { type: "message_stop" },
  ]) {
    emit({ type: "stream_event", session_id: session, parent_tool_use_id: null,
      api_message_id: id, uuid: uuid("stream"), event });
  }
  if ((mode.startsWith("steer") || mode === "subagent") && text.includes("subagent")) {
    const toolId = `call_sub_${turn}`;
    emit({ type: "assistant", session_id: session, parent_tool_use_id: null, uuid: uuid("assistant"),
      message: { id: `msg_${turn}_agent`, role: "assistant", model: "claude-sonnet-4-5",
        content: [{ type: "tool_use", id: toolId, name: "Agent",
          input: { description: "probe", prompt: "List the files", subagent_type: "Explore" } }],
        stop_reason: "tool_use" } });
    subagentTurn(toolId);
    return;
  }
  if (text.includes("tool")) {
    const toolId = `call_${turn}`;
    const input = { command: "echo hi", description: "Echo" };
    const toolMessage = {
      id: `msg_${turn}_tool`,
      role: "assistant",
      model: "claude-sonnet-4-5",
      content: [{ type: "tool_use", id: toolId, name: "Bash", input }],
      stop_reason: "tool_use",
    };
    const toolUuid = uuid("assistant");
    record({
      type: "assistant",
      uuid: toolUuid,
      parentUuid: null,
      message: toolMessage,
    });
    emit({
      type: "assistant",
      session_id: session,
      parent_tool_use_id: null,
      uuid: toolUuid,
      message: toolMessage,
    });
    lastTool = toolId;
    if (mode === "permission-concurrent") {
      const secondId = `call_${turn}_b`;
      const secondInput = { command: "echo bye", description: "Echo second" };
      const secondMessage = {
        id: `msg_${turn}_tool_b`,
        role: "assistant",
        model: "claude-sonnet-4-5",
        content: [{ type: "tool_use", id: secondId, name: "Bash", input: secondInput }],
        stop_reason: "tool_use",
      };
      emit({
        type: "assistant",
        session_id: session,
        parent_tool_use_id: null,
        uuid: uuid("assistant"),
        message: secondMessage,
      });
      pendingPermissions.set(`perm_${turn}_a`, { tool_use_id: toolId, output: "hi" });
      pendingPermissions.set(`perm_${turn}_b`, { tool_use_id: secondId, output: "bye" });
      emit({
        type: "control_request",
        request_id: `perm_${turn}_a`,
        request: {
          subtype: "can_use_tool",
          tool_name: "Bash",
          display_name: "Bash",
          input,
          description: "echo hi",
          tool_use_id: toolId,
        },
      });
      emit({
        type: "control_request",
        request_id: `perm_${turn}_b`,
        request: {
          subtype: "can_use_tool",
          tool_name: "Bash",
          display_name: "Bash",
          input: secondInput,
          description: "echo bye",
          tool_use_id: secondId,
        },
      });
      return;
    }
    if (mode === "permission") {
      pendingPermission = { request_id: `perm_${turn}`, tool_use_id: toolId };
      emit({
        type: "control_request",
        request_id: pendingPermission.request_id,
        request: {
          subtype: "can_use_tool",
          tool_name: "Bash",
          display_name: "Bash",
          input,
          description: "echo hi",
          tool_use_id: toolId,
        },
      });
      return;
    }
    toolResult(toolId, false, "hi");
    return;
  }
  if (
    (mode === "follow-up" ||
      mode === "follow-up-send-now" ||
      mode === "follow-up-failed" ||
      mode === "active") &&
    turn === 1
  ) {
    inFlightTurn = true;
    if (mode === "active") {
      return;
    }
    const deadline = Date.now() + 15000;
    const timer = setInterval(() => {
      if (!inFlightTurn) {
        clearInterval(timer);
        return;
      }
      assert.ok(Date.now() < deadline, "Backend must release the first turn");
      if (!fs.existsSync("continue-turn-1")) return;
      clearInterval(timer);
      inFlightTurn = false;
      if (mode === "follow-up-failed") {
        resultFrame("error_during_execution", true, "turn failed");
      } else {
        resultFrame("success", false, "hello");
      }
    }, 10);
    return;
  }
  if (mode === "wait" || mode === "routed-thinking") {
    return;
  }
  emit({ type: "system", subtype: "status", status: "idle", session_id: session, uuid: uuid("status") });
  resultFrame("success", false, "hello");
}

function finishChild(toolId) {
  emit({ type: "system", subtype: "task_updated", session_id: session, task_id: "child1",
    patch: { status: "completed", end_time: 1795696997563 }, uuid: uuid("task") });
  emit({ type: "system", subtype: "task_notification", session_id: session, task_id: "child1",
    tool_use_id: toolId, status: "completed", summary: "one file", uuid: uuid("task") });
  toolResult(toolId, false, "one file");
}

function subagentTurn(toolId) {
  const agent = "child1";
  const childDir = path.join(path.dirname(transcript), session, "subagents");
  fs.mkdirSync(childDir, { recursive: true });
  fs.writeFileSync(
    path.join(childDir, `agent-${agent}.meta.json`),
    JSON.stringify({
      agentType: "Explore",
      isBuiltIn: true,
      description: "probe",
      toolUseId: toolId,
      spawnDepth: 1,
      finished: true,
    }),
  );
  const child = [
    {
      type: "user",
      uuid: "child-u1",
      parentUuid: null,
      isSidechain: true,
      message: { role: "user", content: "List the files" },
    },
    {
      type: "assistant",
      uuid: "child-a1",
      parentUuid: "child-u1",
      isSidechain: true,
      message: {
        role: "assistant",
        content: [
          { type: "text", text: "listing" },
          { type: "tool_use", id: "child-t1", name: "Bash", input: { command: "ls" } },
        ],
      },
    },
    {
      type: "user",
      uuid: "child-u2",
      parentUuid: "child-a1",
      isSidechain: true,
      message: {
        role: "user",
        content: [{ type: "tool_result", tool_use_id: "child-t1", is_error: false, content: "a.rs" }],
      },
    },
    {
      type: "assistant",
      uuid: "child-a2",
      parentUuid: "child-u2",
      isSidechain: true,
      message: { role: "assistant", content: [{ type: "text", text: "one file" }] },
    },
  ];
  fs.writeFileSync(
    path.join(childDir, `agent-${agent}.jsonl`),
    child.map((entry) => JSON.stringify(entry)).join("\n") + "\n",
  );
  emit({ type: "system", subtype: "task_started", session_id: session, task_id: agent,
    run_id: "run-1", tool_use_id: toolId, description: "probe", subagent_type: "Explore",
    is_backgrounded: false, spawn_depth: 1, task_type: "local_agent", prompt: "List the files",
    uuid: uuid("task") });
  emit({ type: "assistant", session_id: session, parent_tool_use_id: toolId, uuid: uuid("child"),
    message: { id: "child-msg", role: "assistant", model: "claude-sonnet-4-5",
      content: [{ type: "text", text: "one file" }], stop_reason: "end_turn" } });
  emit({ type: "system", subtype: "task_progress", session_id: session, task_id: agent,
    tool_use_id: toolId, last_tool_name: "Bash",
    usage: { total_tokens: 48, tool_uses: 1, duration_ms: 40 }, uuid: uuid("task") });
  if (mode === "steer" || mode === "steer-receipt-only") {
    // Hold the child at a tool boundary so the host can steer it.
    pendingHook = { requestId: `hook_${turn}`, agentId: agent, toolId };
    setTimeout(() => {
      if (!pendingHook) return;
      emit({ type: "control_request", request_id: pendingHook.requestId,
        request: { subtype: "hook_callback", callback_id: "morino-steer",
          input: { session_id: session, agent_id: agent, agent_type: "Explore",
            hook_event_name: "PreToolUse", tool_name: "Bash", tool_use_id: "child-t1" },
          tool_use_id: "child-t1" } });
    }, 600);
    return;
  }
  if (mode === "steer-noboundary") {
    // The child finishes without another tool call.
    pendingHook = { requestId: "", agentId: agent, toolId, noBoundary: true };
    setTimeout(() => {
      if (!pendingHook || !pendingHook.noBoundary) return;
      pendingHook = null;
      finishChild(toolId);
    }, 900);
    return;
  }
  finishChild(toolId);
}

function toolResult(toolId, isError, text) {
  record({
    type: "user",
    uuid: uuid("toolresult"),
    parentUuid: null,
    message: {
      role: "user",
      content: [{ type: "tool_result", tool_use_id: toolId, is_error: isError, content: text }],
    },
  });
  emit({
    type: "user",
    session_id: session,
    parent_tool_use_id: null,
    uuid: uuid("toolresult"),
    message: {
      role: "user",
      content: [{ type: "tool_result", tool_use_id: toolId, is_error: isError, content: text }],
    },
  });
  emit({ type: "system", subtype: "status", status: "idle", session_id: session, uuid: uuid("status") });
  resultFrame("success", false, "hello");
}

const rl = readline.createInterface({ input: process.stdin });
rl.on("line", (line) => {
  if (!line.trim()) return;
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  if (frame.type === "user") {
    const text = (frame.message.content || [])
      .filter((block) => block.type === "text")
      .map((block) => block.text)
      .join(" ");
    if (text.includes("abort")) return;
    if (inFlightTurn) {
      record({
        type: "user",
        uuid: uuid("user"),
        parentUuid: null,
        message: { role: "user", content: frame.message.content },
      });
      assistantText(`steered:${text}`, `msg_${turn}_steer`);
      return;
    }
    runTurn(text, frame.message.content);
    return;
  }
  if (frame.type === "control_response") {
    if (pendingHook && pendingHook.requestId && frame.response.request_id === pendingHook.requestId) {
      const text =
        (frame.response.response.hookSpecificOutput || {}).additionalContext || "";
      if (home) fs.writeFileSync(path.join(home, "steer.log"), text);
      const toolId = pendingHook.toolId;
      pendingHook = null;
      finishChild(toolId);
      return;
    }
    if (pendingPermissions.has(frame.response.request_id)) {
      const entry = pendingPermissions.get(frame.response.request_id);
      pendingPermissions.delete(frame.response.request_id);
      const allow = frame.response.response.behavior === "allow";
      const finishTurn = pendingPermissions.size === 0;
      record({
        type: "user",
        uuid: uuid("toolresult"),
        parentUuid: null,
        message: {
          role: "user",
          content: [{ type: "tool_result", tool_use_id: entry.tool_use_id, is_error: !allow, content: allow ? entry.output : "Denied by the Morino user" }],
        },
      });
      emit({
        type: "user",
        session_id: session,
        parent_tool_use_id: null,
        uuid: uuid("toolresult"),
        message: {
          role: "user",
          content: [{ type: "tool_result", tool_use_id: entry.tool_use_id, is_error: !allow, content: allow ? entry.output : "Denied by the Morino user" }],
        },
      });
      if (finishTurn) {
        emit({ type: "system", subtype: "status", status: "idle", session_id: session, uuid: uuid("status") });
        resultFrame("success", false, "hello");
      }
      return;
    }
    if (pendingPermission && frame.response.request_id === pendingPermission.request_id) {
      const allow = frame.response.response.behavior === "allow";
      const id = pendingPermission.tool_use_id;
      pendingPermission = null;
      toolResult(id, !allow, allow ? "hi" : "Denied by the Morino user");
    }
    return;
  }
  if (frame.type !== "control_request") return;
  const id = frame.request_id;
  const subtype = frame.request.subtype;
  const success = (response) =>
    emit({ type: "control_response", response: { subtype: "success", request_id: id, response } });
  const failure = (error) =>
    emit({
      type: "control_response",
      response: { subtype: "error", request_id: id, error, error_code: "invalid" },
    });
  switch (subtype) {
    case "initialize":
      success({
        commands: [{ name: "review", description: "Review the current diff" }],
        models:
          mode === "routed-thinking"
            ? [
                {
                  value: "default",
                  resolvedModel: "auto/deepseek-v4.1-flash[1m]",
                  displayName: "Default (recommended)",
                  supportsEffort: true,
                  supportedEffortLevels: ["low", "medium", "high", "xhigh", "max"],
                },
                {
                  value: "auto/deepseek-v4.1-flash[1m]",
                  resolvedModel: "auto/deepseek-v4.1-flash[1m]",
                  displayName: "DeepSeek V4.1 Flash",
                  supportsEffort: true,
                  supportedEffortLevels: ["low", "medium", "high", "xhigh", "max"],
                },
              ]
            : [
                { value: "default", displayName: "Default (recommended)", supportsEffort: true, supportedEffortLevels: ["low", "medium", "high"] },
                { value: "sonnet", displayName: "Sonnet", supportsEffort: true },
              ],
        agents: [],
        session_state: "idle",
        current_permission_mode: permissionMode,
      });
      break;
    case "set_model":
      selectedModel = frame.request.model;
      success({ model: selectedModel });
      break;
    case "get_settings":
      success({ applied: { model: selectedModel, effort } });
      break;
    case "apply_flag_settings": {
      const level = frame.request.settings?.effortLevel;
      const allowed =
        mode === "routed-thinking"
          ? ["low", "medium", "high", "xhigh", "max"]
          : ["low", "medium", "high"];
      if (!allowed.includes(level)) failure("invalid effort");
      else {
        if (mode !== "ignore-effort") effort = level;
        success({});
      }
      break;
    }
    case "set_permission_mode":
      if (frame.request.mode === "bypassPermissions" && !allowBypass) {
        emit({
          type: "control_response",
          response: {
            subtype: "error",
            request_id: id,
            error: "Cannot set permission mode to bypassPermissions because the session was not launched with --dangerously-skip-permissions",
            error_code: "bypass_not_launched",
          },
        });
      } else if (!["default", "manual", "acceptEdits", "auto", "plan", "dontAsk", "bypassPermissions"].includes(frame.request.mode)) {
        failure("invalid mode");
      } else {
        permissionMode = frame.request.mode === "manual" ? "default" : frame.request.mode;
        success({ mode: permissionMode });
        emit({ type: "system", subtype: "status", status: null, permissionMode, session_id: session });
      }
      break;
    case "rename_session":
      if (typeof frame.request.title !== "string") failure("title must be a string");
      else success({ title: frame.request.title });
      break;
    case "interrupt":
      inFlightTurn = false;
      record({
        type: "user",
        uuid: uuid("interrupt"),
        parentUuid: null,
        interruptedByCancel: true,
        rowSource: "harness",
        message: {
          role: "user",
          content: [{ type: "text", text: "[Request interrupted by user]" }],
        },
      });
      success({ still_queued: [] });
      resultFrame("error_during_execution", true, "Request interrupted by user");
      break;
    default:
      failure(`Unsupported control request subtype: ${subtype}`);
  }
});
rl.on("close", () => process.exit(0));
