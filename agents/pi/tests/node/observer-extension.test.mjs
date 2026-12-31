import test from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { pathToFileURL } from "node:url";
import { createConnection } from "node:net";
import { EventEmitter, once } from "node:events";
import { latestWriter } from "../../assets/observer-child.mjs";
import parentObserver from "../../assets/observer-parent.mjs";
import bridge from "../../assets/subagents_bridge.mjs";
import registerChildren from "../../assets/subagents-registration.mjs";

const wait = async predicate => {
  const until = Date.now() + 3000;
  while (!predicate()) { assert.ok(Date.now() < until, "observer did not settle"); await new Promise(resolve => setTimeout(resolve, 5)); }
};
function api(sessionId, tools = []) {
  const handlers = new Map(), commands = new Map(), widgets = [], listeners = new Map();
  const pi = { on(name, handler) { const list = handlers.get(name) ?? []; list.push(handler); handlers.set(name, list); },
    registerCommand(name, command) { commands.set(name, command); }, getAllTools: () => tools,
    getThinkingLevel: () => thinking,
    events: { on(name, handler) { const set = listeners.get(name) ?? new Set(); set.add(handler); listeners.set(name, set); return () => { set.delete(handler); if (!set.size) listeners.delete(name); }; },
      emit(name, value) { for (const handler of listeners.get(name) ?? []) handler(value); } } };
  let entries = [], sessionName, thinking, usage;
  const ctx = { mode: "rpc", getContextUsage: () => usage, sessionManager: { getSessionId: () => sessionId,
    getSessionName: () => sessionName,
    getBranch: () => entries, getLeafId: () => entries.at(-1)?.id ?? null },
    ui: { setWidget: (key, lines) => widgets.push({ key, lines }), notify() {} } };
  return { pi, ctx, commands, widgets, listeners, setEntries(value) { entries = value; },
    setSessionName(value) { sessionName = value; },
    setRuntime(model, level, context) { ctx.model = model; thinking = level; usage = context; },
    async emit(name, event = {}) { for (const handler of handlers.get(name) ?? []) await handler(event, ctx); } };
}
function producer(temp) {
  const root = join(temp, "node_modules/pi-subagents"); fs.mkdirSync(root, { recursive: true });
  fs.writeFileSync(join(root, "package.json"), JSON.stringify({ name: "pi-subagents", type: "module", exports: { "./required-child-extensions": "./public.mjs" } }));
  fs.writeFileSync(join(root, "public.mjs"), `export function registerRequiredChildExtensions(input) {
    globalThis[Symbol.for("morino.test.required")] = input;
    return { dispose() { delete globalThis[Symbol.for("morino.test.required")]; } };
  }`);
  fs.writeFileSync(join(root, "extension.mjs"), "export default () => {};\n");
  return [{ name: "subagent", sourceInfo: { path: join(root, "extension.mjs") } }];
}

