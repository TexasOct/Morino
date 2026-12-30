// Deterministic subprocess peer for the public App Server transport tests.
import { createInterface } from "node:readline";
import assert from "node:assert/strict";
import * as fs from "node:fs";
const requestedMode = process.argv[2] ?? "normal";
const startupWarning = requestedMode === "rich-startup-warning";
const mode = startupWarning ? "rich" : requestedMode;
const readOnly = mode.includes("read-only");
const send = value => process.stdout.write(JSON.stringify(value) + "\n");
const reply = (request, result) => send({ id: request.id, result });
let initialized = false, thread = false, turn, turnCount = 0, steerCount = 0, selectedModel="fixture-model",effort="medium",name=null;
let history = [], stateFile, effectiveSandbox, selectedStartPolicy = null;
const remember = (turnId, item) => { history.push({ turnId, item, completedAtMs: Date.now() }); fs.writeFileSync(stateFile, JSON.stringify({history,turnCount})); };
const loadHistory = () => {
  stateFile ??= process.cwd() + "/native-fixture-history.json";
  if (fs.existsSync(stateFile)) { const saved = JSON.parse(fs.readFileSync(stateFile, "utf8")); history = saved.history; turnCount = saved.turnCount; }
};
const read = createInterface({ input: process.stdin });
for await (const line of read) {
  const request = JSON.parse(line);
  assert.equal(request.jsonrpc, undefined);
  if (mode.startsWith("catalog-") || mode === "history-pages") fs.appendFileSync(`${process.cwd()}/catalog-requests.jsonl`, JSON.stringify(request) + "\n");
  if (mode.startsWith("settings-")) fs.appendFileSync(`${process.cwd()}/settings-requests.jsonl`, JSON.stringify(request) + "\n");
  if (request.method === "initialize") {
    assert.equal(request.params.clientInfo.name, "codex-tui");
    assert.equal(request.params.clientInfo.title, "Codex");
    assert.equal(typeof request.params.clientInfo.version, "string");
    assert.ok(request.params.clientInfo.version.length > 0);
    if (mode === "silent") continue;
    if (mode === "stderr-startup-exit") {
      fs.writeSync(2, "fixture initialization failure");
      process.exit(17);
    }
    reply(request, { userAgent: "fixture/0.165.0", codexHome: process.cwd(), platformFamily: "unix", platformOs: "fixture" });
  } else if (request.method === "initialized") {
    initialized = true;
  } else if (["thread/start", "thread/resume"].includes(request.method)) {
    assert.ok(initialized);
    if (startupWarning) {
      process.stderr.write("fixture startup warning\n");
      send({ method: "configWarning", params: { summary: "fixture startup warning" } });
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    if (readOnly) {
      assert.equal(request.params.sandbox, "read-only");
      assert.equal(request.params.approvalPolicy, "never");
      assert.equal(request.params.approvalsReviewer, "user");
    } else if (mode === "permission-option") {
      const policies = {
        "read-only": ["never", "readOnly"],
        "workspace-write": ["on-request", "workspaceWrite"],
        "danger-full-access": ["never", "dangerFullAccess"],
      };
      const policy = policies[request.params.sandbox];
      assert.ok(policy, `unexpected sandbox ${request.params.sandbox}`);
      assert.equal(request.params.approvalPolicy, policy[0]);
      assert.equal(request.params.approvalsReviewer, "user");
      selectedStartPolicy = { approvalPolicy: policy[0], sandbox: policy[1] };
    } else {
      assert.equal(request.params.sandbox, undefined);
      assert.equal(request.params.approvalPolicy, undefined);
      assert.equal(request.params.approvalsReviewer, undefined);
      assert.equal(request.params.config?.["sandbox_workspace_write.network_access"], undefined);
      assert.equal(request.params.config?.["sandbox_workspace_write.writable_roots"], undefined);
    }
    fs.appendFileSync("native-startup-requests.jsonl", JSON.stringify(request) + "\n");
    stateFile = request.params.cwd + "/native-fixture-history.json";
    if (request.method === "thread/start") { assert.equal(request.params.ephemeral, false); history = []; turnCount = 0; }
    else { assert.equal(request.params.threadId, "native-thread"); const saved = JSON.parse(fs.readFileSync(stateFile,"utf8")); history=saved.history; turnCount=saved.turnCount; }
    fs.writeFileSync(stateFile, JSON.stringify({history,turnCount}));
    thread = true;
    send({ method: "remoteControl/status/changed", params: { installationId: "fixture", serverName: "local", status: "disabled", environmentId: null } });
    send({ method: "thread/started", params: { thread: { id: "native-thread", cwd: request.params.cwd } } });
    const effective = { thread: { id: "native-thread", cwd: request.params.cwd, ephemeral: false, name }, cwd: request.params.cwd,
      model: selectedModel=(request.method === "thread/resume" && mode.startsWith("settings-") ? selectedModel : request.params.model??selectedModel), reasoningEffort:effort=(request.method === "thread/resume" && mode.startsWith("settings-") ? effort : request.params.config?.model_reasoning_effort??effort), modelProvider: "fixture", approvalPolicy: selectedStartPolicy ? selectedStartPolicy.approvalPolicy : readOnly ? "never" : "on-request", approvalsReviewer: "user",
      sandbox: { type: selectedStartPolicy ? selectedStartPolicy.sandbox : mode.startsWith("unsafe") ? "dangerFullAccess" : readOnly ? "readOnly" : "workspaceWrite", writableRoots: [], networkAccess: false } };
    // Effective authority is independent of the requested policy.
    if (fs.existsSync("effective-policy.json")) Object.assign(effective, JSON.parse(fs.readFileSync("effective-policy.json", "utf8")));
    effectiveSandbox = effective.sandbox;
    reply(request, effective);
    if (mode === "ignore-eof") { process.stdin.unref(); read.close(); setInterval(() => {}, 1000); break; }
  } else if (request.method === "thread/settings/update") {
    assert.equal(request.params.threadId, "native-thread");
    if (mode === "settings-refused") { send({ id: request.id, error: { code: -32600, message: "fixture selection refused" } }); continue; }
    const settingsMode = mode.replace(/-read-only$/, "");
    if (request.params.sandboxPolicy) {
      assert.equal(request.params.approvalsReviewer, "user");
      assert.equal(request.params.approvalPolicy, request.params.sandboxPolicy.type === "workspaceWrite" ? "on-request" : "never");
      if (settingsMode !== "settings-mismatch") effectiveSandbox = request.params.sandboxPolicy;
    }
    const same = !request.params.sandboxPolicy && (request.params.model === undefined || request.params.model === selectedModel) && (request.params.effort === undefined || request.params.effort === effort);
    if (settingsMode !== "settings-mismatch") { selectedModel = request.params.model ?? selectedModel; effort = request.params.effort ?? effort; }
    if (settingsMode === "settings-model-no-effort" && request.params.model !== undefined) effort = null;
    const params = { threadId: mode === "settings-foreign" ? "foreign" : "native-thread", threadSettings: {
      model: mode === "settings-model-drift" ? "unexpected-model" : selectedModel, effort: mode === "settings-null-effort" ? null : effort, modelProvider: mode === "settings-provider" ? "foreign" : "fixture",
      cwd: mode === "settings-cwd" ? "/" : process.cwd(), approvalPolicy: request.params.sandboxPolicy && settingsMode !== "settings-mismatch" ? request.params.approvalPolicy : settingsMode === "settings-policy-update" ? "untrusted" : readOnly ? "never" : "on-request", approvalsReviewer: settingsMode === "settings-policy-update" ? "auto_review" : "user",
      sandboxPolicy: ["settings-unsafe", "settings-policy-update"].includes(settingsMode) ? { type: "dangerFullAccess" } : structuredClone(effectiveSandbox),
      collaborationMode: { mode: "default", settings: { model: selectedModel, reasoning_effort: effort } }
    } };
    send({ method: "thread/goal/cleared", params: { threadId: "native-thread" } });
    if (mode === "settings-event-only") send({ method: "thread/settings/updated", params });
    else if ((settingsMode === "settings-event-first" && !same) || settingsMode === "settings-same-event-first") { send({ method: "thread/settings/updated", params }); reply(request, {}); }
    else {
      reply(request, {});
      if (mode !== "settings-no-evidence" && !same) send({ method: "thread/settings/updated", params });
    }
  } else if (request.method === "thread/list") {
    if (mode === "subagents" && request.params.ancestorThreadId) {
      reply(request, {
        data: [{
          id: "sub-thread-1",
          name: "Code reviewer",
          status: { type: "idle" },
          parentThreadId: "native-thread",
          source: { subAgent: { thread_spawn: { parent_thread_id: "native-thread", depth: 1 } } }
        }],
        nextCursor: null
      });
      continue;
    }
    if (fs.existsSync("refuse-native-discovery")) { send({ id: request.id, error: { code: -32600, message: "fixture discovery refused" } }); continue; }
    assert.equal(request.params.useStateDbOnly, true);
    loadHistory();
    reply(request, { data: fs.existsSync(stateFile) ? [{ id: "native-thread", cwd: process.cwd(), ephemeral: false, updatedAt: 1700000000, name, preview: "Fixture history" }] : [], nextCursor: null });
  } else if (request.method === "thread/read") {
    if (mode === "subagents" && request.params.includeTurns === true) {
      assert.equal(request.params.threadId, "sub-thread-1");
      reply(request, {
        thread: {
          id: "sub-thread-1",
          name: "Code reviewer",
          status: { type: "idle" },
          parentThreadId: "native-thread",
          turns: [{
            id: "sub-turn-1",
            status: "completed",
            items: [
              { id: "sub-u1", type: "userMessage", content: [{ type: "text", text: "Review diff" }] },
              { id: "sub-a1", type: "agentMessage", text: "No issues found" }
            ]
          }]
        }
      });
      continue;
    }
    loadHistory();
    assert.equal(request.params.threadId, "native-thread");
    assert.equal(request.params.includeTurns, false);
    reply(request, { thread: { id: "native-thread", updatedAt: 1700000000, path: stateFile, model: selectedModel, reasoningEffort: ["settings-read-mismatch", "settings-same-event-first"].includes(mode.replace(/-read-only$/, "")) ? "low" : effort, modelProvider: "fixture", cwd: process.cwd(), ephemeral: false } });
  } else if(request.method === "thread/name/set") {name=request.params.name;reply(request,{});
  } else if (request.method === "thread/turns/list") {
    loadHistory();
    reply(request, { data: Array.from({ length: turnCount }, (_, index) => ({ id: `turn-${index+1}`, status: mode === "active-resume" ? "inProgress" : "completed", items: [] })), nextCursor: null });
  } else if (request.method === "thread/items/list") {
    loadHistory();
    if (mode === "replay-resume") {
      for (const { turnId, item } of history) {
        send({ method: "turn/started", params: { threadId: "native-thread", turn: { id: turnId, status: "inProgress", items: [] } } });
        send({ method: "item/started", params: { threadId: "native-thread", turnId, item } });
        send({ method: "item/completed", params: { threadId: "native-thread", turnId, item } });
        send({ method: "turn/completed", params: { threadId: "native-thread", turn: { id: turnId, status: "completed", items: [] } } });
      }
    }
    if (mode === "history-pages") {
      assert.equal(request.params.sortDirection, "desc");
      const {limit, cursor = "0"} = request.params;
      assert.ok(Number.isInteger(limit) && limit > 0 && limit <= 100);
      const start = Number(cursor);
      const data = [...history].reverse().slice(start, start + limit);
      const end = start + data.length;
      reply(request, {data, nextCursor: end < history.length ? String(end) : null});
    } else {
      reply(request, { data: history, nextCursor: null });
    }
  } else if (request.method === "model/list") {
    reply(request, { data: ["fixture-model","fixture-other"].map(model=>({ id:model,model, displayName:model, isDefault:model==="fixture-model", defaultReasoningEffort:"medium",supportedReasoningEfforts:[{reasoningEffort:"medium",description:"Medium"},{reasoningEffort:"high",description:"High"}] })), nextCursor: null });
  } else if (request.method === "skills/list") {
    if (mode === "skills-unsupported") {
      send({ id: request.id, error: { code: -32601, message: "Method not found" } });
      continue;
    }
    const skills = [
      {
        name: "review-diff",
        description: "Full description for review-diff",
        shortDescription: "Review staged diff",
        interface: { shortDescription: "Review workspace diff" },
        path: `${process.cwd()}/skills/review-diff/SKILL.md`,
        scope: "repo",
        enabled: true,
      },
      {
        name: "disabled-skill",
        description: "Should not appear",
        path: `${process.cwd()}/skills/disabled/SKILL.md`,
        scope: "user",
        enabled: false,
      },
    ];
    if (fs.existsSync("extra-skill.json")) {
      skills.push(JSON.parse(fs.readFileSync("extra-skill.json", "utf8")));
    }
    reply(request, {
      data: [{ cwd: request.params?.cwds?.[0] ?? process.cwd(), skills, errors: [] }],
    });
  } else if (request.method === "turn/steer") {
    assert.ok(thread); assert.equal(request.params.threadId, "native-thread");
    assert.ok(turn); assert.equal(request.params.expectedTurnId, turn);
    const notify = (method, params) => send({ method, params: { threadId: "native-thread", ...params } });
    const user = { id: `steer-${++steerCount}`, type: "userMessage", content: request.params.input };
    remember(turn, user);
    notify("item/completed", { turnId: turn, item: user, completedAtMs: 2 });
    reply(request, { turnId: turn });
  } else if (request.method === "turn/start") {
    assert.ok(thread); assert.equal(request.params.threadId, "native-thread");
    if (mode === "malformed") { process.stdout.write("not-json\n"); continue; }
    if (mode === "pending") continue;
    turn = `turn-${++turnCount}`;
    if (mode === "old-turn-approval") {
      send({ method: "turn/started", params: { threadId: "native-thread", turn: { id: "older-turn", status: "inProgress", items: [] } } });
      send({ method: "turn/completed", params: { threadId: "native-thread", turn: { id: "older-turn", status: "completed", items: [] } } });
    }
    const notify = (method, params) => send({ method, params: { threadId: "native-thread", ...params } });
    notify("turn/started", { turn: { id: turn, status: "inProgress", items: [] } });
    if (mode === "reject-first" && turnCount === 1) {
      notify("item/completed", { turnId: turn, item: { id: "noise", type: "agentMessage", text: "not accepted" } });
      send({ id: request.id, error: { code: -32600, message: "first prompt refused" } });
      continue;
    }
    if (mode === "out-of-order-tools") {
      // These progress frames intentionally precede their item/started frames.
      notify("item/commandExecution/outputDelta", { turnId: turn, itemId: "early-shell", delta: "early command\n" });
      notify("item/commandExecution/outputDelta", { turnId: turn, itemId: "early-shell", delta: "early command 2\n" });
      notify("item/fileChange/outputDelta", { turnId: turn, itemId: "early-patch", delta: "early patch\n" });
      notify("item/mcpToolCall/progress", { turnId: turn, itemId: "early-mcp", message: "early MCP progress" });
      if (turnCount > 1) {
        notify("item/commandExecution/outputDelta", { turnId: "turn-1", itemId: "late-ghost", delta: "late prior turn output" });
      }
    }
    reply(request, { turn: { id: turn, status: "inProgress", items: [] } });
    if (mode === "stderr-exit") {
      await new Promise(resolve => process.stderr.write("old marker" + "界".repeat(4096) + "final marker", resolve));
      process.exit(23);
    }
    if (mode === "stderr-flood" && turnCount === 1) {
      const command = { id: "noisy", type: "commandExecution", command: "fixture-command", cwd: process.cwd(), status: "inProgress" };
      notify("item/started", { turnId: turn, item: command });
      const chunk = Buffer.alloc(1024 * 1024, "x");
      for (let i = 0; i < 10; i++) {
        await new Promise(resolve => process.stderr.write(chunk, resolve));
        notify("item/commandExecution/outputDelta", { turnId: turn, itemId: command.id, delta: "progress\n" });
      }
      process.stderr.write("ERROR codex_core::shell_snapshot: Shell snapshot validation failed\n");
      notify("item/completed", { turnId: turn, item: { ...command, status: "failed", aggregatedOutput: "command failed", exitCode: 1 } });
    }
    if (mode === "skills") {
      fs.writeFileSync("turn-input.json", JSON.stringify(request.params.input));
      if (fs.existsSync("emit-skills-changed")) {
        send({ method: "skills/changed", params: {} });
      }
    }
    const user = { id: "user", type: "userMessage", content: request.params.input };
    remember(turn,user); notify("item/completed", { turnId: turn, item: user, completedAtMs: 1 });
    if (mode === "out-of-order-tools") {
      const command = { id: "early-shell", type: "commandExecution", command: "fixture-early-command", cwd: process.cwd(), status: "inProgress" };
      notify("item/started", { turnId: turn, item: command });
      notify("item/commandExecution/outputDelta", { turnId: turn, itemId: "early-shell", delta: "live command\n" });
      const completedCommand = { ...command, status: "completed", aggregatedOutput: "early command\nearly command 2\nlive command\nterminal command\n", exitCode: 0 };
      remember(turn, completedCommand);
      notify("item/completed", { turnId: turn, item: completedCommand });

      const patch = { id: "early-patch", type: "fileChange", status: "inProgress", changes: [] };
      notify("item/started", { turnId: turn, item: patch });
      const completedPatch = { ...patch, status: "completed", changes: [{ path: "fixture", kind: { type: "update", move_path: null }, diff: "+terminal patch" }] };
      remember(turn, completedPatch);
      notify("item/completed", { turnId: turn, item: completedPatch });

      const mcp = { id: "early-mcp", type: "mcpToolCall", tool: "fixture", server: "local", status: "inProgress" };
      notify("item/started", { turnId: turn, item: mcp });
      notify("item/mcpToolCall/progress", { turnId: turn, itemId: "early-mcp", message: "live MCP progress" });
      const completedMcp = { ...mcp, status: "completed", result: { content: [{ type: "text", text: "MCP result" }] } };
      remember(turn, completedMcp);
      notify("item/completed", { turnId: turn, item: completedMcp });

      notify("item/started", { turnId: turn, item: { id: "answer", type: "agentMessage", text: "" }, startedAtMs: 2 });
      notify("item/agentMessage/delta", { turnId: turn, itemId: "answer", delta: "Codex ordered fixture reply" });
      const answer = { id: "answer", type: "agentMessage", text: "Codex ordered fixture reply" };
      remember(turn, answer);
      notify("item/completed", { turnId: turn, item: answer, completedAtMs: 3 });
      notify("turn/completed", { turn: { id: turn, status: "completed", items: [] } });
      // Late updates for both an unknown item and committed items must be
      // ignored without reopening or failing the settled turn.
      notify("item/commandExecution/outputDelta", { turnId: turn, itemId: "late-ghost", delta: "late after completed turn" });
      notify("item/commandExecution/outputDelta", { turnId: turn, itemId: "early-shell", delta: "late after committed item" });
      notify("item/mcpToolCall/progress", { turnId: turn, itemId: "early-mcp", message: "late committed MCP" });
      continue;
    }
    if (mode === "subagents") {
      const collab = {
        id: "collab-1",
        type: "collabAgentToolCall",
        tool: "spawn_agent",
        status: "inProgress",
        senderThreadId: "native-thread",
        receiverThreadIds: ["sub-thread-1"],
        prompt: "Review diff",
        agentsStates: { "sub-thread-1": { status: "running", message: "starting" } }
      };
      notify("item/started", { turnId: turn, item: collab });
      send({ method: "thread/started", params: { thread: { id: "sub-thread-1", name: "Code reviewer", parentThreadId: "native-thread", status: { type: "active", activeFlags: [] }, source: { subAgent: { thread_spawn: { parent_thread_id: "native-thread", depth: 1 } } } } } });
      send({ method: "item/agentMessage/delta", params: { threadId: "sub-thread-1", turnId: "sub-turn-1", itemId: "sub-a1", delta: "No issues found" } });
      send({ method: "thread/status/changed", params: { threadId: "sub-thread-1", status: { type: "idle" } } });
      notify("item/completed", { turnId: turn, item: { ...collab, status: "completed", agentsStates: { "sub-thread-1": { status: "completed", message: "No issues found" } } } });
      notify("item/completed", { turnId: turn, item: { id: "act-1", type: "subAgentActivity", agentThreadId: "sub-thread-1", agentPath: "/reviewer", kind: "completed" } });
    }
    if (mode === "rich") {
      const complete = item => { remember(turn,item); notify("item/completed", { turnId: turn, item }); };
      notify("item/started", { turnId: turn, item: { id: "reason", type: "reasoning", summary: [], content: [] } });
      notify("item/reasoning/summaryTextDelta", { turnId: turn, itemId: "reason", summaryIndex: 0, delta: "Inspect the fixture" });
      complete({ id: "reason", type: "reasoning", summary: ["Inspect the fixture"], content: [] });
      notify("item/started", { turnId: turn, item: { id: "shell", type: "commandExecution", command: "fixture-command", cwd: process.cwd(), status: "inProgress" } });
      notify("item/commandExecution/outputDelta", { turnId: turn, itemId: "shell", delta: "tool output" });
      complete({ id: "shell", type: "commandExecution", command: "fixture-command", cwd: process.cwd(), status: "completed", aggregatedOutput: "tool output", exitCode: 0 });
      notify("item/started", { turnId: turn, item: { id: "plan", type: "plan", text: "" } });
      notify("item/plan/delta", { turnId: turn, itemId: "plan", delta: "Fixture plan" });
      complete({ id: "plan", type: "plan", text: "Fixture plan" });
      notify("turn/plan/updated", { turnId: turn, explanation: "Fixture plan state", plan: [
        { step: "Inspect", status: "completed" }, { step: "Verify", status: "in_progress" }
      ] });
      notify("item/started", { turnId: turn, item: { id: "compact", type: "contextCompaction" } });
      complete({ id: "compact", type: "contextCompaction" });
    }
    if (mode === "hooks") {
      for (const eventName of ["preToolUse", "postToolUse", "userPromptSubmit", "stop"]) {
        const run = { id: `${eventName}:fixture`, eventName, handlerType: "command", executionMode: "sync",
          scope: "turn", sourcePath: "/fixture/hooks.json", source: "user", displayOrder: 0, status: "running",
          statusMessage: null, startedAt: 100, completedAt: null, durationMs: null, entries: [] };
        notify("hook/started", { turnId: turn, run });
        notify("hook/completed", { turnId: turn, run: { ...run, status: "failed", completedAt: 110, durationMs: 10001,
          entries: [{ kind: "error", text: "hook timed out after 10s" }] } });
        notify("hook/started", { turnId: turn, run: { ...run, status: "future", handlerType: "future" } });
        notify("hook/completed", { turnId: turn, run: { ...run, status: "completed" } });
      }
      const command = { id: "shell", type: "commandExecution", command: "fixture-command", cwd: process.cwd(), status: "inProgress" };
      notify("item/started", { turnId: turn, item: command });
      const completed = { ...command, status: "completed", aggregatedOutput: "tool still ran", exitCode: 0 };
      remember(turn, completed); notify("item/completed", { turnId: turn, item: completed });
    }
    if (mode.startsWith("terminal-")) {
      const command = { id: "background", type: "commandExecution", command: "original invocation", cwd: process.cwd(),
        source: "unifiedExecStartup", processId: "42", status: "inProgress" };
      if (turnCount === 1) notify("item/started", { turnId: turn, item: command });
      else {
        notify("item/commandExecution/terminalInteraction", { turnId: turn, itemId: command.id, processId: "42", stdin: "yes\n" });
        notify("item/commandExecution/outputDelta", { turnId: "turn-1", itemId: command.id, delta: "late output" });
        const completed = { ...command, status: mode.slice("terminal-".length), exitCode: mode === "terminal-failed" ? 1 : 0,
          durationMs: 12, aggregatedOutput: "final output" };
        remember("turn-1", completed);
        notify("item/completed", { turnId: "turn-1", item: completed });
        notify("item/commandExecution/terminalInteraction", { turnId: turn, itemId: command.id, processId: "42", stdin: "" });
      }
    }
    if (mode === "file-output") {
      const started = { id: "patch", type: "fileChange", status: "inProgress", changes: [] };
      notify("item/started", { turnId: turn, item: started });
      notify("item/fileChange/outputDelta", { turnId: turn, itemId: "patch", delta: "first\n" });
      notify("item/fileChange/outputDelta", { turnId: turn, itemId: "patch", delta: "second\n" });
      notify("item/fileChange/patchUpdated", { turnId: turn, itemId: "patch", changes: [{ path: "fixture", diff: "+stale" }] });
      const completed = { ...started, status: "completed", changes: [{ path: "fixture", kind: { type: "update", move_path: null }, diff: "+terminal" }] };
      remember(turn, completed);
      notify("item/completed", { turnId: turn, item: completed });
    }
    const usage = () => notify("thread/tokenUsage/updated", { turnId: turn, tokenUsage: {
      last: { inputTokens: 20, cachedInputTokens: 5, outputTokens: 8, reasoningOutputTokens: 3, totalTokens: 28 },
      total: { inputTokens: 20*turnCount, cachedInputTokens: 5*turnCount, outputTokens: 8*turnCount, reasoningOutputTokens: 3*turnCount, totalTokens: 28*turnCount },
      modelContextWindow: 1000
    } });
    notify("item/started", { turnId: turn, item: { id: "answer", type: "agentMessage", text: "" }, startedAtMs: 2 });
    notify("item/agentMessage/delta", { turnId: turn, itemId: "answer", delta: "Codex fixture reply" });
    if (mode === "concurrent-approval") {
      send({ id: 101, method: "item/commandExecution/requestApproval", params: { threadId: "native-thread", turnId: turn, itemId: "cmd-1", command: "echo first", startedAtMs: 1 } });
      send({ id: 102, method: "item/commandExecution/requestApproval", params: { threadId: "native-thread", turnId: turn, itemId: "cmd-2", command: "echo second", startedAtMs: 2 } });
      continue;
    }
    if (mode.endsWith("approval")) {
      const id = mode.includes("string") ? "99" : 99;
      if (mode.startsWith("permissions-")) {
        send({ id, method: "item/permissions/requestApproval", params: { threadId: "native-thread", turnId: turn, itemId: "perm", cwd: process.cwd(), reason: "Need network access", permissions: { network: { enabled: true } }, startedAtMs: 1 } });
      } else {
        send({ id, method: "item/commandExecution/requestApproval", params: { threadId: "native-thread", turnId: turn, itemId: "command", command: "echo fixture", startedAtMs: 1 } });
      }
      if (mode.startsWith("resolved-")) {
        // Neither a different native ID type nor a foreign thread owns this dialog.
        send({ method: "serverRequest/resolved", params: { threadId: "other-thread", requestId: id } });
        notify("serverRequest/resolved", { requestId: typeof id === "string" ? 99 : "99" });
        const deadline = Date.now() + 10000;
        while (!fs.existsSync("resolve-approval")) {
          assert.ok(Date.now() < deadline, "test must release pending approval");
          await new Promise(resolve => setTimeout(resolve, 5));
        }
        notify("serverRequest/resolved", { requestId: id });
        notify("serverRequest/resolved", { requestId: id });
        // Keep the turn active: resolving a request is not turn settlement.
      }
      if (mode === "old-turn-approval") {
        notify("turn/completed", { turn: { id: "older-turn", status: "completed", items: [] } });
        notify("item/started", { turnId: turn, item: { id: "after-old-completion", type: "commandExecution", command: "fixture-command", cwd: process.cwd(), status: "inProgress" } });
      }
      continue;
    }
    if (["active", "active-held", "active-refused"].includes(mode)) continue;
    if (mode === "rich") usage();
    if (mode.startsWith("follow-up") && turnCount === 1) {
      // Keep serving model/list while the first turn remains active.
      const first = turn;
      const deadline = Date.now() + 15000;
      const timer = setInterval(() => {
        assert.ok(Date.now() < deadline, "Backend must release the first turn");
        if (!fs.existsSync("continue-turn-1")) return;
        clearInterval(timer);
        assert.equal(turn, first);
        const status = mode === "follow-up-failed" ? "failed" : "completed";
        notify("turn/completed", { turn: { id: first, status, items: [] } });
      }, 10);
      continue;
    }
    if (mode === "rich" && turnCount === 1) {
      const deadline = Date.now() + 10000;
      while (!fs.existsSync(`${process.cwd()}/continue-turn-1`)) {
        assert.ok(Date.now() < deadline, "Backend must inspect live projection before releasing fixture");
        await new Promise(resolve => setTimeout(resolve, 5));
      }
    }
    const answer={ id: "answer", type: "agentMessage", text: "Codex fixture reply" };
    remember(turn,answer); notify("item/completed", { turnId: turn, item: answer, completedAtMs: 3 });
    if (mode === "rich") usage();
    notify("turn/completed", { turn: { id: turn, status: "completed", items: [] } });
    if (mode === "exit") { process.stdout.write("", () => process.exit(0)); break; }
  } else if (request.method === "turn/interrupt") {
    assert.equal(request.params.threadId, "native-thread");
    assert.equal(request.params.turnId, turn);
    fs.appendFileSync("native-interrupt-requests.jsonl", JSON.stringify(request) + "\n");
    if (mode === "active-held") {
      const deadline = Date.now() + 10000;
      while (!fs.existsSync("ack-interrupt")) {
        assert.ok(Date.now() < deadline, "Backend must release the interrupt acknowledgement");
        await new Promise(resolve => setTimeout(resolve, 5));
      }
    }
    if (mode === "active-refused") {
      send({ id: request.id, error: { code: -32600, message: "fixture interruption refused" } });
      continue;
    }
    reply(request, {});
    send({ method: "turn/completed", params: { threadId: "native-thread", turn: { id: turn, status: "interrupted", items: [] } } });
  } else if (request.id === 101 || request.id === 102) {
    const file = "concurrent-replies.json";
    const replies = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : {};
    replies[String(request.id)] = request.result;
    fs.writeFileSync(file, JSON.stringify(replies));
    if (replies["101"] && replies["102"]) {
      send({ method: "turn/completed", params: { threadId: "native-thread", turn: { id: turn, status: "completed", items: [] } } });
    }
  } else if (request.id === 99 || request.id === "99") {
    assert.ok(!mode.startsWith("resolved-"), "resolved approval must not receive a reply");
    if (mode.startsWith("permissions-")) {
      fs.writeFileSync("permissions-reply.json", JSON.stringify(request.result));
      send({ method: "turn/completed", params: { threadId: "native-thread", turn: { id: turn, status: "completed", items: [] } } });
    } else {
      assert.deepEqual(request.result, { decision: mode.includes("read-only") ? "cancel" : "decline" });
      fs.writeFileSync("approval-cancelled", "yes");
      send({ method: "turn/completed", params: { threadId: "native-thread", turn: { id: turn, status: "interrupted", items: [] } } });
    }
  } else throw new Error("Unexpected fixture request");
}
