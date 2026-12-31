import { randomUUID } from "node:crypto";

const REQUEST = "subagents:rpc:v1:request";
const READY = "subagents:rpc:v1:ready";
const CHANGED = "subagents:observer:v1:changed";
const SNAPSHOT_KEY = "morino-subagents";
const DETAIL_KEY = "morino-subagents-inspect";
const CONTROL_KEY = "morino-subagents-control";
const MAX_BYTES = 64 * 1024;
const MAX_DETAIL_BYTES = 1024 * 1024;
const MAX_WATCHED_INSPECTIONS = 16;
const PLUGIN_PUSH_MIN_INTERVAL_MS = 500;
const TERMINAL_STATES = new Set([
  "complete",
  "failed",
  "partial",
  "stopped",
  "rejected",
]);
const TARGET_FIELDS = [
  "ownerSessionUuid",
  "epoch",
  "providerId",
  "runId",
  "nodeId",
];
const identityText = (value) =>
  typeof value === "string" &&
  value.length > 0 &&
  value.length <= 256 &&
  !/[\u0000-\u001f]/u.test(value);
const sameTarget = (a, b) =>
  a && b && TARGET_FIELDS.every((field) => a[field] === b[field]);
const targetWatchKey = (target) =>
  `${target.providerId}\0${target.runId}\0${target.nodeId}`;

