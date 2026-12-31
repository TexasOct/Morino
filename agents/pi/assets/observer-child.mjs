import { createConnection } from "node:net";
import { randomUUID } from "node:crypto";

const MAX_FRAME = 512 * 1024;
const MAX_HISTORY = 256 * 1024;
const MAX_MESSAGE = 128 * 1024;
const bytes = (value) => Buffer.byteLength(JSON.stringify(value));

/** One bounded latest frame survives backpressure and a bounded graceful close. */
export function latestWriter(connection) {
  let pending,
    blocked = false,
    closing = false,
    ended = false,
    closeTask;
  const drain = () => {
    if (ended || connection.destroyed || !connection.writable || blocked)
      return;
    if (pending !== undefined) {
      const source = pending;
      pending = undefined;
      try {
        blocked = !connection.write(source);
      } catch {
        connection.destroy();
        return;
      }
    }
    if (closing && pending === undefined) {
      ended = true;
      connection.end();
    }
  };
  connection.on("drain", () => {
    blocked = false;
    drain();
  });
  connection.on("connect", drain);
  return {
    push(source) {
      if (!closing && !ended) {
        pending = source;
        drain();
      }
    },
    close() {
      if (closeTask) return closeTask;
      closeTask = new Promise((resolve) => {
        if (connection.destroyed) {
          resolve();
          return;
        }
        // This referenced deadline and returned promise are intentional: native
        // runners may explicitly exit immediately after awaited shutdown hooks.
        const deadline = setTimeout(() => {
          connection.destroy();
          resolve();
        }, 200);
        connection.once("close", () => {
          clearTimeout(deadline);
          resolve();
        });
        closing = true;
        drain();
      });
      return closeTask;
    },
  };
}

