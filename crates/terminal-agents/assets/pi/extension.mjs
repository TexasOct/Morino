// Pi public extension API. Only identity, prompt kind and lifecycle cross the socket.
// Each frame uses a fresh short-lived connection so the Rust receiver can decode
// it without a persistent stream parser.
import { createConnection } from "node:net";
import { randomUUID } from "node:crypto";
import { statSync } from "node:fs";
import { linkAssistantFiles } from "./markdown-links.mjs";

export default function (pi) {
  const socket = process.env.MORINO_PI_OBSERVER_SOCKET;
  const token = process.env.MORINO_PI_OBSERVER_TOKEN;
  const stream = randomUUID();
  let expectedResume = process.env.MORINO_RESUME_SESSION_ID;
  let resumeFailed = false;
  let session = "";
  let seq = 0;
  let working = false;
  let current;
  let sessionCwd;
  let lastTurn = "unknown";
  let generation = 0;
  let retryTimer;
  let disposed = false;
  let retry = false;
  let lastSnapshot = 0;
  const prompts = new Set();
  let queue = Promise.resolve();

  const send = (event, request = "", state) => {
    if (!socket || !token) return queue;
    const frameSeq = ++seq;
    const transcript = sessionFile();
    const frame = JSON.stringify({
      token,
      event,
      session,
      request,
      seq: frameSeq,
      stream,
      ...(transcript === undefined ? {} : { transcript }),
      ...(state === undefined ? {} : { state }),
    });
    const revision = generation;
    queue = queue.then(() => {
      if (revision !== generation) return;
      return new Promise((resolve) => {
          const client = createConnection(socket);
          let finished = false;
          let delivered = false;
          const finish = () => {
            if (finished) return;
            finished = true;
            if (!delivered) retry = true;
            client.destroy();
            resolve();
          };
          client.setTimeout(250, finish);
          client.on("error", finish);
          client.on("connect", () => client.end(frame, () => { delivered = true; }));
          client.on("close", finish);
      });
    });
    return queue;
  };

  const sessionFile = () => {
    try {
      const file = current?.sessionManager?.getSessionFile?.();
      // Pi may allocate the path before writing a transcript. Its periodic
      // state frames will advertise the path once there is a file to resume.
      return typeof file === "string" && file.startsWith("/") && statSync(file).isFile()
        ? file : undefined;
    } catch { return undefined; }
  };
  const sessionId = (ctx) => {
    try {
      return ctx?.sessionManager?.getSessionId?.() ?? session;
    } catch {
      return session;
    }
  };
  // A subagent runs in this process while the parent is working. Its session
  // must not settle the parent terminal; the parent's tool call already covers
  // that work. A user-initiated fork/new session starts while idle and is adopted.
  const isCurrent = (ctx) => sessionId(ctx) === session;

  const cleanName = (value) => typeof value === "string"
    ? [...value.replace(/[\u0000-\u001f\u007f-\u009f]/gu, " ")].slice(0, 256).join("").trim() || null
    : null;
  const sessionName = (ctx) => {
    try {
      const manager = ctx?.sessionManager;
      if (typeof manager?.getSessionName !== "function") return undefined;
      const explicit = cleanName(manager.getSessionName());
      if (explicit) return explicit;
      // Match Pi's session selector: explicit name, then the first nonempty
      // user text across all entries (not just the current branch). This is
      // native display metadata, not an invented summary or a resume identity.
      if (typeof manager.getEntries !== "function") return null;
      for (const entry of manager.getEntries()) {
        if (entry.type !== "message" || entry.message?.role !== "user") continue;
        const content = entry.message.content;
        const text = typeof content === "string" ? content : Array.isArray(content)
          ? content.filter((part) => part.type === "text").map((part) => part.text).join(" ") : "";
        const name = cleanName(text);
        if (name) return name;
      }
      return null;
    } catch { return undefined; }
  };

  const snapshot = (ctx) => {
    // isIdle includes automatic continuation/compaction. Missing APIs are not
    // idle evidence; keep the lifecycle events as the conservative fallback.
    const idle = ctx?.isIdle?.();
    if (typeof idle !== "boolean") return;
    working = !idle;
    lastSnapshot = Date.now();
    const name = sessionName(ctx);
    void send("observer.state", "", {
      working,
      input: [...prompts],
      permission: [],
      last_turn: working ? "in_progress" : lastTurn,
      ...(name === undefined ? {} : { session_name: name }),
    });
  };

  // The hook is optional on older Pi versions. The context guard also covers
  // versions without options. Leave the original display alone on opt-out.
  if (process.env.PI_HYPERLINKS !== "0") {
    pi.registerMarkdownTransformer?.((markdown, { messageType, isStreaming }) =>
      messageType === "assistant" && !isStreaming ? linkAssistantFiles(markdown, sessionCwd) : markdown,
      { messageTypes: ["assistant"] },
    );
  }

  const acceptsResume = (ctx) => {
    if (resumeFailed) return false;
    if (!expectedResume) return true;
    if (sessionId(ctx) === expectedResume) {
      expectedResume = undefined;
      return true;
    }
    resumeFailed = true;
    current = ctx;
    session = sessionId(ctx);
    void send("observer.restore_failed");
    ctx.shutdown?.();
    return false;
  };
  // Pi's --session creates a new in-memory session for a missing file. Check
  // what actually loaded, and veto input-routed prompts until it is verified.
  pi.on("input", (_event, ctx) => acceptsResume(ctx) ? { action: "continue" } : { action: "handled" });
  pi.on("session_start", (_event, ctx) => {
    if (!acceptsResume(ctx)) return;
    const next = sessionId(ctx);
    if (working && next !== session) return;
    generation += 1;
    session = next;
    sessionCwd = ctx.cwd;
    lastTurn = "unknown";
    current = ctx;
    disposed = false;
    prompts.clear();
    clearInterval(retryTimer);
    retryTimer = setInterval(() => {
      // A successful socket write is not an acknowledgement from the reducer.
      // Periodically republish native state to repair receiver-side loss too.
      if (current && !disposed && (retry || Date.now() - lastSnapshot >= 2000)) {
        retry = false;
        snapshot(current);
      }
    }, 500);
    retryTimer.unref?.();
    void send("observer.connected");
    snapshot(ctx);
  });
  for (const event of ["session_info_changed", "message_end"]) {
    pi.on(event, (_event, ctx) => {
      if (!isCurrent(ctx)) return;
      current = ctx;
      snapshot(ctx);
    });
  }
  pi.on("agent_start", (_event, ctx) => {
    if (!isCurrent(ctx)) return;
    working = true;
    lastTurn = "in_progress";
    current = ctx;
    void send("PiAgentStart");
    snapshot(ctx);
  });
  pi.on("tool_call", (_event, ctx) => {
    if (!acceptsResume(ctx)) return { block: true, reason: "Saved terminal session did not load", terminate: true };
    if (!isCurrent(ctx)) return;
    void send("PiToolCall");
  });
  pi.on("ui_prompt_start", (event, ctx) => {
    if (!isCurrent(ctx)) return;
    prompts.add(event.kind ?? "prompt");
    void send("PiPromptStart", event.kind ?? "prompt");
    snapshot(ctx);
  });
  pi.on("ui_prompt_end", (event, ctx) => {
    if (!isCurrent(ctx)) return;
    prompts.delete(event.kind ?? "prompt");
    void send("PiPromptEnd", event.kind ?? "prompt");
    snapshot(ctx);
  });
  pi.on("agent_settled", (event, ctx) => {
    if (!isCurrent(ctx)) return;
    if (ctx?.isIdle?.() === false) { snapshot(ctx); return; }
    working = false;
    lastTurn = event.aborted ? "interrupted" : "ended";
    prompts.clear();
    void send(event.aborted ? "PiSettledAborted" : "PiSettled");
    snapshot(ctx);
  });
  pi.on("session_shutdown", async (_event, ctx) => {
    if (!isCurrent(ctx)) return;
    working = false;
    disposed = true;
    current = undefined;
    sessionCwd = undefined;
    prompts.clear();
    clearInterval(retryTimer);
    retryTimer = undefined;
    // new/resume/reload can reuse the handlers; session_start owns a new timer.
    await send("PiSessionEnd");
  });
}
