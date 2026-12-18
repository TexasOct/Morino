import assert from "node:assert/strict";
import test from "node:test";
import extension from "../../assets/subagents_bridge.mjs";
const requestEvent = "subagents:rpc:v1:request";
const readyEvent = "subagents:rpc:v1:ready";
const changedEvent = "subagents:observer:v1:changed";
const target = { ownerSessionUuid: "owner", providerId: "pi-subagents", epoch: "epoch-a", runId: "one", nodeId: "child:0" };
const snapshot = { version: 1, ownerSessionUuid: "owner", epoch: "epoch-a", revision: 1,
  coverage: { complete: false, modes: ["single"], limitations: [] }, roots: [], activeExecutions: 0, omitted: { roots: 0, nodes: 0, history: 0 } };
const wait = async predicate => {
  const deadline = Date.now() + 2500;
  while (!predicate()) { assert.ok(Date.now() < deadline, "Bridge did not settle"); await new Promise(resolve => setTimeout(resolve, 5)); }
};
function fixture() {
  const listeners = new Map(), handlers = new Map(), commands = new Map(), widgets = [], calls = [], notices = [];
  const events = {
    on(name, handler) { const set = listeners.get(name) ?? new Set(); set.add(handler); listeners.set(name, set); return () => { set.delete(handler); if (!set.size) listeners.delete(name); }; },
    emit(name, data) { for (const handler of [...listeners.get(name) ?? []]) handler(data); },
  };
  const ctx = { mode: "rpc", sessionManager: { getSessionId: () => "owner" },
    ui: { setWidget: (key, lines) => widgets.push({ key, lines }), notify: message => notices.push(message) } };
  extension({ events, on(name, handler) { handlers.set(name, handler); }, registerCommand(name, command) { commands.set(name, command); } });
  const reply = (request, data) => events.emit(`subagents:rpc:v1:reply:${request.requestId}`, {
    version: 1, requestId: request.requestId, method: request.method, success: true, data,
  });
  const off = events.on(requestEvent, request => calls.push(request));
  const stop = () => { handlers.get("session_shutdown")({}, ctx); off(); };
  return { listeners, handlers, commands, widgets, events, ctx, calls, notices, reply, stop };
}

test("discovers either producer load order and coalesces unchanged observations without starting execution", async () => {
  for (const readyFirst of [false, true]) {
    const f = fixture();
    const producer = f.events.on(requestEvent, request => {
      assert.ok(["ping", "observe", "inspect"].includes(request.method));
      f.reply(request, request.method === "ping" ? { capabilities: { runObservation: { version: 1 } } } : snapshot);
    });
    try {
      if (readyFirst) f.events.emit(readyEvent, { capabilities: { runObservation: { version: 1 } } });
      f.handlers.get("session_start")({}, f.ctx);
      await wait(() => f.widgets.some(widget => widget.key === "octarium-subagents"));
      const before = f.widgets.length;
      for (let n = 0; n < 8; n++) f.events.emit(changedEvent, { version: 1, ...snapshot });
      await new Promise(resolve => setTimeout(resolve, 140));
      assert.equal(f.widgets.length, before);
      assert.equal(f.calls.filter(call => call.method === "observe").length, 2);
      assert.equal(JSON.parse(f.widgets[0].lines[0].slice("MORINO_SUBAGENTS_JSON:".length)).kind, "octarium.subagents.snapshot");
    } finally { producer(); f.stop(); }
    assert.equal(f.listeners.size, 0);
  }
});

