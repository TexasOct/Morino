// Real SDK + unmodified stock producer. Offline provider controls computation;
// all identities/history/liveness/terminal facts come from the SUT's public APIs.
import assert from "node:assert/strict";
import * as fs from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { createRequire } from "node:module";

const config = JSON.parse(fs.readFileSync(process.env.MORINO_OBSERVER_FIXTURE_CONFIG, "utf8"));
const { sdk, installed, root, bridge, provider, scenario, deadline } = config;
const sdkModule = await import(pathToFileURL(join(sdk, "dist/index.js")).href);
const { AuthStorage } = await import(pathToFileURL(join(sdk, "dist/core/auth-storage.js")).href);
const { createEventBus, createAgentSession, DefaultResourceLoader, SettingsManager, SessionManager, ModelRuntime } = sdkModule;
const delay = () => new Promise(resolve => setTimeout(resolve, 15));
async function until(read, description) {
  while (Date.now() < deadline) {
    const value = read();
    if (value) return value;
    await delay();
  }
  throw new Error(`public observer deadline: ${description}`);
}
const settingsManager = SettingsManager.inMemory();
const eventBus = createEventBus(), widgets = [], statuses = [], terminals = [], errors = [], lifecycle = [];
eventBus.on("subagent:process-terminal", proof => terminals.push(proof));
const runtime = await ModelRuntime.create({ credentials: AuthStorage.inMemory(), modelsPath: null, refreshOnCreate: false, allowModelNetwork: false });
const resourceLoader = new DefaultResourceLoader({ cwd: root, agentDir: root, settingsManager, eventBus,
  noExtensions: true, noSkills: true, noPromptTemplates: true, noThemes: true,
  additionalExtensionPaths: [join(installed, "bundle/index.js"), bridge, provider] });
await resourceLoader.reload();
const { session, extensionsResult } = await createAgentSession({ cwd: root, agentDir: root, settingsManager,
  modelRuntime: runtime, resourceLoader, sessionManager: SessionManager.inMemory(root) });
assert.deepEqual(extensionsResult.errors, []);
const off = session.subscribe(event => { if (event.type === "agent_settled") lifecycle.push(event); });
const uiContext = { setWidget: (key, lines) => widgets.push({ key, lines }), notify: () => {},
  setStatus: (key, text) => statuses.push({ key, text }), setToolsExpanded: () => {}, getToolsExpanded: () => false,
  setWorkingMessage: () => {}, setWorkingVisible: () => {}, setWorkingIndicator: () => {}, setHiddenThinkingLabel: () => {},
  setFooter: () => {}, setHeader: () => {}, setTitle: () => {}, getEditorText: () => "" };
const latest = (key, prefix) => widgets.filter(w => w.key === key && w.lines).map(w => JSON.parse(w.lines[0].slice(prefix.length))).at(-1);
const snapshot = () => latest("octarium-subagents", "MORINO_SUBAGENTS_JSON:");
const captures = () => {
  const collect = nodes => nodes.flatMap(node => [node, ...collect(node.children ?? [])]);
  return collect(snapshot()?.roots ?? []).filter(node => node.identity?.providerId === "pi-session-observer");
};
const liveness = () => globalThis[Symbol.for("@agegr/pi-web/session-liveness/v1")]
  [Symbol.for("octarium.session-liveness.host/v1")].sample(session.sessionManager.getSessionId());
