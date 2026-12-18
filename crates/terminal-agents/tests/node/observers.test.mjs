import assert from "node:assert/strict";
import { readFile, writeFile, mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:net";
import { join } from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { linkAssistantFiles } from "../../assets/pi/markdown-links.mjs";

const token = "test-observer-token";
const load = async (name) => {
  if (name.startsWith("pi/")) return (await import(new URL(`../../assets/${name}`, import.meta.url))).default;
  const source = await readFile(new URL(`../../assets/${name}`, import.meta.url), "utf8");
  return (await import(`data:text/javascript;base64,${Buffer.from(source).toString("base64")}`)).default;
};

async function transport(t, prefix, { listen = true } = {}) {
  const directory = await mkdtemp("/tmp/octarium-observer-test-");
  const socket = join(directory, "events");
  const frames = [];
  let server;
  const clients = new Set();
  const names = [`MORINO_${prefix}_OBSERVER_SOCKET`, `MORINO_${prefix}_OBSERVER_TOKEN`];
  const previous = names.map((name) => process.env[name]);
  process.env[names[0]] = socket;
  process.env[names[1]] = token;
  const start = async () => {
    server = createServer((client) => {
      clients.add(client);
      client.on("close", () => clients.delete(client));
      let bytes = "";
      client.setEncoding("utf8");
      client.on("data", (chunk) => { bytes += chunk; });
      client.on("end", () => {
        const frame = JSON.parse(bytes);
        assert.equal(frame.token, token);
        frames.push(frame);
      });
      client.on("error", () => {});
    });
    await new Promise((resolve, reject) => {
      server.once("error", reject);
      server.listen(socket, resolve);
    });
  };
  t.after(async () => {
    for (const client of clients) client.destroy();
    if (server) await new Promise((resolve) => server.close(resolve));
    for (const [index, name] of names.entries()) {
      if (previous[index] === undefined) delete process.env[name];
      else process.env[name] = previous[index];
    }
    await rm(directory, { recursive: true, force: true });
  });
  if (listen) await start();
  const next = async (predicate, after = 0) => {
    const deadline = Date.now() + 3000;
    while (Date.now() < deadline) {
      const frame = frames.slice(after).find(predicate);
      if (frame) return frame;
      await delay(10);
    }
    assert.fail(`observer did not publish expected native state: ${JSON.stringify(frames)}`);
  };
  return { frames, start, next };
}

function openCodeApi() {
  let route = { type: "home" };
  const sessions = new Map([
    ["root", { id: "root" }],
    ["child", { id: "child", parentID: "root" }],
    ["other", { id: "other" }],
  ]);
  const statuses = new Map();
  const permissions = new Map();
  const forms = new Map();
  const listeners = new Set();
  const syncs = [];
  const store = (kind, map) => ({
    list: (id) => map.has(id) ? map.get(id) : [],
    sync: async (id) => { syncs.push(`${kind}:${id}`); map.set(id, []); },
  });
  return {
    api: {
      ui: { router: { current: () => route, navigate: (next) => { route = next; } } },
      data: {
        session: {
          get: (id) => sessions.get(id),
          sync: async () => {},
          status: (id) => statuses.get(id) ?? "idle",
          family: (id) => id === "root" ? ["child"] : [],
          permission: store("permission", permissions),
          form: store("form", forms),
        },
        listen: (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
      },
    },
    route: (id) => { route = id ? { type: "session", sessionID: id } : { type: "home" }; },
    emit: (type, data) => { for (const listener of listeners) listener({ details: { type, data } }); },
    sessions, statuses, permissions, forms, syncs, listeners,
  };
}

function piApi() {
  const handlers = new Map();
  return {
    api: { on: (name, handler) => handlers.set(name, handler) },
    emit: async (name, event, ctx) => handlers.get(name)?.(event, ctx),
    context: (id, idle = true, name = undefined) => ({
      sessionManager: { getSessionId: () => id, getSessionName: () => name },
      isIdle: () => idle,
      setIdle(value) { idle = value; },
      setName(value) { name = value; },
    }),
  };
}

const state = (frame) => frame.event === "observer.state";

test("Pi converts explicit Markdown file destinations without changing labels or titles", () => {
  const input = [
    '- [**遮罩实现**](src/mask.rs "title") [README](README.md)',
    '- [外部](</tmp/设计 (最终).md>) [relative](../docs/view.md#L24-L30)',
    '- [location](src/view.rs:12:8) [symlink](link/../view.rs)',
    '- [encoded](file://localhost/tmp/a%23b%3Fc.md) [paren](./a(b).md)',
    '- [escape](./a\\(b\\).md) [image](./a%2523.md)',
    '',
    '| [table](./table.md) |',
    '| --- |',
  ].join("\n");
  assert.equal(linkAssistantFiles(input, "/work/project"), [
    '- [**遮罩实现**](file:///work/project/src/mask.rs "title") [README](file:///work/project/README.md)',
    '- [外部](file:///tmp/%E8%AE%BE%E8%AE%A1%20%28%E6%9C%80%E7%BB%88%29.md) [relative](file:///work/project/../docs/view.md)',
    '- [location](file:///work/project/src/view.rs) [symlink](file:///work/project/link/../view.rs)',
    '- [encoded](file:///tmp/a%23b%3Fc.md) [paren](file:///work/project/a%28b%29.md)',
    '- [escape](file:///work/project/a%28b%29.md) [image](file:///work/project/a%2523.md)',
    '',
    '| [table](file:///work/project/table.md) |',
    '| --- |',
  ].join("\n"));
});

test("Pi leaves prose, Markdown literals, non-local URLs and invalid destinations unchanged", () => {
  const input = [
    '[web](https://example.com/a?q=1) [web2](https://example.com/a:42#L2)',
    '[ssh](ssh://example.com/path) [mail](mailto:user@example.com) [phone](tel:123)',
    '[anchor](#L42) [section](./doc.md#intro) [query](./doc.md?q=1)',
    '[remote](file://remote/tmp/file) [network](//server/share) [home](~/note.md)',
    '[slash](file:///%2fserver/share) [escape](./evil%1B.md) [invalid](./bad%GG)',
    '![image](./image.png) src/plain.rs',
    '',
    '`[x](./inline.rs)` and \\[literal](./escaped.md)',
    '',
    '> ~~~md',
    '> [x](./fenced.rs)',
    '> ~~~',
    '',
    '    [x](./indented.rs)',
  ].join("\n");
  assert.equal(linkAssistantFiles(input, "/work/project"), input);
  const tooLong = "[x](./" + "a".repeat(4096) + ")";
  assert.equal(linkAssistantFiles(tooLong, "/work/project"), tooLong);
  assert.equal(linkAssistantFiles("[x](./relative.md) [x](/tmp/absolute.md)"), "[x](./relative.md) [x](file:///tmp/absolute.md)");
});

test("Pi scopes display-only links to settled assistant Markdown and the current session cwd", async (t) => {
  const hyperlinks = process.env.PI_HYPERLINKS;
  t.after(() => {
    if (hyperlinks === undefined) delete process.env.PI_HYPERLINKS;
    else process.env.PI_HYPERLINKS = hyperlinks;
  });
  process.env.PI_HYPERLINKS = "1";
  const native = piApi();
  let transform;
  native.api.registerMarkdownTransformer = (fn, options) => {
    assert.deepEqual(options, { messageTypes: ["assistant"] });
    transform = fn;
  };
  (await load("pi/extension.mjs"))(native.api);
  const markdown = "[遮罩实现](src/mask.rs)";
  const assistant = { messageType: "assistant", isStreaming: false };
  const first = Object.assign(native.context("one"), { cwd: "/first project" });
  const next = Object.assign(native.context("two"), { cwd: "/different" });
  assert.equal(transform(markdown, assistant), markdown);
  await native.emit("session_start", {}, first);
  try {
    assert.equal(transform(markdown, assistant), "[遮罩实现](file:///first%20project/src/mask.rs)");
    assert.equal(transform(markdown, { ...assistant, isStreaming: true }), markdown);
    assert.equal(transform(markdown, { messageType: "user" }), markdown);
    await native.emit("session_shutdown", {}, first);
    assert.equal(transform(markdown, assistant), markdown);
    await native.emit("session_start", {}, next);
    assert.equal(transform(markdown, assistant), "[遮罩实现](file:///different/src/mask.rs)");
  } finally {
    await native.emit("session_shutdown", {}, next);
  }
  process.env.PI_HYPERLINKS = "0";
  transform = undefined;
  (await load("pi/extension.mjs"))(native.api);
  assert.equal(transform, undefined);
});

test("OpenCode observes selected native work, parallel blockers, outcomes and session switches", async (t) => {
  const wire = await transport(t, "OPENCODE");
  const native = openCodeApi();
  const plugin = await load("opencode/tui.mjs");
  const dispose = plugin.setup(native.api);
  t.after(dispose);
  const home = await wire.next(state);
  assert.deepEqual(home.state, { working: false, input: [], permission: [], last_turn: "unknown", session_name: null });
  assert.equal(home.session, "");

  let mark = wire.frames.length;
  native.route("root");
  native.emit("session.execution.started", { sessionID: "root" });
  await wire.next((f) => state(f) && f.session === "root" && f.state.working, mark);
  // Execution events precede cache mutation. A poll must not revert to stale idle.
  await delay(250);
  assert.equal(wire.frames.at(-1).state.working, true);
  native.statuses.set("root", "running");
  native.emit("permission.asked", { sessionID: "root", id: "p1" });
  native.emit("permission.asked", { sessionID: "child", id: "p2" });
  native.emit("form.created", { form: { sessionID: "child", id: "f1", title: "private prompt" } });
  await wire.next((f) => state(f) && f.state.permission.length === 2 && f.state.input.length === 1, mark);
  assert(!JSON.stringify(wire.frames).includes("private prompt"));

  mark = wire.frames.length;
  native.emit("permission.asked", { sessionID: "other", id: "foreign" });
  native.emit("permission.replied", { sessionID: "root", requestID: "p1", reply: "reject" });
  await wire.next((f) => state(f) && f.state.permission.join() === "permission:p2", mark);
  native.emit("permission.replied", { sessionID: "child", requestID: "p2", reply: "once" });
  native.emit("form.cancelled", { sessionID: "child", id: "f1" });
  await wire.next((f) => state(f) && !f.state.permission.length && !f.state.input.length && f.state.working, mark);

  mark = wire.frames.length;
  native.emit("session.execution.succeeded", { sessionID: "root" });
  await wire.next((f) => state(f) && !f.state.working && f.state.last_turn === "ended", mark);
  native.statuses.set("root", "idle");
  // A different selected root has no inherited outcome or blockers.
  native.route("other");
  const other = await wire.next((f) => state(f) && f.session === "other", mark);
  assert.deepEqual(other.state, { working: false, input: [], permission: [], last_turn: "unknown", session_name: null });
  for (const [event, turn] of [["failed", "failed"], ["interrupted", "interrupted"]]) {
    mark = wire.frames.length;
    native.emit(`session.execution.${event}`, { sessionID: "other" });
    await wire.next((f) => state(f) && f.state.last_turn === turn, mark);
  }
  dispose();
  assert.equal(native.listeners.size, 0);
});

test("OpenCode follows idle renames and selected root titles, not child or previous session names", async (t) => {
  const wire = await transport(t, "OPENCODE");
  const native = openCodeApi();
  native.sessions.get("root").title = "Root task";
  native.sessions.get("child").title = "Child task";
  native.route("child");
  const dispose = (await load("opencode/tui.mjs")).setup(native.api);
  t.after(dispose);
  const first = await wire.next((f) => state(f) && f.state.session_name === "Root task");
  assert.equal(first.session, "root");
  assert.equal(first.state.working, false);
  let mark = wire.frames.length;
  native.sessions.get("root").title = "  Renamed while idle\n  ";
  const renamed = await wire.next((f) => state(f) && f.state.session_name === "Renamed while idle", mark);
  assert.equal(renamed.state.working, false);
  mark = wire.frames.length;
  native.route("other");
  await wire.next((f) => state(f) && f.session === "other" && f.state.session_name === null, mark);
  mark = wire.frames.length;
  native.sessions.get("other").title = "New session";
  await wire.next((f) => state(f) && f.state.session_name === "New session", mark);
  mark = wire.frames.length;
  native.sessions.get("other").title = "";
  await wire.next((f) => state(f) && f.state.session_name === null, mark);
});

test("Pi republishes idle renames and clears names on session change", async (t) => {
  const wire = await transport(t, "PI");
  const native = piApi();
  (await load("pi/extension.mjs"))(native.api);
  let ctx = native.context("named", true, "Pi task");
  t.after(() => native.emit("session_shutdown", {}, ctx));
  await native.emit("session_start", {}, ctx);
  await wire.next((f) => state(f) && f.state.session_name === "Pi task");
  let mark = wire.frames.length;
  ctx.setName("  Renamed while idle\t ");
  const renamed = await wire.next((f) => state(f) && f.state.session_name === "Renamed while idle", mark);
  assert.equal(renamed.state.working, false);
  const readName = ctx.sessionManager.getSessionName;
  for (const unavailable of [undefined, () => { throw new Error("metadata unavailable"); }]) {
    mark = wire.frames.length;
    ctx.sessionManager.getSessionName = unavailable;
    await native.emit("ui_prompt_end", { kind: "input" }, ctx);
    const missing = await wire.next((f) => state(f), mark);
    assert.equal(Object.hasOwn(missing.state, "session_name"), false);
    assert.equal(missing.state.working, false);
  }
  ctx.sessionManager.getSessionName = readName;
  ctx.setName("");
  mark = wire.frames.length;
  await native.emit("ui_prompt_end", { kind: "input" }, ctx);
  await wire.next((f) => state(f) && f.state.session_name === null, mark);
  mark = wire.frames.length;
  await native.emit("session_shutdown", {}, ctx);
  ctx = native.context("unnamed");
  await native.emit("session_start", {}, ctx);
  await wire.next((f) => state(f) && f.session === "unnamed" && f.state.session_name === null, mark);
});

test("Pi uses the native session-list fallback and immediately observes renames", async (t) => {
  const wire = await transport(t, "PI");
  const native = piApi();
  (await load("pi/extension.mjs"))(native.api);
  const ctx = native.context("native-list-name");
  const entries = [
    { type: "message", message: { role: "assistant", content: "not the session name" } },
    { type: "message", message: { role: "user", content: [{ type: "image", data: "not a title" }] } },
    { type: "message", message: { role: "user", content: [{ type: "text", text: "First user" }, { type: "text", text: "task" }] } },
  ];
  ctx.sessionManager.getEntries = () => entries;
  t.after(() => native.emit("session_shutdown", {}, ctx));
  await native.emit("session_start", {}, ctx);
  await wire.next((f) => state(f) && f.state.session_name === "First user task");
  let mark = wire.frames.length;
  ctx.setName("Explicit native name");
  await native.emit("session_info_changed", {}, ctx);
  await wire.next((f) => state(f) && f.state.session_name === "Explicit native name", mark);
  mark = wire.frames.length;
  ctx.setName("");
  await native.emit("session_info_changed", {}, ctx);
  await wire.next((f) => state(f) && f.state.session_name === "First user task", mark);
  mark = wire.frames.length;
  await native.emit("session_shutdown", {}, ctx);
  const next = native.context("new-empty-session");
  next.sessionManager.getEntries = () => [];
  await native.emit("session_start", {}, next);
  await wire.next((f) => state(f) && f.session === "new-empty-session" && f.state.session_name === null, mark);
});

test("OpenCode hydrates unknown blocker lists and retries a failed transport with a full state", async (t) => {
  const wire = await transport(t, "OPENCODE", { listen: false });
  const native = openCodeApi();
  native.route("root");
  native.permissions.set("root", undefined);
  native.forms.set("child", undefined);
  const dispose = (await load("opencode/tui.mjs")).setup(native.api);
  t.after(dispose);
  await delay(300);
  assert(native.syncs.includes("permission:root"));
  assert(native.syncs.includes("form:child"));
  await wire.start();
  const frame = await wire.next((f) => state(f) && f.session === "root");
  assert.equal(frame.state.working, false);
  assert.deepEqual(frame.state.permission, []);
  assert.deepEqual(frame.state.input, []);
});

test("OpenCode does not call an unhydrated selected session the idle home page", async (t) => {
  const wire = await transport(t, "OPENCODE");
  const native = openCodeApi();
  native.route("missing");
  const dispose = (await load("opencode/tui.mjs")).setup(native.api);
  t.after(dispose);
  await wire.next((f) => f.event === "observer.lost");
  assert.equal(wire.frames.filter(state).length, 0);
  native.sessions.set("missing", { id: "missing" });
  await wire.next((f) => state(f) && f.session === "missing" && !f.state.working);
});

test("native checkpoints repair accepted-but-dropped state without inventing idle", async (t) => {
  const openWire = await transport(t, "OPENCODE");
  const openNative = openCodeApi();
  const dispose = (await load("opencode/tui.mjs")).setup(openNative.api);
  t.after(dispose);
  await openWire.next(state);
  const openMark = openWire.frames.length;

  const piWire = await transport(t, "PI");
  const piNative = piApi();
  (await load("pi/extension.mjs"))(piNative.api);
  const ctx = piNative.context("active", false);
  t.after(() => piNative.emit("session_shutdown", {}, ctx));
  await piNative.emit("session_start", {}, ctx);
  await piWire.next(state);
  const piMark = piWire.frames.length;
  // Pretend the consumer dropped the first frames after the writes succeeded.
  const [open, pi] = await Promise.all([
    openWire.next(state, openMark),
    piWire.next(state, piMark),
  ]);
  assert.equal(open.state.working, false);
  assert.equal(pi.state.working, true);
});

test("Pi initializes from isIdle, restores prompt base state and settles only after native settlement", async (t) => {
  const wire = await transport(t, "PI");
  const native = piApi();
  (await load("pi/extension.mjs"))(native.api);
  const ctx = native.context("parent");
  t.after(() => native.emit("session_shutdown", {}, ctx));
  await native.emit("session_start", {}, ctx);
  const idle = await wire.next(state);
  assert.deepEqual(idle.state, { working: false, input: [], permission: [], last_turn: "unknown", session_name: null });

  let mark = wire.frames.length;
  await native.emit("ui_prompt_start", { kind: "confirm", title: "private prompt" }, ctx);
  await wire.next((f) => state(f) && f.state.input.includes("confirm") && !f.state.working, mark);
  await native.emit("ui_prompt_end", { kind: "confirm" }, ctx);
  await wire.next((f) => state(f) && !f.state.input.length && !f.state.working, mark);
  ctx.setIdle(false);
  mark = wire.frames.length;
  await native.emit("agent_start", {}, ctx);
  await wire.next((f) => state(f) && f.state.working, mark);
  await native.emit("ui_prompt_start", { kind: "input" }, ctx);
  await wire.next((f) => state(f) && f.state.input.includes("input"), mark);
  await native.emit("ui_prompt_end", { kind: "input" }, ctx);
  await wire.next((f) => state(f) && !f.state.input.length && f.state.working, mark);
  // A child and an intermediate agent_end/settled may not settle this parent.
  await native.emit("session_start", {}, native.context("child"));
  await native.emit("agent_settled", { aborted: false }, native.context("child"));
  await native.emit("agent_end", {}, ctx);
  mark = wire.frames.length;
  await native.emit("agent_settled", { aborted: false }, ctx);
  await wire.next((f) => state(f) && f.state.working, mark);
  assert.equal(wire.frames.at(-1).session, "parent");
  assert(!wire.frames.some((f) => f.event === "PiSettled"));
  ctx.setIdle(true);
  mark = wire.frames.length;
  await native.emit("agent_settled", { aborted: true }, ctx);
  await wire.next((f) => state(f) && !f.state.working && f.state.last_turn === "interrupted", mark);
  assert(!JSON.stringify(wire.frames).includes("private prompt"));
});

test("Pi retries a lost initial state and adopts a new session without inheriting an outcome", async (t) => {
  const wire = await transport(t, "PI", { listen: false });
  const native = piApi();
  (await load("pi/extension.mjs"))(native.api);
  const ctx = native.context("old");
  let current = ctx;
  t.after(() => native.emit("session_shutdown", {}, current));
  await native.emit("session_start", {}, ctx);
  await delay(100);
  await wire.start();
  await wire.next((f) => state(f) && f.session === "old" && !f.state.working);
  await native.emit("agent_settled", { aborted: false }, ctx);
  await wire.next((f) => state(f) && f.state.last_turn === "ended");
  await native.emit("session_shutdown", {}, ctx);
  const mark = wire.frames.length;
  current = native.context("new");
  await native.emit("session_start", {}, current);
  const restored = await wire.next((f) => state(f) && f.session === "new", mark);
  assert.equal(restored.state.last_turn, "unknown");
});

test("OpenCode restore selects only an existing session and never supplies a create ID", async (t) => {
  const wire = await transport(t, "OPENCODE");
  const previous = process.env.MORINO_OPENCODE_RESUME_SESSION;
  process.env.MORINO_OPENCODE_RESUME_SESSION = "root";
  t.after(() => {
    if (previous === undefined) delete process.env.MORINO_OPENCODE_RESUME_SESSION;
    else process.env.MORINO_OPENCODE_RESUME_SESSION = previous;
  });
  const native = openCodeApi();
  const dispose = (await load("opencode/tui.mjs")).setup(native.api);
  await wire.next((f) => state(f) && f.session === "root");
  assert.deepEqual(native.api.ui.router.current(), { type: "session", sessionID: "root" });
  dispose();
  const mark = wire.frames.length;
  process.env.MORINO_OPENCODE_RESUME_SESSION = "missing";
  const missing = openCodeApi();
  let navigations = 0;
  missing.api.ui.router.navigate = () => { navigations += 1; };
  const stop = (await load("opencode/tui.mjs")).setup(missing.api);
  t.after(stop);
  await wire.next((f) => f.event === "observer.restore_failed", mark);
  await delay(250);
  assert.equal(navigations, 0);
  assert.equal(missing.sessions.has("missing"), false);
  assert.equal(wire.frames.slice(mark).some(state), false, "missing restore must not publish home as a successful new session");
});

test("Pi rejects a missing-file replacement session instead of accepting prompt input", async (t) => {
  const wire = await transport(t, "PI");
  const previous = process.env.MORINO_RESUME_SESSION_ID;
  process.env.MORINO_RESUME_SESSION_ID = "expected-session";
  t.after(() => {
    if (previous === undefined) delete process.env.MORINO_RESUME_SESSION_ID;
    else process.env.MORINO_RESUME_SESSION_ID = previous;
  });
  const native = piApi();
  (await load("pi/extension.mjs"))(native.api);
  const ctx = native.context("replacement-session");
  let shutdowns = 0;
  ctx.shutdown = () => { shutdowns += 1; };
  await native.emit("session_start", {}, ctx);
  await wire.next((f) => f.event === "observer.restore_failed");
  assert.equal(shutdowns, 1);
  assert.deepEqual(await native.emit("input", { text: "not a real prompt" }, ctx), { action: "handled" });
  assert.equal((await native.emit("tool_call", {}, ctx)).block, true);
  assert.equal(wire.frames.some(state), false);

  const mark = wire.frames.length;
  const valid = piApi();
  (await load("pi/extension.mjs"))(valid.api);
  const loaded = valid.context("expected-session");
  const dir = await mkdtemp("/tmp/octarium-pi-session-");
  t.after(() => rm(dir, { recursive: true, force: true }));
  const transcript = join(dir, "native-session.jsonl");
  loaded.sessionManager.getSessionFile = () => transcript;
  t.after(() => valid.emit("session_shutdown", {}, loaded));
  await valid.emit("session_start", {}, loaded);
  const frame = await wire.next((f) => state(f) && f.session === "expected-session", mark);
  assert.equal(frame.transcript, undefined);
  await writeFile(transcript, '{"type":"session","id":"expected-session"}\n');
  const saved = await wire.next((f) => state(f) && f.transcript === transcript, mark);
  assert.equal(saved.session, "expected-session");
  assert.deepEqual(await valid.emit("input", {}, loaded), { action: "continue" });
});

test("Kilo observes only the selected route and requires explicit native status", async (t) => {
  const wire = await transport(t, "KILO");
  let dispose;
  let status;
  const route = { current: { name: "session", params: { sessionID: "selected" } } };
  const session = { id: "selected", title: "A session" };
  const questions = [];
  const permissions = [];
  const api = {
    route,
    state: { ready: true, session: {
      get: (id) => id === session.id ? session : undefined,
      status: (id) => id === session.id ? status : { type: "busy" },
      question: () => questions,
      permission: () => permissions,
    } },
    lifecycle: { onDispose: (fn) => { dispose = fn; } },
  };
  t.after(() => dispose?.());
  await (await load("kilo/tui.mjs")).tui(api);
  await wire.next((f) => f.event === "observer.lost");
  assert.equal(wire.frames.some(state), false);

  status = { type: "idle" };
  const idle = await wire.next((f) => state(f) && !f.state.working);
  assert.equal(idle.session, "selected");
  assert.equal(idle.state.session_name, "A session");
  status = { type: "busy" };
  questions.push({ id: "choice" });
  permissions.push({ id: "allow" });
  const working = await wire.next((f) => state(f) && f.state.working);
  assert.deepEqual(working.state.input, ["question:choice"]);
  assert.deepEqual(working.state.permission, ["permission:allow"]);

  status = { type: "retry" };
  questions.length = 0;
  permissions.length = 0;
  const retrying = await wire.next((f) => state(f) && f.state.working && f.state.permission.length === 0);
  assert.equal(retrying.state.last_turn, "in_progress");

  route.current = { name: "home" };
  const home = await wire.next((f) => state(f) && f.session === "");
  assert.equal(home.state.working, false);
  assert.deepEqual(home.state.permission, []);
});

test("Pi does not infer initial idle without the native isIdle API", async (t) => {
  const wire = await transport(t, "PI");
  const native = piApi();
  (await load("pi/extension.mjs"))(native.api);
  const ctx = { sessionManager: { getSessionId: () => "unknown" } };
  t.after(() => native.emit("session_shutdown", {}, ctx));
  await native.emit("session_start", {}, ctx);
  await delay(100);
  assert.equal(wire.frames.filter(state).length, 0);
});