test("selected inspection is exact, bounded and emit/retract correlated; foreign targets never reach the producer", async () => {
  const f = fixture();
  const producer = f.events.on(requestEvent, request => {
    if (request.method === "ping") f.reply(request, { capabilities: { runObservation: { version: 1 } } });
    if (request.method === "observe") f.reply(request, snapshot);
    if (request.method === "inspect") f.reply(request, { version: 1, requestId: request.requestId, target, revision: 1, task: "Exact\n任务", messages: [],
      fields: { task: "available", transcript: "absent", output: "absent" }, truncated: { task: false, messages: 0, finalOutput: false, transcript: false } });
  });
  try {
    f.handlers.get("session_start")({}, f.ctx);
    await wait(() => f.widgets.length > 0);
    const encode = value => Buffer.from(JSON.stringify(value)).toString("base64url");
    await f.commands.get("octarium-subagents-inspect").handler(encode({ requestId: "native-42", target, limit: 100 }), f.ctx);
    const details = f.widgets.filter(widget => widget.key === "octarium-subagents-inspect");
    assert.equal(details.length, 2);
    const reply = JSON.parse(details[0].lines[0].slice("MORINO_SUBAGENTS_INSPECT_JSON:".length));
    assert.deepEqual(reply.target, target); assert.equal(reply.requestId, "native-42"); assert.equal(reply.task, "Exact\n任务");
    assert.equal(reply.producer, "plugin", "a plugin reply never claims captured evidence");
    assert.equal(details[1].lines, undefined);
    const before = f.calls.length;
    await assert.rejects(f.commands.get("octarium-subagents-inspect").handler(encode({ requestId: "foreign", target: { ...target, ownerSessionUuid: "other" } }), f.ctx));
    assert.equal(f.calls.length, before);
    await assert.rejects(f.commands.get("octarium-subagents-inspect").handler(encode({ requestId: "huge", target, limit: 201 }), f.ctx));
  } finally { producer(); f.stop(); }
  assert.equal(f.listeners.size, 0);
});

test("replacement cancels in-flight subscriptions and ignores an old owner reply", async () => {
  const f = fixture();
  const producer = f.events.on(requestEvent, request => { if (request.method === "ping") f.reply(request, { capabilities: { runObservation: { version: 1 } } }); });
  try {
    f.handlers.get("session_start")({}, f.ctx);
    await wait(() => f.calls.some(call => call.method === "observe"));
    const pending = f.calls.find(call => call.method === "observe");
    f.handlers.get("session_start")({}, { ...f.ctx, sessionManager: { getSessionId: () => "replacement" } });
    f.reply(pending, snapshot);
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(f.widgets.length, 0);
    assert.equal(f.listeners.has(`subagents:rpc:v1:reply:${pending.requestId}`), false);
  } finally { producer(); f.stop(); }
  assert.equal(f.listeners.size, 0);
});

test("legacy producer leaves async widgets intact and refuses all-run detail queries", async () => {
  const f = fixture();
  const producer = f.events.on(requestEvent, request => f.reply(request, { capabilities: {} }));
  try {
    f.handlers.get("session_start")({}, f.ctx);
    await wait(() => f.calls.length > 0);
    await new Promise(resolve => setTimeout(resolve, 10));
    assert.equal(f.calls.some(call => call.method === "observe"), false);
    assert.equal(f.widgets.length, 0);
    assert.equal(f.notices.length, 1);
    assert.match(f.notices[0], /no negotiated incremental/);
    await assert.rejects(f.commands.get("octarium-subagents-inspect").handler(Buffer.from(JSON.stringify({ requestId: "old", target })).toString("base64url"), f.ctx));
  } finally { producer(); f.stop(); }
});