/** Observation remains read-only; explicit child control uses a separate exact-target method. */
export default function subagentsBridge(pi, observer) {
  let current,
    generation = 0,
    capable = false,
    controlCapable = false,
    lastSource;
  let debounce,
    dirty = false,
    observePending,
    pingPending,
    fullPending,
    fullCapable = false,
    lastFullSource;
  let monitorEpoch,
    monitorSequence = -1,
    capabilityRevision = 0;
  let companion = false,
    nativeInventory = false,
    draining = false;
  let lastMonitorNotice;
  const monitorNotice = (message) => {
    if (message === lastMonitorNotice) return;
    lastMonitorNotice = message;
    if (message) current?.ui.notify?.(message, "warning");
  };
  const pending = new Map();
  const watchedInspections = new Map();
  const subscriptions = [];
  let publicSubscriptions = [];
  const subscribePublicEvents = (data) => {
    if (!Object.hasOwn(data ?? {}, "events")) return;
    for (const off of publicSubscriptions.splice(0)) off();
    const names = ["jobsChanged", "asyncStarted", "childStatus", "asyncComplete", "processTerminal"]
      .map(key => data?.events?.[key]).filter(identityText);
    for (const name of new Set(names)) publicSubscriptions.push(pi.events.on(name, refresh));
  };
  let restoreWidget,
    publishingFull = false,
    ownsFull = false,
    rendererRevision = 0,
    rendererArgs;
  const watchWidget = (ctx) => {
    const original = ctx.ui.setWidget;
    const wrapped = function (key, ...args) {
      if (key === "subagent-async") {
        if (!publishingFull) {
          rendererArgs = args;
          if (ownsFull) {
            if (!companion) refresh();
            return;
          }
          lastFullSource = undefined;
          rendererRevision++;
        }
        ownsFull = publishingFull;
      }
      return original.call(this, key, ...args);
    };
    ctx.ui.setWidget = wrapped;
    restoreWidget = () => {
      if (ctx.ui.setWidget === wrapped) ctx.ui.setWidget = original;
    };
  };
  const publishFull = (...args) => {
    publishingFull = true;
    try {
      current.ui.setWidget("subagent-async", ...args);
    } finally {
      publishingFull = false;
    }
  };
  const owner = () => current?.sessionManager.getSessionId();
  const validContext = (ctx) =>
    current &&
    ctx.mode === "rpc" &&
    ctx.sessionManager.getSessionId() === owner();
  const request = (method, params, controlRequestId) =>
    new Promise((resolve, reject) => {
      if (!current) {
        reject(new Error("Subagent observation is not attached."));
        return;
      }
      if (pending.size >= 4) {
        reject(new Error("Subagent query capacity reached."));
        return;
      }
      const requestId = controlRequestId ?? `morino-observe-${randomUUID()}`;
      if (pending.has(requestId)) {
        reject(new Error("Child request is already pending."));
        return;
      }
      const lease = generation;
      let off, timer;
      const finish = (error, data) => {
        if (!pending.delete(requestId)) return;
        off?.();
        clearTimeout(timer);
        if (error) reject(error);
        else resolve(data);
      };
      pending.set(requestId, {
        cancel: () => finish(new Error("Subagent observation was replaced.")),
      });
      off = pi.events.on(`subagents:rpc:v1:reply:${requestId}`, (reply) => {
        if (
          lease !== generation ||
          reply?.version !== 1 ||
          reply.requestId !== requestId ||
          reply.method !== method
        )
          return;
        if (!reply.success) {
          finish(new Error("Subagent producer refused the query."));
          return;
        }
        if (
          method === "inspect" &&
          (reply.data?.requestId !== requestId ||
            !sameTarget(reply.data.target, params.target))
        ) {
          finish(new Error("Subagent inspection identity does not match."));
          return;
        }
        if (
          (method === "steerObserved" || method === "controlReceipt") &&
          (reply.data?.version !== 1 ||
            reply.data.requestId !== requestId ||
            !sameTarget(reply.data.target, params.target) ||
            !["queued", "delivered", "refused", "unknown"].includes(
              reply.data.state,
            ))
        ) {
          finish(new Error("Child control receipt identity does not match."));
          return;
        }
        finish(undefined, reply.data);
      });
      timer = setTimeout(
        () => finish(new Error("Subagent observation timed out.")),
        2000,
      );
      timer.unref?.();
      try {
        pi.events.emit(REQUEST, {
          version: 1,
          requestId,
          method,
          ...(params ? { params } : {}),
        });
      } catch {
        finish(new Error("Subagent observation transport is unavailable."));
      }
    });
  const wire = (key, prefix, data) => {
    const source = JSON.stringify(data);
    if (
      Buffer.byteLength(source) >
      (key === DETAIL_KEY ? MAX_DETAIL_BYTES : MAX_BYTES)
    )
      throw new Error("Subagent reply exceeds the transport bound.");
    current.ui.setWidget(key, [`${prefix}${source}`]);
    return source;
  };
  const retract = () => {
    if (!current || lastSource === undefined) return;
    try {
      current.ui.setWidget(SNAPSHOT_KEY, undefined);
    } finally {
      lastSource = undefined;
    }
  };
  const observe = () => {
    if (!current || !capable || observePending) return observePending;
    const lease = generation,
      expectedOwner = owner(),
      capabilityAtRequest = capabilityRevision;
    const operation = (observer?.available()
      ? Promise.resolve().then(() => observer.snapshot())
      : request("observe"))
      .then((snapshot) => {
        if (
          lease !== generation ||
          expectedOwner !== owner() ||
          capabilityAtRequest !== capabilityRevision ||
          !capable
        )
          return;
        if (
          snapshot?.version !== 1 ||
          snapshot.ownerSessionUuid !== expectedOwner ||
          !identityText(snapshot.epoch) ||
          !Number.isSafeInteger(snapshot.revision) ||
          snapshot.revision < 0 ||
          !Array.isArray(snapshot.roots)
        ) {
          throw new Error(
            "Subagent observation ownership or version is invalid.",
          );
        }
        const data = { ...snapshot, kind: "morino.subagents.snapshot" };
        const source = JSON.stringify(data);
        if (source === lastSource) return;
        wire(SNAPSHOT_KEY, "MORINO_SUBAGENTS_JSON:", data);
        lastSource = source;
      })
      .catch((error) => {
        if (
          lease === generation &&
          expectedOwner === owner() &&
          capabilityAtRequest === capabilityRevision
        ) {
          capable = false;
          retract();
          monitorNotice(
            "Subagent monitoring disconnected. Retained output remains available; use Refresh to reconnect.",
          );
        }
        throw error;
      })
      .finally(() => {
        if (observePending === operation) {
          observePending = undefined;
          if (dirty && capable && !draining) refresh();
        }
      });
    observePending = operation;
    return operation;
  };
  const retractFull = () => {
    if (current && ownsFull && lastFullSource !== undefined)
      publishFull(...(rendererArgs ?? [undefined]));
    ownsFull = false;
    lastFullSource = undefined;
  };
  const fullStatus = () => {
    if (!current || (capable && !companion) || !fullCapable || fullPending)
      return fullPending;
    const lease = generation,
      expectedOwner = owner(),
      rendererAtRequest = rendererRevision,
      capabilityAtRequest = capabilityRevision;
    const operation = request(
      "status",
      nativeInventory ? undefined : { projection: "full" },
    )
      .then((data) => {
        if (
          lease !== generation ||
          expectedOwner !== owner() ||
          capabilityAtRequest !== capabilityRevision ||
          (capable && !companion) ||
          !fullCapable ||
          (!companion && rendererAtRequest !== rendererRevision)
        )
          return;
        const snapshot = data?.asyncSnapshot;
        if (
          snapshot?.version !== 1 ||
          snapshot.projectionError ||
          (nativeInventory
            ? snapshot.projection !== undefined ||
              snapshot.kind !== "pi-subagents.async-status-snapshot" ||
              !Array.isArray(snapshot.runs)
            : snapshot.projection !== "full")
        )
          throw new Error("Invalid inventory snapshot");
        const source = JSON.stringify(snapshot);
        if (
          Buffer.byteLength(source) >
          (nativeInventory ? MAX_BYTES : 4 * 1024 * 1024)
        )
          throw new Error("Inventory snapshot exceeds transport bound");
        if (source !== lastFullSource)
          publishFull([`PI_SUBAGENT_ASYNC_JSON:${source}`]);
        lastFullSource = source;
      })
      .catch(() => {
        if (
          lease === generation &&
          expectedOwner === owner() &&
          capabilityAtRequest === capabilityRevision
        )
          retractFull();
      })
      .finally(() => {
        if (fullPending === operation) {
          fullPending = undefined;
          if (dirty && fullCapable && !draining) refresh();
        }
      });
    fullPending = operation;
    return operation;
  };
  const emitDetail = (reply) => {
    wire(DETAIL_KEY, "MORINO_SUBAGENTS_INSPECT_JSON:", reply);
    current.ui.setWidget(DETAIL_KEY, undefined);
  };
  const buildInspectionData = async (input) => {
    const captured =
      observer?.available() && input.target.providerId === "pi-session-observer";
    const detail = captured
      ? observer.inspect({
          requestId: input.requestId,
          target: input.target,
          limit: input.limit,
        })
      : await request("inspect", { target: input.target, limit: input.limit });
    const snapRoot = captured
      ? observer
          .snapshot?.()
          ?.roots?.find((root) => sameTarget(root.identity, input.target))
      : undefined;
    const reply = {
      ...detail,
      kind: "morino.subagents.inspect-reply",
      // Morino renders child evidence only from its own capture. A plugin
      // reply describes status; its preview text is never a conversation.
      producer: captured ? "capture" : "plugin",
      nodeKind: detail.kind,
      requestId: input.requestId,
    };
    const isTerminalDisconnected = captured
      ? TERMINAL_STATES.has(detail.status) &&
        snapRoot?.freshness === "disconnected"
      : TERMINAL_STATES.has(detail.status);
    const signature = captured
      ? `${detail.stream?.sequence ?? ""}|${detail.status ?? ""}|${snapRoot?.freshness ?? ""}|${detail.stream?.messages?.length ?? 0}|${detail.history?.entries?.length ?? 0}|${detail.error?.code ?? ""}`
      : JSON.stringify({
          status: reply.status,
          fields: reply.fields,
          messages: reply.messages,
          transcript: reply.transcript,
          finalOutput: reply.finalOutput,
          error: reply.error,
        });
    return { reply, captured, isTerminalDisconnected, signature };
  };
  const pushWatchedInspections = async (lease, capabilityAtRequest) => {
    if (
      !current ||
      !capable ||
      watchedInspections.size === 0 ||
      lease !== generation ||
      capabilityAtRequest !== capabilityRevision
    )
      return;
    const entries = [...watchedInspections.entries()];
    for (const [requestId, watch] of entries) {
      if (
        lease !== generation ||
        capabilityAtRequest !== capabilityRevision ||
        !current ||
        !capable
      )
        return;
      if (!watchedInspections.has(requestId)) continue;
      if (watch.request.target.ownerSessionUuid !== owner()) {
        watchedInspections.delete(requestId);
        continue;
      }
      const isCapture =
        observer?.available() &&
        watch.request.target.providerId === "pi-session-observer";
      if (
        !isCapture &&
        Date.now() - watch.lastPluginPushAt < PLUGIN_PUSH_MIN_INTERVAL_MS
      )
        continue;
      let built;
      try {
        built = await buildInspectionData(watch.request);
      } catch {
        watchedInspections.delete(requestId);
        continue;
      }
      if (
        lease !== generation ||
        capabilityAtRequest !== capabilityRevision ||
        !current ||
        !capable ||
        !watchedInspections.has(requestId)
      )
        continue;
      if (built.reply.error?.code === "not_found") {
        watchedInspections.delete(requestId);
        continue;
      }
      if (built.signature !== watch.lastSignature) {
        watch.lastSignature = built.signature;
        if (!built.captured) watch.lastPluginPushAt = Date.now();
        try {
          emitDetail(built.reply);
        } catch {
          watchedInspections.delete(requestId);
          continue;
        }
      }
      if (built.isTerminalDisconnected) {
        watchedInspections.delete(requestId);
      }
    }
  };
  const refresh = () => {
    dirty = true;
    if (!current || debounce || observePending || fullPending || draining)
      return;
    debounce = setTimeout(async () => {
      debounce = undefined;
      const lease = generation;
      const capabilityAtRequest = capabilityRevision;
      draining = true;
      try {
        dirty = false;
        if (capable) await observe()?.catch(() => {});
        if (lease !== generation) return;
        if (!capable || companion) await fullStatus();
        if (lease !== generation) return;
        await pushWatchedInspections(lease, capabilityAtRequest);
      } finally {
        if (lease === generation) {
          draining = false;
          if (dirty && current) refresh();
        }
      }
    }, 100);
    debounce.unref?.();
  };
  const adoptCapability = (data) => {
    if (data?.session?.sessionId && data.session.sessionId !== owner()) return;
    capabilityRevision++;
    subscribePublicEvents(data);
    const nextEpoch = data?.capabilities?.eventMonitoring?.epoch;
    if (nextEpoch !== monitorEpoch) {
      monitorEpoch = nextEpoch;
      monitorSequence = -1;
    }
    const independent = !!observer?.available();
    capable = independent || data?.capabilities?.runObservation?.version === 1;
    controlCapable = !independent && data?.capabilities?.observedAgentControl?.version === 1;
    nativeInventory =
      data?.capabilities?.asyncStatusSnapshot?.version === 1 &&
      data?.capabilities?.asyncStatusSnapshot?.fullTree !== 1;
    fullCapable = nativeInventory || data?.capabilities?.asyncStatusSnapshot?.fullTree === 1;
    companion = independent || nativeInventory ||
      data?.capabilities?.eventMonitoring?.inventory === "full-tree";
    monitorNotice(independent || data?.capabilities?.eventMonitoring?.version === 1
      ? undefined
      : observer?.limitation?.() ?? "This producer has no negotiated incremental subagent monitoring. Native inventory remains available when supported; exact live metadata requires an observer extension.");
    if ((capable && !companion) || !fullCapable) retractFull();
    if (!capable) {
      watchedInspections.clear();
      retract();
    }
    if (capable || fullCapable) refresh();
  };
  const discover = () => {
    if (!current || pingPending) return pingPending;
    const lease = generation;
    const operation = request("ping")
      .then((data) => {
        if (lease === generation) adoptCapability(data);
      })
      .catch(() => {
        if (lease === generation) {
          if (observer?.available()) adoptCapability({});
          else monitorNotice(observer?.limitation?.() ??
            "Subagent monitoring transport is unavailable. Use Refresh to reconnect.",
          );
        }
      })
      .finally(() => {
        if (pingPending === operation) pingPending = undefined;
      });
    pingPending = operation;
    return operation;
  };
  const stop = () => {
    try {
      retract();
      retractFull();
    } catch {
      /* Cleanup still revokes every subscription. */
    }
    restoreWidget?.();
    restoreWidget = undefined;
    ownsFull = false;
    rendererArgs = undefined;
    generation++;
    clearTimeout(debounce);
    debounce = undefined;
    dirty = false;
    companion = false;
    nativeInventory = false;
    draining = false;
    monitorEpoch = undefined;
    monitorSequence = -1;
    lastMonitorNotice = undefined;
    capabilityRevision++;
    for (const subscription of [...subscriptions.splice(0), ...publicSubscriptions.splice(0)]) subscription();
    for (const query of [...pending.values()]) query.cancel();
    watchedInspections.clear();
    observePending = undefined;
    pingPending = undefined;
    fullPending = undefined;
    fullCapable = false;
    current = undefined;
    capable = false;
    controlCapable = false;
    lastSource = undefined;
  };
  pi.on("session_start", (_event, ctx) => {
    stop();
    if (ctx.mode !== "rpc") return;
    current = ctx;
    watchWidget(ctx);
    subscriptions.push(pi.events.on(READY, adoptCapability));
    if (observer) {
      subscriptions.push(observer.subscribe(() => {
        if (current && observer.available()) { capable = true; companion = true; refresh(); }
      }));
      if (observer.available()) { capable = true; companion = true; refresh(); }
    }
    subscriptions.push(
      pi.events.on(CHANGED, (hint) => {
        if (hint?.version !== 1 || hint.ownerSessionUuid !== owner()) return;
        if (monitorEpoch !== undefined) {
          if (
            hint.epoch !== monitorEpoch ||
            !Number.isSafeInteger(hint.sequence) ||
            hint.sequence < 0 ||
            hint.sequence <= monitorSequence
          )
            return;
          monitorSequence = hint.sequence;
        }
        refresh();
      }),
    );
    discover();
  });
  pi.on("session_shutdown", stop);
  pi.registerCommand("morino-subagents-observe", {
    description: "Read current subagent observations without starting work",
    handler: async (_args, ctx) => {
      if (!validContext(ctx))
        throw new Error("All-run subagent observation is unavailable.");
      await discover();
      if (!capable && !fullCapable)
        throw new Error(
          "Subagent monitoring is unavailable; check extension availability, then Refresh.",
        );
      if (capable) await observe();
      if (!capable || companion) await fullStatus();
    },
  });
  pi.registerCommand("morino-subagents-inspect", {
    description: "Read the exact selected subagent target",
    handler: async (encoded, ctx) => {
      if (!validContext(ctx))
        throw new Error("All-run subagent observation is unavailable.");
      if (!capable) await discover();
      if (!capable)
        throw new Error(
          "Event-driven subagent observation is unavailable; manual Refresh requires a compatible producer.",
        );
      if (
        typeof encoded !== "string" ||
        encoded.length > 8192 ||
        !/^[A-Za-z0-9_-]+$/u.test(encoded)
      )
        throw new Error("Invalid inspection encoding.");
      const decoded = Buffer.from(encoded, "base64url");
      if (decoded.length > 4096 || decoded.toString("base64url") !== encoded)
        throw new Error("Invalid inspection encoding.");
      let input;
      try {
        input = JSON.parse(decoded.toString("utf8"));
      } catch {
        throw new Error("Invalid inspection JSON.");
      }
      if (
        !input ||
        Object.keys(input).some(
          (key) => !["requestId", "target", "limit"].includes(key),
        ) ||
        !identityText(input.requestId) ||
        !input.target ||
        Object.keys(input.target).some((key) => !TARGET_FIELDS.includes(key)) ||
        !TARGET_FIELDS.every((field) => identityText(input.target[field])) ||
        input.target.ownerSessionUuid !== owner()
      )
        throw new Error("Invalid inspection target.");
      const limit = input.limit ?? 100;
      if (!Number.isInteger(limit) || limit < 1 || limit > 200)
        throw new Error("Invalid inspection limit.");
      const lease = generation,
        capabilityAtRequest = capabilityRevision;
      const normalized = {
        requestId: input.requestId,
        target: input.target,
        limit,
      };
      const { reply, isTerminalDisconnected, signature } =
        await buildInspectionData(normalized);
      if (
        lease !== generation ||
        capabilityAtRequest !== capabilityRevision ||
        !capable
      )
        return;
      emitDetail(reply);
      if (reply.error?.code !== "not_found" && !isTerminalDisconnected) {
        const targetKey = targetWatchKey(normalized.target);
        for (const [existingId, existing] of watchedInspections) {
          if (existing.targetKey === targetKey) {
            watchedInspections.delete(existingId);
          }
        }
        while (watchedInspections.size >= MAX_WATCHED_INSPECTIONS) {
          const oldest = watchedInspections.keys().next().value;
          if (oldest === undefined) break;
          watchedInspections.delete(oldest);
        }
        watchedInspections.set(normalized.requestId, {
          request: normalized,
          targetKey,
          lastSignature: signature,
          lastPluginPushAt: Date.now(),
        });
      }
    },
  });
  pi.registerCommand("morino-subagents-uninspect", {
    description: "Stop live updates for a previously inspected subagent request",
    handler: async (rawArgs, ctx) => {
      if (!validContext(ctx) || typeof rawArgs !== "string") return;
      const trimmed = rawArgs.trim();
      if (!trimmed) return;
      if (/^[A-Za-z0-9_-]{1,128}$/u.test(trimmed)) {
        watchedInspections.delete(trimmed);
        return;
      }
      if (trimmed.length <= 2048 && /^[A-Za-z0-9_-]+$/u.test(trimmed)) {
        try {
          const decoded = JSON.parse(
            Buffer.from(trimmed, "base64url").toString("utf8"),
          );
          if (identityText(decoded?.requestId)) {
            watchedInspections.delete(decoded.requestId);
          }
        } catch {}
      }
    },
  });
  pi.registerCommand("morino-subagents-steer", {
    description:
      "Steer one exact existing child, or read its retained delivery receipt",
    handler: async (encoded, ctx) => {
      if (!validContext(ctx) || !capable || !controlCapable)
        throw new Error("Exact child steering is unavailable.");
      if (
        typeof encoded !== "string" ||
        encoded.length > 32768 ||
        !/^[A-Za-z0-9_-]+$/u.test(encoded)
      )
        throw new Error("Invalid child control encoding.");
      const bytes = Buffer.from(encoded, "base64url");
      if (bytes.length > 24 * 1024 || bytes.toString("base64url") !== encoded)
        throw new Error("Invalid child control encoding.");
      let input;
      try {
        input = JSON.parse(bytes.toString("utf8"));
      } catch {
        throw new Error("Invalid child control JSON.");
      }
      if (
        !input ||
        Object.keys(input).some(
          (key) =>
            !["requestId", "target", "message", "receiptOnly"].includes(key),
        ) ||
        typeof input.requestId !== "string" ||
        !/^[A-Za-z0-9_-]{1,128}$/.test(input.requestId) ||
        !input.target ||
        Object.keys(input.target).some((key) => !TARGET_FIELDS.includes(key)) ||
        !TARGET_FIELDS.every((field) => identityText(input.target[field])) ||
        input.target.ownerSessionUuid !== owner() ||
        typeof input.message !== "string" ||
        Buffer.byteLength(input.message) > 8192 ||
        typeof input.receiptOnly !== "boolean" ||
        (!input.receiptOnly && !input.message.trim())
      )
        throw new Error("Invalid exact child control request.");
      const lease = generation,
        capabilityAtRequest = capabilityRevision;
      let receipt;
      try {
        receipt = await request(
          input.receiptOnly ? "controlReceipt" : "steerObserved",
          {
            target: input.target,
            ...(!input.receiptOnly ? { message: input.message } : {}),
          },
          input.requestId,
        );
      } catch {
        receipt = {
          version: 1,
          requestId: input.requestId,
          target: input.target,
          state: "unknown",
          reason:
            "Child delivery could not be confirmed; check its receipt before sending again.",
        };
      }
      if (
        lease !== generation ||
        capabilityAtRequest !== capabilityRevision ||
        !capable ||
        !controlCapable
      )
        return;
      wire(CONTROL_KEY, "MORINO_SUBAGENTS_CONTROL_JSON:", {
        ...receipt,
        kind: "morino.subagents.control-reply",
      });
      current.ui.setWidget(CONTROL_KEY, undefined);
    },
  });
}