let requestSequence = 0;
async function inspect(node) {
  const target = { ...node.identity, epoch: snapshot().epoch };
  const requestId = `actual-sdk-${++requestSequence}`;
  await session.prompt("/octarium-subagents-inspect " + Buffer.from(JSON.stringify({ requestId, target })).toString("base64url"));
  const detail = latest("octarium-subagents-inspect", "MORINO_SUBAGENTS_INSPECT_JSON:");
  assert.equal(detail?.requestId, requestId, "inspection belongs to this original request");
  assert.deepEqual(detail.target, target);
  assert.equal(detail.history.sessionId, node.identity.runId);
  assert.equal(detail.history.executionLeafId, undefined);
  assert.equal(detail.history.sessionFile, undefined);
  assert.equal(detail.finalOutput, undefined, "session capture has no execution-owned final output");
  return detail;
}
async function detailWith(text, committed) {
  while (Date.now() < deadline) {
    for (const node of captures()) {
      const detail = await inspect(node);
      if (committed ? detail.history.entries.some(entry => JSON.stringify(entry.message?.content ?? []).includes(text))
        : detail.stream?.messages.some(message => message.text?.includes(text))) return { node, detail };
    }
    await delay();
  }
  throw new Error(`public observer deadline: ${committed ? "committed" : "live"} ${text}`);
}
function assertCommitted(detail, text) {
  const entry = detail.history.entries.find(entry => JSON.stringify(entry.message?.content ?? []).includes(text));
  assert.ok(entry?.id, "actual SDK branch supplies canonical identity");
  assert.ok(detail.stream.messages.some(message => message.canonicalId === entry.id), "public turn-end receipt and branch agree");
  assert.ok(detail.history.leafId);
}
function assertRuntimeMetadata(detail, model) {
  const facts = detail.stream.metadata;
  assert.equal(facts?.model, model, "capture reads its own current child model");
  assert.equal(facts.provider, "observer-fixture");
  assert.equal(typeof facts.thinking, "string");
  assert.equal(facts.contextWindow, 32000);
  assert.ok(facts.contextTokens === null || (Number.isSafeInteger(facts.contextTokens) && facts.contextTokens >= 0));
}
let prompt;
try {
  await session.bindExtensions({ mode: "rpc", uiContext, onError: error => errors.push(error) });
  const require = createRequire(join(installed, "bundle/index.js"));
  const { registerRequiredChildExtensions } = await import(pathToFileURL(require.resolve("pi-subagents/required-child-extensions")).href);
  assert.throws(() => registerRequiredChildExtensions({ sessionId: session.sessionManager.getSessionId(), extensions: [{ id: "duplicate", path: provider }] }), /already|registered|one /i);
  assert.equal(globalThis[Symbol.for("octarium.subagents.preload.v1")], undefined);
  const model = runtime.getModel("observer-fixture", "parent"); assert.ok(model);
  await session.setModel(model, { persist: false });
  prompt = session.prompt("Delegate once", { expandPromptTemplates: false });
  await prompt;
  const launch = session.messages.find(message => message.role === "toolResult" && message.toolCallId === "delegate");
  assert.ok(launch && !launch.isError, `stock delegation succeeded: ${JSON.stringify(launch)}`);
  if (scenario === "nested") {
    await until(() => fs.existsSync(join(root, "child.entered")), "direct child provider gate");
    assert.ok(lifecycle.length > 0, "native parent agent_settled observed before child release");
    assert.equal(session.isStreaming, false);
    assert.deepEqual({ active: liveness().active, registered: liveness().subagentsRegistered }, { active: true, registered: true });
    await until(() => captures().some(node => node.state === "running"), "child running after parent settlement");
    const liveChild = await detailWith("Direct child live before nested delegation", false);
    assertRuntimeMetadata(liveChild.detail, "child");
    assert.ok(liveChild.detail.history.entries.some(entry => entry.message?.role === "user"),
      "the real running child's prompt is visible before its first turn ends");
    assert.notEqual(liveChild.node.label, "Observed Pi session");
    assert.equal(liveChild.detail.stream.messages.find(message => message.text?.includes("Direct child live")).canonicalId, undefined, "partial output is not invented committed history");
    fs.writeFileSync(join(root, "child.release"), "release fixture computation", { mode: 0o600 });
    await until(() => fs.existsSync(join(root, "grandchild.entered")), "real nested grandchild provider gate");
    const liveGrandchild = await detailWith("Grandchild live while parent is settled", false);
    assertRuntimeMetadata(liveGrandchild.detail, "grandchild");
    assert.notEqual(liveGrandchild.node.identity.runId, liveChild.node.identity.runId, "distinct actual session captures");
    assert.notEqual(liveGrandchild.node.label, liveChild.node.label, "distinct fixture prompts label their own conversations");
    assert.ok(captures().length >= 2);
    for (const node of captures()) {
      assert.equal(node.execution, undefined);
      assert.equal(node.parent, undefined, "independent captures do not invent execution parentage");
    }
    assert.equal(session.isStreaming, false);
    assert.equal(liveness().active, true, "registered native liveness remains active while nested provider waits");
    fs.writeFileSync(join(root, "grandchild.release"), "release fixture computation", { mode: 0o600 });
    const grandchild = await detailWith("Observed grandchild fixture response", true);
    assertCommitted(grandchild.detail, "Observed grandchild fixture response");
  }
  const child = await detailWith("Observed child fixture response", true);
  assertCommitted(child.detail, "Observed child fixture response");
  assertRuntimeMetadata(child.detail, "child");
  assert.equal(child.detail.target.providerId, "pi-session-observer");
  assert.equal(snapshot().coverage.complete, false);
  if (scenario !== "foreground") {
    const runId = launch.details?.runId;
    assert.ok(runId, "native async launch supplies its own run identity, not an observer join");
    await until(() => terminals.find(proof => proof.version === 1 && proof.runId === runId && proof.state === "observed"
      && Number.isFinite(proof.observedAt) && proof.instances?.some(instance => instance.kind === "runner"
        && instance.processInstanceId === proof.runnerProcessInstanceId && Number.isFinite(instance.closeObservedAt)
        && instance.exitCode === 0 && instance.signal === null)), "exact native runner close and free lease");
  }
  await until(() => !liveness().active, "registered native liveness quiescent");
  await until(() => captures().every(node => node.freshness === "disconnected"), "retained captures disconnected after child shutdown");
  assert.ok(statuses.some(status => status.key === "octarium-session-liveness"));
  assert.deepEqual(errors, []);
  fs.writeFileSync(config.report, JSON.stringify({ scenario, sdkVersion: JSON.parse(fs.readFileSync(join(sdk, "package.json"))).version,
    producerVersion: JSON.parse(fs.readFileSync(join(installed, "package.json"))).version,
    captures: captures().length, nativeParentSettlements: lifecycle.length, runnerClosed: scenario !== "foreground", passed: true }), { mode: 0o600 });
  console.log(`MORINO_PUBLIC_OBSERVER:${scenario}:ok`);
} finally {
  // Release only fixture computations, never synthetic execution/observer facts.
  for (const name of ["child", "grandchild"]) fs.writeFileSync(join(root, `${name}.release`), "cleanup", { mode: 0o600 });
  await session.abort();
  await session.extensionRunner.emit({ type: "session_shutdown", reason: "quit" });
  off(); session.dispose();
}