test("observation failure retracts live freshness and recovery republishes an unchanged revision", async () => {
  const f = fixture(); let fail = false;
  const producer = f.events.on(requestEvent, request => {
    if (request.method === "ping") f.reply(request, { capabilities: { runObservation: { version: 1 } } });
    if (request.method === "observe") {
      if (fail) f.events.emit(`subagents:rpc:v1:reply:${request.requestId}`, { version:1, requestId:request.requestId, method:"observe", success:false });
      else f.reply(request, snapshot);
    }
  });
  try {
    f.handlers.get("session_start")({}, f.ctx); await wait(() => f.widgets.length > 0);
    fail = true;
    await assert.rejects(f.commands.get("octarium-subagents-observe").handler("", f.ctx));
    assert.equal(f.widgets.at(-1).key, "octarium-subagents");
    assert.equal(f.widgets.at(-1).lines, undefined);
    fail = false; f.events.emit(readyEvent, { capabilities: { runObservation: { version: 1 } } });
    await wait(() => f.widgets.at(-1).lines !== undefined);
    assert.equal(JSON.parse(f.widgets.at(-1).lines[0].slice("MORINO_SUBAGENTS_JSON:".length)).revision, 1);
    f.events.emit(readyEvent, { capabilities: {} });
    assert.equal(f.widgets.at(-1).lines, undefined);
    assert.ok(f.calls.every(call => ["ping", "observe"].includes(call.method)));
  } finally { producer(); f.stop(); }
  assert.equal(f.listeners.size, 0);
});

test("explicit child control uses the exact method and stable request ID; receipt reads do not steer", async () => {
  const f = fixture();
  const controlCalls = [];
  const producer = f.events.on(requestEvent, request => {
    if (request.method === "ping") f.reply(request, { capabilities: { runObservation: { version: 1 }, observedAgentControl: { version: 1 } } });
    if (request.method === "observe") f.reply(request, snapshot);
    if (["steerObserved", "controlReceipt"].includes(request.method)) {
      controlCalls.push(request);
      f.reply(request, { version: 1, requestId: request.requestId, target: request.params.target, state: "queued" });
    }
  });
  const encode = input => Buffer.from(JSON.stringify(input)).toString("base64url");
  try {
    f.handlers.get("session_start")({}, f.ctx);
    await wait(() => f.widgets.some(widget => widget.key === "octarium-subagents"));
    const input = { requestId: "child-exact-42", target, message: " exact 😀\n", receiptOnly: false };
    await f.commands.get("octarium-subagents-steer").handler(encode(input), f.ctx);
    await f.commands.get("octarium-subagents-steer").handler(encode({ ...input, receiptOnly: true }), f.ctx);
    assert.deepEqual(controlCalls.map(call => call.method), ["steerObserved", "controlReceipt"]);
    assert.ok(controlCalls.every(call => call.requestId === input.requestId));
    assert.deepEqual(controlCalls[0].params, { target, message: input.message });
    assert.deepEqual(controlCalls[1].params, { target });
    const receipt = JSON.parse(f.widgets.find(widget => widget.key === "octarium-subagents-control" && widget.lines).lines[0].slice("MORINO_SUBAGENTS_CONTROL_JSON:".length));
    assert.deepEqual(receipt.target, target);
    assert.equal(receipt.state, "queued");
    for (const bad of [{ ...input, target: { ...target, ownerSessionUuid: "foreign" } }, { ...input, message: " " }, { ...input, message: "😀".repeat(2049) }]) {
      await assert.rejects(f.commands.get("octarium-subagents-steer").handler(encode(bad), f.ctx));
    }
    assert.equal(controlCalls.length, 2);
  } finally { producer(); f.stop(); }
  assert.equal(f.listeners.size, 0);
});