test("public registration loads independent child extension; exact public commit IDs and disconnect survive bridge", async () => {
  const temp = fs.mkdtempSync(join(tmpdir(), "morino-observer-test-"));
  const parent = api("owner", producer(temp)), observer = parentObserver(parent.pi, registerChildren);
  bridge(parent.pi, observer);
  const required = Symbol.for("morino.test.required");
  const pending = parent.pi.events.on("subagents:rpc:v1:request", request => {
    parent.pi.events.emit(`subagents:rpc:v1:reply:${request.requestId}`, { version: 1, requestId: request.requestId, method: request.method,
      success: true, data: request.method === "ping" ? { capabilities: {} } : {} });
  });
  const child = api("child");
  try {
    await parent.emit("session_start");
    const registration = globalThis[required];
    assert.equal(registration.sessionId, "owner");
    assert.equal(registration.requireForAllRunners, undefined, "monitoring never rejects external runners");
    const path = registration.extensions[0].path;
    assert.ok(!path.startsWith(temp), "required module survives parent lease cleanup");
    (await import(pathToFileURL(path).href)).default(child.pi);
    await child.emit("session_start"); await child.emit("agent_start");
    const message = { role: "assistant", content: [{ type: "text", text: "same content" }] };
    await child.emit("message_start", { message });
    await child.emit("message_update", { message });
    await wait(() => observer.snapshot().roots.length === 1);
    const node = observer.snapshot().roots[0];
    assert.equal(node.identity.providerId, "pi-session-observer");
    assert.equal(node.identity.runId, "child");
    assert.equal(node.execution, undefined, "do not guess foreground vs detached");
    const target = { ...node.identity, epoch: observer.snapshot().epoch };
    assert.equal(observer.inspect({ requestId: "one", target }).stream.messages[0].canonicalId, undefined);
    child.setEntries([{ type: "message", id: "actual-entry", parentId: null, message }]);
    await child.emit("turn_end", { message, messageEntryId: "actual-entry", toolResults: [], toolResultEntryIds: [] });
    await child.emit("agent_settled");
    await wait(() => observer.inspect({ requestId: "one", target }).stream.messages[0]?.canonicalId === "actual-entry");
    const detail = observer.inspect({ requestId: "one", target });
    assert.equal(detail.history.leafId, "actual-entry");
    assert.equal(detail.history.sessionFile, undefined, "socket evidence grants no filesystem read authority");
    assert.equal(detail.history.executionLeafId, undefined, "settled is not a plugin attempt boundary");
    assert.equal(detail.status, "complete", "settled after assistant reply marks completion");
    // The SDK can compact missing tool-result receipts; never associate by position.
    const first = { role: "toolResult", toolCallId: "first", toolName: "read", content: [] };
    const second = { role: "toolResult", toolCallId: "second", toolName: "read", content: [] };
    child.setEntries([{ type: "message", id: "second-id", parentId: null, message: second }]);
    await child.emit("turn_end", { message, toolResults: [first, second], toolResultEntryIds: ["second-id"] });
    await child.emit("agent_settled");
    await wait(() => observer.inspect({ requestId: "one", target }).stream.messages.some(m => m.canonicalId === "second-id"));
    assert.equal(observer.inspect({ requestId: "one", target }).stream.messages.find(m => m.canonicalId === "second-id").toolCallId, "second");
    await child.emit("tool_execution_update", { type: "tool_execution_update", toolCallId: "second", toolName: "read", partialResult: { content: [] } });
    await child.emit("agent_settled");
    assert.equal(observer.inspect({ requestId: "one", target }).stream.messages.find(m => m.toolCallId === "second").canonicalId, "second-id", "late progress cannot replace a canonical result");
    await child.emit("message_update", { message: { ...message, content: "x".repeat(140 * 1024) } });
    await child.emit("agent_settled");
    await wait(() => observer.inspect({ requestId: "one", target }).stream.contentLoss?.unidentified);
    await child.emit("message_update", { message }); await child.emit("agent_settled");
    await wait(() => !observer.inspect({ requestId: "one", target }).stream.contentLoss);
    // Small entries still obey the protocol's count cap. Live assistant updates
    // retain recency even after a large number of tool slots appeared.
    child.setEntries(Array.from({ length: 240 }, (_, index) => ({ type: "message", id: `entry-${index}`,
      parentId: index ? `entry-${index - 1}` : null, message })));
    for (let index = 0; index < 40; index++) await child.emit("tool_execution_update", {
      type: "tool_execution_update", toolCallId: `tool-${index}`, toolName: "read", partialResult: { content: [] },
    });
    const latest = { ...message, content: [{ type: "text", text: "latest assistant".repeat(6000) }] };
    await child.emit("message_update", { message: latest }); await child.emit("agent_settled");
    await wait(() => observer.inspect({ requestId: "one", target }).history.entries.length === 200);
    const bounded = observer.inspect({ requestId: "one", target });
    assert.equal(bounded.history.truncated.earlier, true);
    assert.ok(bounded.stream.messages.some(m => m.text === latest.content[0].text));
    assert.throws(() => observer.inspect({ requestId: "foreign", target: { ...target, epoch: "old" } }));
    await wait(() => parent.widgets.some(w => w.key === "morino-subagents" && w.lines?.[0].includes("pi-session-observer")));
    const encoded = Buffer.from(JSON.stringify({ requestId: "inspect", target })).toString("base64url");
    await parent.commands.get("morino-subagents-inspect").handler(encoded, parent.ctx);
    assert.ok(parent.widgets.some(w => w.key === "morino-subagents-inspect" && w.lines?.[0].includes("latest assistant")));
    const wired = JSON.parse(parent.widgets.find(w => w.key === "morino-subagents-inspect").lines[0].slice("MORINO_SUBAGENTS_INSPECT_JSON:".length));
    assert.equal(wired.producer, "capture", "a captured reply names its producer");
    await child.emit("session_shutdown");
    await wait(() => observer.snapshot().roots[0].freshness === "disconnected");
    assert.equal(observer.snapshot().roots[0].state, "complete");
    await assert.rejects(parent.commands.get("morino-subagents-steer").handler("", parent.ctx));
  } finally {
    await child.emit("session_shutdown"); await parent.emit("session_shutdown"); pending();
    fs.rmSync(temp, { recursive: true, force: true });
  }
  assert.equal(globalThis[required], undefined); assert.equal(parent.listeners.size, 0);
});

