import assert from "node:assert/strict";
import test from "node:test";
import extension, { installSessionLivenessHost } from "../../assets/liveness.mjs";

const registryKey = Symbol.for("@agegr/pi-web/session-liveness/v1");

test("current-session work, notifications and wake prompts retain their owner", () => {
  const scope = {};
  const host = installSessionLivenessHost(scope);
  let work = true, notification = false, wake = false;
  const release = scope[registryKey].register({ name: "pi-subagents", sessionId: "parent",
    isActive: () => work || notification || wake });
  assert.equal(host.sample("parent").active, true);
  assert.equal(host.sample("parent").subagentsRegistered, true);
  assert.equal(host.sample("other").active, false);
  assert.equal(host.sample("other").subagentsRegistered, false);
  work = false;
  notification = true;
  assert.equal(host.sample("parent").active, true);
  notification = false;
  wake = true;
  assert.equal(host.sample("parent").active, true);
  wake = false;
  assert.equal(host.sample("parent").active, false);
  release();
  release();
  assert.equal(host.sample("parent").subagentsRegistered, false);
});

test("reload disposal cannot remove a replacement provider", () => {
  const scope = {};
  const host = installSessionLivenessHost(scope);
  const old = scope[registryKey].register({ name: "pi-subagents", sessionId: "parent",
    isActive: () => false });
  const replacement = scope[registryKey].register({ name: "pi-subagents", sessionId: "parent",
    isActive: () => true });
  assert.equal(installSessionLivenessHost(scope), host);
  old();
  assert.equal(host.sample("parent").active, true);
  replacement();
  assert.equal(host.sample("parent").subagentsRegistered, false);
});

test("failed or malformed activity cannot establish quiescence", () => {
  const scope = {};
  const host = installSessionLivenessHost(scope);
  for (const isActive of [() => { throw new Error("failed"); }, () => undefined, () => Promise.resolve(false)]) {
    const release = scope[registryKey].register({ name: "pi-subagents", sessionId: "parent", isActive });
    assert.equal(host.sample("parent").active, true);
    release();
  }
  assert.throws(() => scope[registryKey].register({ name: "invalid" }));
  const foreign = { [registryKey]: { version: 1, register() {} } };
  const original = foreign[registryKey];
  assert.throws(() => installSessionLivenessHost(foreign));
  assert.equal(foreign[registryKey], original);
});

test("RPC lifecycle publishes changes and cleans up its sampler", () => {
  assert.equal(globalThis[registryKey], undefined);
  const handlers = new Map();
  const records = [];
  let active = true;
  extension({ on: (name, callback) => handlers.set(name, callback) });
  const release = globalThis[registryKey].register({ name: "pi-subagents", sessionId: "parent",
    isActive: () => active });
  const ctx = { mode: "rpc", sessionManager: { getSessionId: () => "parent" },
    ui: { setStatus: (key, text) => records.push({ key, value: JSON.parse(text) }) } };
  try {
    assert.equal(records.length, 0);
    handlers.get("session_start")({}, ctx);
    assert.equal(records.length, 1);
    assert.equal(records[0].key, "morino-session-liveness");
    assert.equal(records[0].value.sessionId, "parent");
    assert.equal(records[0].value.active, true);
    handlers.get("agent_settled")({}, ctx);
    assert.equal(records.length, 1);
    active = false;
    handlers.get("agent_start")({}, ctx);
    assert.equal(records.length, 2);
    assert.equal(records[1].value.active, false);
    handlers.get("session_shutdown")({}, ctx);
    active = true;
    handlers.get("agent_start")({}, ctx);
    assert.equal(records.length, 2);
  } finally {
    handlers.get("session_shutdown")({}, ctx);
    release();
    delete globalThis[registryKey];
  }
});