test("control capability is separate and a mismatched control reply remains unknown", async () => {
  const f = fixture();
  let controls = false, writes = 0;
  const producer = f.events.on(requestEvent, request => {
    if (request.method === "ping") f.reply(request, { capabilities: { runObservation: { version: 1 } } });
    if (request.method === "observe") f.reply(request, snapshot);
    if (request.method === "steerObserved") { writes++; f.reply(request, { version: 1, requestId: request.requestId, target: { ...target, nodeId: "wrong" }, state: "delivered" }); }
  });
  try {
    f.handlers.get("session_start")({}, f.ctx);
    await wait(() => f.widgets.length > 0);
    const input = { requestId: "uncertain-42", target, message: "draft", receiptOnly: false };
    const encoded = Buffer.from(JSON.stringify(input)).toString("base64url");
    await assert.rejects(f.commands.get("octarium-subagents-steer").handler(encoded, f.ctx));
    assert.equal(writes, 0);
    f.events.emit(readyEvent, { capabilities: { runObservation: { version: 1 }, observedAgentControl: { version: 1 } } });
    await f.commands.get("octarium-subagents-steer").handler(encoded, f.ctx);
    const receipt = JSON.parse(f.widgets.find(widget => widget.key === "octarium-subagents-control" && widget.lines).lines[0].slice("MORINO_SUBAGENTS_CONTROL_JSON:".length));
    assert.equal(receipt.state, "unknown");
    assert.deepEqual(receipt.target, target);
    assert.equal(writes, 1);
  } finally { producer(); f.stop(); }
});

test('legacy fullTree status fallback negotiates full projection; observe remains preferred', async () => {
 for (const observed of [false,true]) {
  const f=fixture();
  const producer=f.events.on(requestEvent,request=>{
   if(request.method==='ping') f.reply(request,{capabilities:{asyncStatusSnapshot:{fullTree:1},...(observed?{runObservation:{version:1}}:{})}});
   if(request.method==='observe') f.reply(request,snapshot);
   if(request.method==='status') {assert.deepEqual(request.params,{projection:'full'});f.reply(request,{asyncSnapshot:{kind:'pi-subagents.async-status-snapshot',version:1,projection:'full',runs:[],omitted:{runs:0,children:0,byteLimitExceeded:false}}});}
  });
  try {f.handlers.get('session_start')({},f.ctx);await wait(()=>f.widgets.length>0);assert.equal(f.widgets[0].key,observed?'octarium-subagents':'subagent-async');assert.equal(f.calls.some(c=>c.method==='status'),!observed);}
  finally {producer();f.stop();}
 }
});

test('full status independently deduplicates, retracts on rejection, and republishes',async()=>{
 const f=fixture();let fail=false;
 const full={kind:'pi-subagents.async-status-snapshot',version:1,projection:'full',runs:[],omitted:{runs:0,children:0,byteLimitExceeded:false}};
 const producer=f.events.on(requestEvent,request=>{
  if(request.method==='ping')f.reply(request,{capabilities:{asyncStatusSnapshot:{fullTree:1}}});
  if(request.method==='status')f.reply(request,{asyncSnapshot:fail?{projection:'full',projectionError:'overflow',version:1}:full});
 });
 try {
  f.handlers.get('session_start')({},f.ctx);await wait(()=>f.widgets.length===1);
  f.events.emit(changedEvent,{version:1,ownerSessionUuid:'owner'});await new Promise(resolve=>setTimeout(resolve,140));assert.equal(f.widgets.length,1);
  fail=true;f.events.emit(changedEvent,{version:1,ownerSessionUuid:'owner'});await wait(()=>f.widgets.length===2);assert.equal(f.widgets[1].key,'subagent-async');assert.equal(f.widgets[1].lines,undefined);
  fail=false;f.events.emit(changedEvent,{version:1,ownerSessionUuid:'owner'});await wait(()=>f.widgets.length===3);assert.ok(f.widgets[2].lines);
 }finally{producer();f.stop();}
});

test('suppressed renderer write is restored on sampler failure and capability adoption',async()=>{
 const f=fixture();let fail=false;
 const producer=f.events.on(requestEvent,r=>{if(r.method==='ping')f.reply(r,{capabilities:{asyncStatusSnapshot:{fullTree:1}}});if(r.method==='status')f.reply(r,{asyncSnapshot:fail?{projection:'full',projectionError:'overflow',version:1}:{projection:'full',version:1,runs:[]}});});
 try {
  f.handlers.get('session_start')({},f.ctx);await wait(()=>f.widgets.length===1);
  f.ctx.ui.setWidget('subagent-async',['healthy-renderer']);assert.equal(f.widgets.length,1);fail=true;
  f.events.emit(changedEvent,{version:1,ownerSessionUuid:'owner'});await new Promise(r=>setTimeout(r,150));
  assert.deepEqual(f.widgets.at(-1).lines,['healthy-renderer']);
  f.events.emit(readyEvent,{capabilities:{runObservation:{version:1}}});assert.deepEqual(f.widgets.at(-1).lines,['healthy-renderer']);
 }finally{producer();f.stop();}
});