test("running child exposes its own prompt, distinct label and current tool before the first turn ends", async () => {
  const temp = fs.mkdtempSync(join(tmpdir(), "morino-observer-early-"));
  const parent = api("owner", producer(temp)), observer = parentObserver(parent.pi, registerChildren);
  const child = api("early-child");
  try {
    await parent.emit("session_start");
    const path = globalThis[Symbol.for("morino.test.required")].extensions[0].path;
    (await import(pathToFileURL(path).href)).default(child.pi);
    await child.emit("session_start");
    await wait(() => observer.snapshot().roots.length === 1);
    const target = { ...observer.snapshot().roots[0].identity, epoch: observer.snapshot().epoch };
    await child.emit("agent_start");
    const user = { role: "user", content: [{ type: "text", text: "Check the subagent monitor\nKeep the result concise" }] };
    await child.emit("message_start", { message: user });
    await child.emit("message_end", { message: user });
    // Real SDK commits the user after message_end handlers return. No assistant
    // turn has finished yet; assistant start can read the committed branch.
    child.setEntries([{ type: "message", id: "prompt-id", parentId: null, message: user }]);
    const assistant = { role: "assistant", content: [{ type: "text", text: "Reading the monitor" }] };
    await child.emit("message_start", { message: assistant });
    await child.emit("message_update", { message: assistant });
    await wait(() => observer.snapshot().roots[0].state === "running");
    const detail = observer.inspect({ requestId: "early", target });
    assert.equal(detail.history.entries[0]?.id, "prompt-id", "running conversation must not stay empty until turn_end");
    assert.equal(observer.snapshot().roots[0].label, "Check the subagent monitor");
    assert.equal(detail.label, "Check the subagent monitor");
    assert.equal(detail.history.sessionFile, undefined);
    child.setSessionName("Review monitor lifecycle");
    // Assistant persistence precedes its tool executions, but turn_end has not
    // supplied its canonical receipt yet. Publishing both would duplicate it.
    child.setEntries([...detail.history.entries, { type: "message", id: "assistant-id",
      parentId: "prompt-id", message: assistant }]);
    await child.emit("tool_execution_start", { toolCallId: "read-1", toolName: "read" });
    await wait(() => observer.snapshot().roots[0].activity.currentTool === "read");
    assert.equal(observer.snapshot().roots[0].label, "Review monitor lifecycle");
    const pending = observer.inspect({ requestId: "tool", target });
    assert.equal(pending.history.entries.some(entry => entry.id === "assistant-id"), false,
      "unreceipted live assistant must not also appear in canonical history");
    await child.emit("tool_execution_end", { toolCallId: "read-1", toolName: "read" });
    await wait(() => !observer.snapshot().roots[0].activity.currentTool);
  } finally {
    await child.emit("session_shutdown"); await parent.emit("session_shutdown");
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test("child runtime metadata survives capture and bridge before history, updates and preserves unknown context", async () => {
  const temp = fs.mkdtempSync(join(tmpdir(), "morino-observer-metadata-"));
  const parent = api("owner", producer(temp)), observer = parentObserver(parent.pi, registerChildren);
  bridge(parent.pi, observer);
  const child = api("metadata-child");
  const expected = { model: "child-model", provider: "child-provider", thinking: "high", contextTokens: 1234, contextWindow: 200000 };
  parent.setRuntime({ id: "parent-model", provider: "parent-provider" }, "off", { tokens: 999, contextWindow: 10000 });
  child.setRuntime({ id: expected.model, provider: expected.provider }, expected.thinking, { tokens: expected.contextTokens, contextWindow: expected.contextWindow });
  try {
    await parent.emit("session_start");
    const path = globalThis[Symbol.for("morino.test.required")].extensions[0].path;
    (await import(pathToFileURL(path).href)).default(child.pi);
    await child.emit("session_start"); await child.emit("agent_start");
    await wait(() => observer.snapshot().roots.length === 1);
    const target = { ...observer.snapshot().roots[0].identity, epoch: observer.snapshot().epoch };
    const detail = observer.inspect({ requestId: "metadata", target });
    assert.deepEqual(detail.history.entries, []);
    assert.deepEqual(detail.stream.metadata, expected, "runtime metadata must arrive without a committed assistant message");
    child.setRuntime({ id: "changed-model", provider: "changed-provider" }, "low", { tokens: null, contextWindow: 64000 });
    await child.emit("model_select");
    await wait(() => observer.inspect({ requestId: "metadata", target }).stream.metadata?.model === "changed-model");
    const changed = { model: "changed-model", provider: "changed-provider", thinking: "low", contextTokens: null, contextWindow: 64000 };
    assert.deepEqual(observer.inspect({ requestId: "metadata", target }).stream.metadata, changed);
    const encoded = Buffer.from(JSON.stringify({ requestId: "metadata", target })).toString("base64url");
    await parent.commands.get("morino-subagents-inspect").handler(encoded, parent.ctx);
    const wire = JSON.parse(parent.widgets.find(w => w.key === "morino-subagents-inspect").lines[0].slice("MORINO_SUBAGENTS_INSPECT_JSON:".length));
    assert.deepEqual(wire.stream.metadata, changed);
    await child.emit("session_shutdown");
    await wait(() => observer.snapshot().roots[0].freshness === "disconnected");
    assert.deepEqual(observer.inspect({ requestId: "metadata", target }).stream.metadata, changed);
  } finally {
    await child.emit("session_shutdown"); await parent.emit("session_shutdown");
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test("missing plugin integration remains partial and does not veto execution or claim complete coverage", async () => {
  const parent = api("owner"), observer = parentObserver(parent.pi);
  try {
    await parent.emit("session_start");
    const snapshot = observer.snapshot();
    assert.equal(snapshot.coverage.complete, false);
    assert.ok(snapshot.coverage.limitations.some(value => value.includes("unavailable")));
    assert.deepEqual(snapshot.roots, []);
  } finally { await parent.emit("session_shutdown"); }
});

test("native public notifications refresh bounded stock status without source patches or idle polling", async () => {
  const parent = api("owner"); bridge(parent.pi);
  let statuses = 0;
  const off = parent.pi.events.on("subagents:rpc:v1:request", request => {
    if (request.method === "status") { statuses++; assert.equal(request.params, undefined); }
    parent.pi.events.emit(`subagents:rpc:v1:reply:${request.requestId}`, { version: 1, requestId: request.requestId, method: request.method, success: true,
      data: request.method === "ping" ? { capabilities: { asyncStatusSnapshot: { version: 1 } }, events: { jobsChanged: "public:changed" } }
        : { asyncSnapshot: { kind: "pi-subagents.async-status-snapshot", version: 1, runs: [], omitted: { runs: 4, children: 0, byteLimitExceeded: false } } } });
  });
  try {
    await parent.emit("session_start"); await wait(() => statuses === 1);
    parent.pi.events.emit("public:changed", { version: 1 }); await wait(() => statuses === 2);
    await new Promise(resolve => setTimeout(resolve, 180)); assert.equal(statuses, 2);
  } finally { await parent.emit("session_shutdown"); off(); }
  assert.equal(parent.listeners.size, 0);
});

// Exercise the same bounded writer used by each real child connection.
test("latest writer preserves the final snapshot through backpressure and graceful close", async () => {
  const connection = new EventEmitter();
  const writes = [];
  Object.assign(connection, { writable: true, destroyed: false,
    write(source) { writes.push(source); return false; },
    end() { this.ended = true; this.emit("close"); },
    destroy() { this.destroyed = true; this.emit("close"); },
  });
  const writer = latestWriter(connection);
  writer.push("first"); writer.push("superseded"); writer.push("final"); const closing = writer.close();
  assert.equal(writer.close(), closing, "shutdown is idempotent");
  assert.deepEqual(writes, ["first"]);
  assert.equal(connection.ended, undefined);
  connection.emit("drain");
  assert.deepEqual(writes, ["first", "final"]);
  assert.equal(connection.ended, true);
  await closing;
});

test("socket frames are bounded individually, authenticated and tied to one capture connection", async () => {
  const temp = fs.mkdtempSync(join(tmpdir(), "morino-observer-frames-"));
  const parent = api("owner", producer(temp)), observer = parentObserver(parent.pi, registerChildren);
  let socket;
  try {
    await parent.emit("session_start");
    const source = fs.readFileSync(globalThis[Symbol.for("morino.test.required")].extensions[0].path, "utf8");
    const grant = JSON.parse(source.match(/observe\(pi, (.+)\);/)[1]);
    socket = createConnection(grant.endpoint); socket.on("error", () => {}); await once(socket, "connect");
    const frame = { version: 1, token: grant.token, owner: grant.owner, capture: "capture", sessionId: "child",
      sequence: 1, state: "running", messages: [], history: { version: 1, sessionId: "child", entries: [], leafId: null,
        truncated: { earlier: false, oversizedRecords: 0, malformedRecords: 0, partialRecords: 0 } },
      padding: "x".repeat(300 * 1024) };
    socket.write(JSON.stringify(frame) + "\n" + JSON.stringify({ ...frame, sequence: 2 }) + "\n");
    await wait(() => observer.snapshot().roots.length === 1);
    const node = observer.snapshot().roots[0], target = { ...node.identity, epoch: observer.snapshot().epoch };
    await wait(() => observer.inspect({ requestId: "frame", target }).stream.sequence === 2);
    assert.equal(observer.snapshot().roots[0].freshness, "live");
    socket.write(JSON.stringify({ ...frame, sequence: 3, token: "foreign" }) + "\n");
    await wait(() => observer.snapshot().roots[0].freshness === "disconnected");
    assert.equal(observer.inspect({ requestId: "frame", target }).stream.sequence, 2);
    assert.equal(observer.snapshot().roots[0].state, "running", "disconnect is not execution completion");
    for (const metadata of [{ model: "x".repeat(257) }, { contextTokens: 2 ** 53 }, []]) {
      const invalid = createConnection(grant.endpoint);
      invalid.on("error", () => {});
      try {
        await once(invalid, "connect");
        invalid.write(JSON.stringify({ ...frame, capture: "invalid-metadata", metadata }) + "\n");
        await wait(() => invalid.destroyed);
        assert.equal(observer.snapshot().roots.length, 1, "invalid metadata never enters the retained capture tree");
      } finally { invalid.destroy(); }
    }
  } finally { socket?.destroy(); await parent.emit("session_shutdown"); fs.rmSync(temp, { recursive: true, force: true }); }
});

test("agent_end, terminal stopReasons, machine session names, and runtime metrics align with Morino states", async () => {
  const temp = fs.mkdtempSync(join(tmpdir(), "morino-observer-align-"));
  const parent = api("owner", producer(temp)), observer = parentObserver(parent.pi, registerChildren);
  const child = api("align-child");
  try {
    await parent.emit("session_start");
    const path = globalThis[Symbol.for("morino.test.required")].extensions[0].path;
    (await import(pathToFileURL(path).href)).default(child.pi);
    child.setSessionName("subagent-scout-20a0be80-0fdf-4a8b-9f12-34567890abcd");
    await child.emit("session_start");
    await wait(() => observer.snapshot().roots.length === 1);
    assert.equal(observer.snapshot().roots[0].state, "queued");
    assert.equal(observer.snapshot().roots[0].label, "scout");
    assert.equal(typeof observer.snapshot().roots[0].startedAt, "number");

    await child.emit("agent_start");
    const user = { role: "user", content: [{ type: "text", text: "<task>\n# Audit state machine\nDetails follow." }] };
    await child.emit("message_start", { message: user });
    child.setEntries([{ type: "message", id: "u1", parentId: null, message: user }]);
    await child.emit("tool_execution_start", { toolCallId: "t1", toolName: "read" });
    await child.emit("tool_execution_end", { toolCallId: "t1", toolName: "read" });
    const assistant = { role: "assistant", content: [{ type: "text", text: "Done." }], stopReason: "stop" };
    await child.emit("message_start", { message: assistant });
    child.setEntries([
      { type: "message", id: "u1", parentId: null, message: user },
      { type: "message", id: "a1", parentId: "u1", message: assistant },
    ]);
    await child.emit("turn_end", { message: assistant, messageEntryId: "a1", toolResults: [], toolResultEntryIds: [] });
    await child.emit("agent_end", { willRetry: true, messages: [assistant] });
    await wait(() => observer.snapshot().roots[0].state === "running");
    assert.equal(observer.snapshot().roots[0].label, "scout: Audit state machine");
    assert.equal(observer.snapshot().roots[0].activity.turnCount, 1);
    assert.equal(observer.snapshot().roots[0].activity.toolCount, 1);

    await child.emit("agent_end", { willRetry: false, messages: [assistant] });
    await wait(() => observer.snapshot().roots[0].state === "complete");
    assert.equal(typeof observer.snapshot().roots[0].endedAt, "number");
    assert.equal(observer.snapshot().roots[0].activity.currentTool, undefined);

    const errAssistant = { role: "assistant", content: [], stopReason: "error", errorMessage: "boom" };
    await child.emit("agent_start");
    await child.emit("agent_end", { willRetry: false, messages: [errAssistant] });
    await wait(() => observer.snapshot().roots[0].state === "failed");

    const abortedAssistant = { role: "assistant", content: [], stopReason: "aborted" };
    await child.emit("agent_start");
    await child.emit("agent_end", { willRetry: false, messages: [abortedAssistant] });
    await wait(() => observer.snapshot().roots[0].state === "stopped");

    // Shutdown while running without a terminal assistant message marks stopped.
    await child.emit("agent_start");
    child.setEntries([{ type: "message", id: "u1", parentId: null, message: user }]);
    await wait(() => observer.snapshot().roots[0].state === "running");
    await child.emit("session_shutdown");
    await wait(() => observer.snapshot().roots[0].freshness === "disconnected");
    assert.equal(observer.snapshot().roots[0].state, "stopped");
  } finally {
    await child.emit("session_shutdown"); await parent.emit("session_shutdown");
    fs.rmSync(temp, { recursive: true, force: true });
  }
});

test("single morino-subagents-inspect subscribes to live pushes, ignores sibling changes, and uninspect stops pushes", async () => {
  const temp = fs.mkdtempSync(join(tmpdir(), "morino-observer-push-"));
  const parent = api("owner", producer(temp)), observer = parentObserver(parent.pi, registerChildren);
  bridge(parent.pi, observer);
  const pending = parent.pi.events.on("subagents:rpc:v1:request", request => {
    parent.pi.events.emit(`subagents:rpc:v1:reply:${request.requestId}`, {
      version: 1,
      requestId: request.requestId,
      method: request.method,
      success: true,
      data: request.method === "ping" ? { capabilities: {} } : {},
    });
  });
  const childA = api("child-a");
  const childB = api("child-b");
  const detailPushes = () =>
    parent.widgets
      .filter((entry) => entry.key === "morino-subagents-inspect" && Array.isArray(entry.lines))
      .map((entry) => JSON.parse(entry.lines[0].slice("MORINO_SUBAGENTS_INSPECT_JSON:".length)));
  try {
    await parent.emit("session_start");
    const path = globalThis[Symbol.for("morino.test.required")].extensions[0].path;
    const childExt = (await import(pathToFileURL(path).href)).default;
    childExt(childA.pi);
    childExt(childB.pi);
    await childA.emit("session_start");
    await childB.emit("session_start");
    await wait(() => observer.snapshot().roots.length === 2);

    const snap = observer.snapshot();
    const nodeA = snap.roots.find((root) => root.identity.sessionId === "child-a" || root.label.includes("child-a")) ?? snap.roots[0];
    const targetA = { ...nodeA.identity, epoch: snap.epoch };
    const req = { requestId: "sub-push-1", target: targetA, limit: 100 };
    const encoded = Buffer.from(JSON.stringify(req), "utf8").toString("base64url");
    await parent.commands.get("morino-subagents-inspect").handler(encoded, parent.ctx);
    assert.equal(detailPushes().length, 1);
    assert.equal(detailPushes()[0].requestId, "sub-push-1");

    // Stream an update on child A -> pushes automatically with the same requestId.
    await childA.emit("agent_start");
    await childA.emit("message_start", { message: { role: "assistant", content: [{ type: "text", text: "alpha-1" }] } });
    await wait(() => detailPushes().length >= 2);
    assert.equal(detailPushes().at(-1).requestId, "sub-push-1");
    const countAfterA = detailPushes().length;

    // Sibling update on child B must not spuriously re-push child A.
    await childB.emit("agent_start");
    await childB.emit("message_start", { message: { role: "assistant", content: [{ type: "text", text: "beta-1" }] } });
    await new Promise((resolve) => setTimeout(resolve, 260));
    assert.equal(detailPushes().length, countAfterA);

    // Unsubscribe stops further pushes for child A.
    await parent.commands.get("morino-subagents-uninspect").handler("sub-push-1", parent.ctx);
    await childA.emit("message_start", { message: { role: "assistant", content: [{ type: "text", text: "alpha-2" }] } });
    await new Promise((resolve) => setTimeout(resolve, 260));
    assert.equal(detailPushes().length, countAfterA);
  } finally {
    pending();
    await childA.emit("session_shutdown");
    await childB.emit("session_shutdown");
    await parent.emit("session_shutdown");
    fs.rmSync(temp, { recursive: true, force: true });
  }
});