/** Observe this Pi session only. No plugin imports, model messages or controls. */
export default function childObserver(pi, grant) {
  let socket,
    current,
    timer,
    sequence = 0,
    capture,
    messageSequence = 0,
    assistantKey;
  let state = "queued",
    live = new Map(),
    history,
    label,
    promptText,
    startedAt,
    endedAt,
    turnCount = 0,
    toolCount = 0,
    omitted = false,
    writer;
  const lost = new Map(),
    completedTools = new Map(),
    activeTools = new Map();
  const displayText = (value, maxChars = 160) => {
    if (typeof value !== "string") return undefined;
    const first = value.trim().split(/\r?\n/, 1)[0]?.trim();
    if (!first) return undefined;
    const chars = [...first];
    if (chars.length <= maxChars) return first;
    return `${chars.slice(0, Math.max(1, maxChars - 1)).join("").trimEnd()}…`;
  };
  const parseMachineSessionName = (value) => {
    if (typeof value !== "string") return { machine: false, role: undefined };
    const trimmed = value.trim();
    if (!trimmed) return { machine: false, role: undefined };
    let match = trimmed.match(
      /^subagent-([a-z0-9._-]+)-[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(?:-[a-z0-9._-]+)?$/i,
    );
    if (match) return { machine: true, role: match[1] };
    match = trimmed.match(
      /^subagent-([a-z0-9._-]+)-[0-9a-f]{8,}(?:-[a-z0-9._-]+)?$/i,
    );
    if (match) return { machine: true, role: match[1] };
    if (
      /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(trimmed) ||
      /^(?:run|agent|session|thread|child|task)[-_][0-9a-f]{6,}$/i.test(trimmed)
    ) {
      return { machine: true, role: undefined };
    }
    return { machine: false, role: undefined };
  };
  const extractPromptTitle = (text) => {
    if (typeof text !== "string") return undefined;
    for (const raw of text.split(/\r?\n/)) {
      const trimmed = raw.trim();
      if (!trimmed || /^<[a-zA-Z0-9_:-]+>$/.test(trimmed)) continue;
      const cleaned = trimmed
        .replace(/^(?:#{1,6}|>|[-*+])\s+/, "")
        .replace(/\s+/g, " ")
        .trim();
      if (cleaned) return displayText(cleaned, 80);
    }
    return undefined;
  };
  const resolveLabel = (sessionName, rawPrompt, fallback) => {
    const parsed = parseMachineSessionName(sessionName);
    const humanName = !parsed.machine ? displayText(sessionName, 160) : undefined;
    if (humanName) return humanName;
    const excerpt = extractPromptTitle(rawPrompt);
    const role = parsed.role;
    if (role && excerpt) {
      if (excerpt.toLowerCase().startsWith(role.toLowerCase())) {
        return displayText(excerpt, 80);
      }
      return displayText(`${role}: ${excerpt}`, 80);
    }
    if (excerpt) return displayText(excerpt, 80);
    if (role) return displayText(role, 80);
    return fallback;
  };
  const classifyTerminalState = (extraMessages) => {
    let lastAssistant;
    if (Array.isArray(extraMessages)) {
      for (let index = extraMessages.length - 1; index >= 0; index--) {
        if (extraMessages[index]?.role === "assistant") {
          lastAssistant = extraMessages[index];
          break;
        }
      }
    }
    if (!lastAssistant && Array.isArray(history?.entries)) {
      for (let index = history.entries.length - 1; index >= 0; index--) {
        const entry = history.entries[index];
        if (entry?.type === "message" && entry.message?.role === "assistant") {
          lastAssistant = entry.message;
          break;
        }
      }
    }
    if (!lastAssistant) return undefined;
    if (
      lastAssistant.stopReason === "error" ||
      (typeof lastAssistant.errorMessage === "string" &&
        lastAssistant.errorMessage.trim().length > 0)
    ) {
      return "failed";
    }
    if (lastAssistant.stopReason === "aborted") {
      return "stopped";
    }
    if (
      lastAssistant.stopReason !== "toolUse" &&
      lastAssistant.stopReason !== "pending"
    ) {
      return "complete";
    }
    return undefined;
  };
  const loss = (key, canonicalId) => {
    if (lost.has(key) || lost.size < 200) lost.set(key, canonicalId);
    else omitted = true;
  };
  const on = (name, handler) =>
    pi.on(name, async (event, ctx) => {
      // Optional diagnostics must never veto model/execution lifecycle hooks.
      try {
        if (current && name !== "session_start" && ctx) current = ctx;
        await handler(event, ctx);
      } catch {
        omitted = true;
      }
    });
  const snapshotHistory = () => {
    const entries = current.sessionManager.getBranch();
    // Presentation comes from this session, never a guessed plugin task link.
    const prompt = entries.find(
      (entry) => entry.type === "message" && entry.message?.role === "user",
    )?.message.content;
    const extracted = typeof prompt === "string" ? prompt : prompt
      ?.filter((block) => block.type === "text")
      .map((block) => block.text).join("\n");
    if (extracted && extracted.trim()) promptText = extracted;
    label = resolveLabel(current.sessionManager.getSessionName?.(), promptText, label);
    const selected = [];
    let size = 0,
      earlier = false;
    for (let index = entries.length - 1; index >= 0; index--) {
      const entry = structuredClone(entries[index]),
        length = bytes(entry);
      if (selected.length >= 200 || size + length > MAX_HISTORY) {
        earlier = true;
        break;
      }
      size += length;
      selected.unshift(entry);
    }
    history = {
      version: 1,
      sessionId: current.sessionManager.getSessionId(),
      leafId: current.sessionManager.getLeafId(),
      entries: selected,
      truncated: {
        earlier,
        oversizedRecords: 0,
        malformedRecords: 0,
        partialRecords: 0,
      },
    };
    const committed = new Set(selected.map((entry) => entry.id));
    for (const [key, id] of lost) if (id && committed.has(id)) lost.delete(key);
  };
  const runtimeMetadata = () => {
    let model, thinking, usage;
    // These are public child-context reads. Failure leaves a fact unknown and
    // must not suppress the rest of the conversation's observation frame.
    try { model = current.model; } catch {}
    try { thinking = pi.getThinkingLevel?.(); } catch {}
    try { usage = current.getContextUsage?.(); } catch {}
    const text = (value) => typeof value === "string" && value.length > 0 &&
      [...value].length <= 256 ? value : null;
    const count = (value) => Number.isSafeInteger(value) && value >= 0 ? value : null;
    return {
      model: text(model?.id),
      provider: text(model?.provider),
      thinking: text(thinking),
      contextTokens: count(usage?.tokens),
      contextWindow: count(usage?.contextWindow),
    };
  };
  const flush = () => {
    clearTimeout(timer);
    timer = undefined;
    if (!current) return;
    const frame = {
      version: 1,
      token: grant.token,
      owner: grant.owner,
      capture,
      sessionId: current.sessionManager.getSessionId(),
      sequence: ++sequence,
      state,
      label: resolveLabel(current.sessionManager.getSessionName?.(), promptText, label),
      currentTool: [...activeTools.values()].at(-1),
      ...(startedAt !== undefined ? { startedAt } : {}),
      ...(endedAt !== undefined ? { endedAt } : {}),
      turnCount,
      toolCount,
      metadata: runtimeMetadata(),
      history,
      messages: [...live.values()],
      ...(omitted || lost.size
        ? {
            contentLoss: {
              canonicalIds: [...new Set([...lost.values()].filter(Boolean))],
              unidentified: omitted || [...lost.values()].some((id) => !id),
            },
          }
        : {}),
    };
    let source = JSON.stringify(frame);
    if (Buffer.byteLength(source) > MAX_FRAME) {
      frame.messages = [];
      frame.contentLoss = { canonicalIds: [], unidentified: true };
      source = JSON.stringify(frame);
    }
    // At most one pending absolute snapshot, plus the socket's bounded queue.
    if (Buffer.byteLength(source) <= MAX_FRAME) writer?.push(source + "\n");
  };
  const schedule = () => {
    if (!timer) {
      timer = setTimeout(() => {
        try {
          flush();
        } catch {
          omitted = true;
        }
      }, 40);
      timer.unref?.();
    }
  };
  const retain = (key, value) => {
    // Map insertion order is recency, not first-seen order. Never evict an
    // active assistant merely because tools updated after its first delta.
    lost.delete(key);
    live.delete(key);
    live.set(key, value);
    const committed = new Set(history?.entries.map((entry) => entry.id));
    while (live.size > 32 || bytes([...live.values()]) > MAX_HISTORY) {
      const reconciled = [...live].find(
        ([id, slot]) =>
          id !== key && slot.canonicalId && committed.has(slot.canonicalId),
      );
      const evicted = reconciled?.[0] ?? live.keys().next().value;
      const slot = live.get(evicted);
      live.delete(evicted);
      if (!slot?.canonicalId || !committed.has(slot.canonicalId))
        loss(evicted, slot?.canonicalId);
    }
  };
  const message = (key, value, phase, canonicalId) => {
    const rawMessage = structuredClone(value);
    if (bytes(rawMessage) > MAX_MESSAGE) {
      loss(key, canonicalId);
      live.delete(key);
      return;
    }
    const text =
      typeof value.content === "string"
        ? value.content
        : (value.content ?? [])
            .filter(
              (block) => block.type === "text" || block.type === "thinking",
            )
            .map((block) => block.text ?? block.thinking ?? "")
            .join("\n");
    retain(key, {
      key,
      role: value.role,
      kind: value.role === "toolResult" ? "toolResult" : "text",
      text,
      phase,
      rawMessage,
      ...(value.role === "toolResult"
        ? {
            toolCallId: value.toolCallId,
            name: value.toolName,
            isError: !!value.isError,
          }
        : {}),
      ...(canonicalId ? { canonicalId } : {}),
    });
  };
  const stop = () => {
    clearTimeout(timer);
    timer = undefined;
    if (current) {
      activeTools.clear();
      try {
        snapshotHistory();
      } catch {}
      if (state === "running" || state === "queued") {
        state = classifyTerminalState() ?? "stopped";
        endedAt ??= Date.now();
      }
      try {
        flush();
      } catch {}
    }
    // The connection-local writer retains its final pending frame even after
    // a new session has replaced these closure variables.
    const closed = writer?.close();
    writer = undefined;
    socket = undefined;
    current = undefined;
    live.clear();
    history = undefined;
    return closed;
  };
  on("session_start", async (_event, ctx) => {
    await stop();
    if (!grant?.endpoint || !grant?.token || !grant?.owner) return;
    current = ctx;
    capture = randomUUID();
    sequence = 0;
    messageSequence = 0;
    assistantKey = undefined;
    label = undefined;
    promptText = undefined;
    state = "queued";
    startedAt = Date.now();
    endedAt = undefined;
    turnCount = 0;
    toolCount = 0;
    omitted = false;
    lost.clear();
    completedTools.clear();
    activeTools.clear();
    snapshotHistory();
    const connection = createConnection(grant.endpoint);
    socket = connection;
    writer = latestWriter(connection);
    connection.unref();
    connection.on("error", () => connection.destroy());
    connection.on("connect", () => {
      if (socket === connection) {
        try {
          flush();
        } catch {}
      }
    });
  });
  on("agent_start", () => {
    if (current) {
      state = "running";
      startedAt ??= Date.now();
      endedAt = undefined;
      snapshotHistory();
      schedule();
    }
  });
  on("model_select", () => { if (current) schedule(); });
  on("session_compact", () => { if (current) schedule(); });
  on("message_start", (event) => {
    if (current && event.message.role === "assistant") {
      // User message_end precedes persistence. At assistant start its prompt
      // is committed, while this assistant has not entered history yet. Later
      // frame sends must not publish it again without a turn_end receipt.
      if (state === "queued") state = "running";
      snapshotHistory();
      assistantKey = `assistant:${++messageSequence}`;
      schedule();
    }
  });
  on("message_update", (event) => {
    if (current) {
      assistantKey ??= `assistant:${++messageSequence}`;
      message(assistantKey, event.message, "streaming");
      schedule();
    }
  });
  on("message_end", (event) => {
    if (current && event.message.role === "assistant") {
      assistantKey ??= `assistant:${++messageSequence}`;
      message(assistantKey, event.message, "complete");
      schedule();
    }
  });
  on("tool_execution_start", (event) => {
    if (!current) return;
    if (state === "queued") state = "running";
    toolCount += 1;
    activeTools.set(event.toolCallId, displayText(event.toolName));
    schedule();
  });
  on("tool_execution_end", (event) => {
    if (!current) return;
    activeTools.delete(event.toolCallId);
    schedule();
  });
  on("tool_execution_update", (event) => {
    if (!current || completedTools.has(event.toolCallId)) return;
    const toolEvent = structuredClone(event);
    if (bytes(toolEvent) > MAX_MESSAGE) {
      loss(`tool:${event.toolCallId}`);
      return;
    }
    retain(`tool:${event.toolCallId}`, {
      key: `tool:${event.toolCallId}`,
      role: "toolResult",
      kind: "toolResult",
      text: "",
      phase: "streaming",
      toolCallId: event.toolCallId,
      name: event.toolName,
      toolEvent,
    });
    schedule();
  });
  on("turn_end", (event) => {
    if (!current) return;
    turnCount += 1;
    // Public persistence receipts, never text/time/object matching. Use the
    // actual committed envelope, including changes made by other extensions.
    const committed = new Map(
      current.sessionManager.getBranch().map((entry) => [entry.id, entry]),
    );
    const assistant = committed.get(event.messageEntryId);
    if (
      assistant?.type === "message" &&
      assistant.message?.role === "assistant"
    ) {
      assistantKey ??= `assistant:${++messageSequence}`;
      message(assistantKey, assistant.message, "complete", assistant.id);
    }
    // Receipt arrays may omit unresolved results. Materialize each actual
    // receipt-backed result, even if the parallel event omits its result body.
    for (const id of event.toolResultEntryIds ?? []) {
      const entry = committed.get(id);
      if (entry?.type === "message" && entry.message?.role === "toolResult") {
        const toolId = entry.message.toolCallId;
        completedTools.delete(toolId);
        completedTools.set(toolId, id);
        while (completedTools.size > 200)
          completedTools.delete(completedTools.keys().next().value);
        message(`tool:${toolId}`, entry.message, "complete", id);
      }
    }
    snapshotHistory();
    schedule();
  });
  on("agent_end", (event) => {
    if (!current) return;
    if (event?.willRetry === true) {
      state = "running";
      schedule();
      return;
    }
    activeTools.clear();
    snapshotHistory();
    state = classifyTerminalState(event?.messages) ?? "complete";
    endedAt = Date.now();
    flush();
  });
  on("agent_settled", () => {
    if (current) {
      activeTools.clear();
      snapshotHistory();
      const classified = classifyTerminalState();
      if (classified) state = classified;
      else if (state === "running" || state === "queued") state = "complete";
      endedAt ??= Date.now();
      flush();
    }
  });
  on("session_shutdown", stop);
}