test('renderer update during status request wins over its late reply; bridge leaves environment unchanged',async()=>{
 const f=fixture();const saved=process.env.MORINO_SUBAGENTS_FULL_TREE;
 const producer=f.events.on(requestEvent,r=>{if(r.method==='ping')f.reply(r,{capabilities:{asyncStatusSnapshot:{fullTree:1}}});});
 try {
  f.handlers.get('session_start')({},f.ctx);assert.equal(process.env.MORINO_SUBAGENTS_FULL_TREE,saved);
  await wait(()=>f.calls.some(r=>r.method==='status'));const request=f.calls.find(r=>r.method==='status');
  f.ctx.ui.setWidget('subagent-async',['healthy-newer']);
  f.reply(request,{asyncSnapshot:{projection:'full',version:1,runs:[]}});await new Promise(r=>setTimeout(r,10));
  assert.deepEqual(f.widgets.at(-1).lines,['healthy-newer']);
  f.events.emit(readyEvent,{capabilities:{runObservation:{version:1}}});assert.deepEqual(f.widgets.at(-1).lines,['healthy-newer']);
 }finally{producer();f.stop();}
 assert.deepEqual(f.widgets.at(-1).lines,['healthy-newer']);
});


test('full projection keeps completed jobs across renderer writes, refreshes and pending replies', async () => {
 const f = fixture();
 const full = { version: 1, projection: 'full', runs: [{ id: 'running', status: 'running' }, { id: 'completed', status: 'completed' }] };
 const producer = f.events.on(requestEvent, r => {
  if (r.method === 'ping') f.reply(r, { capabilities: { asyncStatusSnapshot: { fullTree: 1 } } });
 });
 try {
  f.handlers.get('session_start')({}, f.ctx);
  await wait(() => f.calls.some(r => r.method === 'status'));
  f.reply(f.calls.at(-1), { asyncSnapshot: full });
  await wait(() => f.widgets.length === 1);
  for (let n = 0; n < 3; n++) {
   const before = f.calls.filter(r => r.method === 'status').length;
   f.ctx.ui.setWidget('subagent-async', ['running-only']);
   // Renderer writes request a refresh but cannot publish their partial list.
   assert.equal(f.widgets.length, 1);
   await wait(() => f.calls.filter(r => r.method === 'status').length > before);
   const request = f.calls.at(-1);
   f.ctx.ui.setWidget('subagent-async', undefined);
   f.reply(request, { asyncSnapshot: full });
   await new Promise(resolve => setTimeout(resolve, 10));
   assert.equal(f.widgets.length, 1);
   assert.deepEqual(JSON.parse(f.widgets[0].lines[0].slice('PI_SUBAGENT_ASYNC_JSON:'.length)).runs, full.runs);
  }
 } finally { producer(); f.stop(); }
});

test('capability loss and shutdown restore renderer fallback and the original widget function', async () => {
 for (const end of ['capability', 'observation', 'shutdown']) {
  const f = fixture(), original = f.ctx.ui.setWidget;
  const producer = f.events.on(requestEvent, r => {
   if (r.method === 'ping') f.reply(r, { capabilities: { asyncStatusSnapshot: { fullTree: 1 } } });
   if (r.method === 'status') f.reply(r, { asyncSnapshot: { version: 1, projection: 'full', runs: [] } });
  });
  try {
   f.handlers.get('session_start')({}, f.ctx);
   await wait(() => f.widgets.length === 1);
   f.ctx.ui.setWidget('subagent-async', ['latest-renderer'], { placement: 'belowEditor' });
   assert.equal(f.widgets.length, 1);
   if (end === 'shutdown') f.handlers.get('session_shutdown')({}, f.ctx);
   else f.events.emit(readyEvent, { capabilities: end === 'observation' ? { runObservation: { version: 1 } } : {} });
   assert.deepEqual(f.widgets.at(-1).lines, ['latest-renderer']);
   if (end === 'shutdown') assert.equal(f.ctx.ui.setWidget, original);
   f.ctx.ui.setWidget('subagent-async', ['fallback-update']);
   assert.deepEqual(f.widgets.at(-1).lines, ['fallback-update']);
  } finally { producer(); f.stop(); }
  assert.equal(f.ctx.ui.setWidget, original);
  assert.equal(f.listeners.size, 0);
 }
});

test('full status replies cannot publish after capability revocation or session replacement', async () => {
 for (const end of ['capability', 'replacement']) {
  const f = fixture();
  const producer = f.events.on(requestEvent, r => {
   if (r.method === 'ping') f.reply(r, { capabilities: { asyncStatusSnapshot: { fullTree: 1 } } });
  });
  try {
   f.handlers.get('session_start')({}, f.ctx);
   await wait(() => f.calls.some(r => r.method === 'status'));
   const request = f.calls.find(r => r.method === 'status');
   if (end === 'capability') f.events.emit(readyEvent, { capabilities: {} });
   else f.handlers.get('session_start')({}, { ...f.ctx, sessionManager: { getSessionId: () => 'replacement' } });
   f.reply(request, { asyncSnapshot: { version: 1, projection: 'full', runs: [] } });
   await new Promise(resolve => setTimeout(resolve, 10));
   assert.equal(f.widgets.length, 0);
  } finally { producer(); f.stop(); }
 }
});


test('idle bridge never samples or rediscovers; renderer events coalesce to one refresh', async () => {
 const f = fixture();
 const full = { version: 1, projection: 'full', runs: [{ id: 'completed', status: 'completed' }] };
 const producer = f.events.on(requestEvent, r => {
  if (r.method === 'ping') f.reply(r, { capabilities: { asyncStatusSnapshot: { fullTree: 1 } } });
  if (r.method === 'status') f.reply(r, { asyncSnapshot: full });
 });
 try {
  f.handlers.get('session_start')({}, f.ctx);
  await wait(() => f.widgets.length === 1);
  f.ctx.ui.setWidget('subagent-async', ['renderer-without-completed']);
  await wait(() => f.calls.filter(r => r.method === 'status').length >= 2);
  const count = f.calls.filter(r => r.method === 'status').length;
  await new Promise(resolve => setTimeout(resolve, 1150));
  assert.equal(f.calls.filter(r => r.method === 'status').length, count);
  assert.equal(f.widgets.length, 1);
  assert.deepEqual(JSON.parse(f.widgets[0].lines[0].slice('PI_SUBAGENT_ASYNC_JSON:'.length)).runs, full.runs);
 } finally { producer(); f.stop(); }
});

test('dirty producer revision during observe remains pending and drains once; foreign/late hints are fenced', async () => {
 const f = fixture();
 const producer = f.events.on(requestEvent, request => {
  if (request.method === 'ping') f.reply(request, { capabilities: { runObservation: { version: 1 }, eventMonitoring: { version: 1, epoch: 'epoch-a' } } });
 });
 try {
  f.handlers.get('session_start')({}, f.ctx);
  await wait(() => f.calls.some(r => r.method === 'observe'));
  const first = f.calls.find(r => r.method === 'observe');
  for (let sequence = 1; sequence <= 100; sequence++) f.events.emit(changedEvent, { version: 1, ownerSessionUuid: 'owner', epoch: 'epoch-a', sequence });
  f.reply(first, snapshot);
  await wait(() => f.calls.filter(r => r.method === 'observe').length === 2);
  f.reply(f.calls.at(-1), { ...snapshot, revision: 101 });
  await wait(() => f.widgets.filter(w => w.lines).length === 2);
  for (const hint of [{ ownerSessionUuid: 'other', epoch: 'epoch-a', sequence: 102 }, { ownerSessionUuid: 'owner', epoch: 'old', sequence: 102 }, { ownerSessionUuid: 'owner', epoch: 'epoch-a', sequence: 99 }]) f.events.emit(changedEvent, { version: 1, ...hint });
  await new Promise(resolve => setTimeout(resolve, 150));
  assert.equal(f.calls.filter(r => r.method === 'observe').length, 2);
 } finally { producer(); f.stop(); }
 assert.equal(f.listeners.size, 0);
});

test('negotiated companion always publishes complete inventory; renderer animation cannot cause idle queries', async () => {
 const f = fixture();
 const full = { version: 1, projection: 'full', runs: Array.from({ length: 60 }, (_, index) => ({ id: `uncaptured-${index}`, kind: 'workflow', state: 'complete', children: [{ id: 'host', kind: 'host-step' }] })), observationCompanion: { version: 1, ownerSessionUuid: 'owner', epoch: 'epoch-a' } };
 const producer = f.events.on(requestEvent, request => {
  if (request.method === 'ping') f.reply(request, { capabilities: { runObservation: { version: 1 }, asyncStatusSnapshot: { fullTree: 1 }, eventMonitoring: { version: 1, inventory: 'full-tree', epoch: 'epoch-a' } } });
  if (request.method === 'observe') f.reply(request, snapshot);
  if (request.method === 'status') f.reply(request, { asyncSnapshot: full });
 });
 try {
  f.handlers.get('session_start')({}, f.ctx);
  await wait(() => f.widgets.some(widget => widget.key === 'subagent-async'));
  const inventory = f.widgets.find(widget => widget.key === 'subagent-async');
  assert.equal(JSON.parse(inventory.lines[0].slice('PI_SUBAGENT_ASYNC_JSON:'.length)).runs.length, 60);
  assert.ok(f.widgets.some(widget => widget.key === 'octarium-subagents'));
  const calls = f.calls.length;
  for (let index = 0; index < 20; index++) f.ctx.ui.setWidget('subagent-async', ['renderer-animation']);
  await new Promise(resolve => setTimeout(resolve, 1150)); assert.equal(f.calls.length, calls);
  full.runs.push({ id: 'new-uncaptured', state: 'running' });
  f.events.emit(changedEvent, { version: 1, ownerSessionUuid: 'owner', epoch: 'epoch-a', sequence: 1 });
  await wait(() => f.widgets.filter(widget => widget.key === 'subagent-async').length === 2);
  assert.equal(f.calls.filter(call => call.method === 'status').length, 2);
 } finally { producer(); f.stop(); }
 assert.equal(f.listeners.size, 0);
});

test('initial companion full reply wins over a renderer write while the snapshot is pending', async () => {
 const f = fixture();
 const producer = f.events.on(requestEvent, request => {
  if (request.method === 'ping') f.reply(request, { capabilities: { runObservation: { version: 1 }, asyncStatusSnapshot: { fullTree: 1 }, eventMonitoring: { version: 1, inventory: 'full-tree', epoch: 'epoch-a' } } });
  if (request.method === 'observe') f.reply(request, snapshot);
 });
 try {
  f.handlers.get('session_start')({}, f.ctx); await wait(() => f.calls.some(call => call.method === 'status'));
  const request = f.calls.find(call => call.method === 'status'); f.ctx.ui.setWidget('subagent-async', ['short-renderer']);
  f.reply(request, { asyncSnapshot: { version: 1, projection: 'full', runs: [{ id: 'all-history' }] } });
  await wait(() => f.widgets.some(widget => widget.key === 'subagent-async' && widget.lines?.[0]?.startsWith('PI_SUBAGENT_ASYNC_JSON:')));
  assert.equal(JSON.parse(f.widgets.at(-1).lines[0].slice('PI_SUBAGENT_ASYNC_JSON:'.length)).runs[0].id, 'all-history');
 } finally { producer(); f.stop(); }
});


test("exact child detail has an independent budget; inventory is still bounded", async () => {
  const f = fixture();
  let huge = false;
  const producer = f.events.on(requestEvent, request => {
    if (request.method === "ping") f.reply(request, { capabilities: { runObservation: { version: 1 } } });
    if (request.method === "observe") f.reply(request, snapshot);
    if (request.method === "inspect") f.reply(request, {
      version: 1, requestId: request.requestId, target, revision: 1,
      stream: { attempt: "attempt", sequence: 1, sessionId: "child", messages: [
        { key: "one", role: "assistant", kind: "text", text: "x".repeat(huge ? 1024 * 1024 : 100 * 1024), phase: "streaming" }
      ] }, messages: []
    });
  });
  try {
    f.handlers.get("session_start")({}, f.ctx);
    await wait(() => f.widgets.length > 0);
    const encoded = Buffer.from(JSON.stringify({ requestId: "long", target })).toString("base64url");
    await f.commands.get("octarium-subagents-inspect").handler(encoded, f.ctx);
    const detail = f.widgets.find(widget => widget.key === "octarium-subagents-inspect" && widget.lines);
    assert.ok(Buffer.byteLength(detail.lines[0]) > 64 * 1024);
    huge = true;
    await assert.rejects(f.commands.get("octarium-subagents-inspect").handler(encoded, f.ctx), /bound/);
  } finally { producer(); f.stop(); }
  assert.equal(f.listeners.size, 0);
});


test('current native inventory keeps stock omission semantics and never requests old full projection', async () => {
  const f=fixture();
  const native={kind:'pi-subagents.async-status-snapshot',version:1,generatedAt:1,
    caps:{maxRuns:20,maxChildrenPerNode:8,maxDepth:3,maxStringLength:160,maxSerializedBytes:32768},
    omitted:{runs:5,children:3,byteLimitExceeded:false},runs:[{id:'native-workflow',kind:'workflow',label:'native',state:'running'}],
    observationCompanion:{version:1,ownerSessionUuid:'owner',epoch:'epoch-a'}};
  const producer=f.events.on(requestEvent,request=>{
    if(request.method==='ping')f.reply(request,{capabilities:{runObservation:{version:1},asyncStatusSnapshot:{version:1},eventMonitoring:{version:1,inventory:'native-tree',epoch:'epoch-a'}}});
    if(request.method==='observe')f.reply(request,{...snapshot,inventoryMode:'native-tree-companion'});
    if(request.method==='status'){assert.equal(request.params,undefined);f.reply(request,{asyncSnapshot:native});}
  });
  try{
    f.handlers.get('session_start')({},f.ctx);
    await wait(()=>f.widgets.some(widget=>widget.key==='subagent-async'));
    const inventory=f.widgets.find(widget=>widget.key==='subagent-async');
    assert.deepEqual(JSON.parse(inventory.lines[0].slice('PI_SUBAGENT_ASYNC_JSON:'.length)),native);
    const count=f.calls.length;await new Promise(resolve=>setTimeout(resolve,180));assert.equal(f.calls.length,count,'no idle sampler');
    native.runs[0].state='complete';f.events.emit(changedEvent,{version:1,ownerSessionUuid:'owner',epoch:'epoch-a',sequence:1});
    await wait(()=>f.widgets.filter(widget=>widget.key==='subagent-async').length===2);
  }finally{producer();f.stop();}
  assert.equal(f.listeners.size,0);
});
