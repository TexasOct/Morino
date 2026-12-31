import * as fs from "node:fs";
import { createServer } from "node:net";
import { createHash, randomUUID } from "node:crypto";
import { join } from "node:path";
import { homedir, tmpdir } from "node:os";

const PROVIDER = "pi-session-observer";
const STATES = new Set([
  "queued",
  "running",
  "complete",
  "failed",
  "partial",
  "paused",
  "stopped",
  "rejected",
]);
const MAX_FRAME = 512 * 1024;
const MAX_RETAINED = 8 * 1024 * 1024;
const identity = (value) =>
  typeof value === "string" &&
  value.length > 0 &&
  value.length <= 256 &&
  !/[\u0000-\u001f]/u.test(value);
const targetFields = [
  "ownerSessionUuid",
  "providerId",
  "runId",
  "nodeId",
  "epoch",
];
const sameTarget = (a, b) => targetFields.every((key) => a?.[key] === b?.[key]);

function runtimeMetadata(value) {
  if (value === undefined) return undefined;
  const texts = ["model", "provider", "thinking"],
    counts = ["contextTokens", "contextWindow"];
  if (!value || typeof value !== "object" || Array.isArray(value) ||
      Object.keys(value).some((key) => !texts.includes(key) && !counts.includes(key)) ||
      texts.some((key) => value[key] != null &&
        (typeof value[key] !== "string" || [...value[key]].length > 256)) ||
      counts.some((key) => value[key] != null &&
        (!Number.isSafeInteger(value[key]) || value[key] < 0)))
    throw new Error("Invalid observer runtime metadata.");
  return value;
}

function privateDirectory(path) {
  try {
    fs.mkdirSync(path, { mode: 0o700 });
  } catch (error) {
    if (error.code !== "EEXIST") throw error;
  }
  const stat = fs.lstatSync(path);
  if (
    !stat.isDirectory() ||
    stat.isSymbolicLink() ||
    (process.getuid && stat.uid !== process.getuid()) ||
    stat.mode & 0o077
  )
    throw new Error("Observer directory is not private.");
}
function immutableFile(path, source) {
  try {
    fs.writeFileSync(path, source, { flag: "wx", mode: 0o600 });
  } catch (error) {
    if (error.code !== "EEXIST") throw error;
  }
  const fd = fs.openSync(
    path,
    fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0),
  );
  try {
    const stat = fs.fstatSync(fd);
    if (
      !stat.isFile() ||
      stat.mode & 0o077 ||
      (process.getuid && stat.uid !== process.getuid()) ||
      fs.readFileSync(fd, "utf8") !== source
    )
      throw new Error("Observer asset identity changed.");
  } finally {
    fs.closeSync(fd);
  }
}
function childEntry(grant) {
  // Required child paths outlive the temporary process lease. No runner argv,
  // NODE_OPTIONS, global package files or loader hooks are changed.
  const child = fs.readFileSync(
    new URL("./observer-child.mjs", import.meta.url),
    "utf8",
  );
  const root = join(homedir(), ".cache", "morino");
  fs.mkdirSync(root, { recursive: true, mode: 0o700 });
  const cache = join(root, "observer-extensions");
  privateDirectory(cache);
  const directory = join(
    cache,
    createHash("sha256").update(child).digest("hex"),
  );
  privateDirectory(directory);
  immutableFile(join(directory, "observer-child.mjs"), child);
  // Do not delete a wrapper: detached/nested launches can retain it. Refuse
  // new observation registrations at a finite quota, never evict live grants.
  if (fs.readdirSync(directory).length >= 1024)
    throw new Error("Observer extension cache capacity reached.");
  const source = `import observe from "./observer-child.mjs";\nexport default pi => observe(pi, ${JSON.stringify(grant)});\n`;
  const wrapper = join(
    directory,
    `${createHash("sha256").update(source).digest("hex")}.mjs`,
  );
  immutableFile(wrapper, source);
  return wrapper;
}

/** Independent owner; launch integration is supplied, never selected here. */
export default function parentObserver(pi, registerChildren) {
  let current, server, registration, directory, epoch, token, endpoint;
  let revision = 0,
    generation = 0,
    retainedBytes = 0,
    dropped = 0,
    problem;
  const captures = new Map(),
    sockets = new Set(),
    listeners = new Set();
  const seen = new Set();
  const changed = () => {
    revision++;
    for (const listener of listeners) {
      try {
        listener();
      } catch {
        /* Isolate observation consumers. */
      }
    }
  };
  const owner = () => current?.sessionManager.getSessionId();
  const target = (capture) => ({
    ownerSessionUuid: owner(),
    providerId: PROVIDER,
    runId: capture.sessionId,
    nodeId: capture.capture,
    epoch,
  });
  const releaseTransport = () => {
    for (const socket of sockets) socket.destroy();
    sockets.clear();
    try {
      server?.close();
    } catch {
      /* A failed listen has nothing to close. */
    }
    server = undefined;
    if (endpoint) {
      try {
        fs.unlinkSync(endpoint);
      } catch {}
    }
    if (directory) {
      try {
        fs.rmdirSync(directory);
      } catch {}
    }
    directory = endpoint = undefined;
  };
  const stop = () => {
    generation++;
    try {
      registration?.dispose();
    } catch {
      /* Optional observer has no execution authority. */
    }
    registration = undefined;
    releaseTransport();
    current = undefined;
    captures.clear();
    seen.clear();
    retainedBytes = 0;
    dropped = 0;
    problem = undefined;
  };
  const admit = (frame, connection) => {
    if (
      !frame ||
      frame.version !== 1 ||
      frame.token !== token ||
      frame.owner !== owner() ||
      !identity(frame.capture) ||
      !identity(frame.sessionId) ||
      !Number.isSafeInteger(frame.sequence) ||
      frame.sequence < 1 ||
      !STATES.has(frame.state) ||
      (frame.startedAt !== undefined &&
        (typeof frame.startedAt !== "number" ||
          !Number.isFinite(frame.startedAt) ||
          frame.startedAt < 0)) ||
      (frame.endedAt !== undefined &&
        (typeof frame.endedAt !== "number" ||
          !Number.isFinite(frame.endedAt) ||
          frame.endedAt < 0)) ||
      (frame.turnCount !== undefined &&
        (!Number.isSafeInteger(frame.turnCount) || frame.turnCount < 0)) ||
      (frame.toolCount !== undefined &&
        (!Number.isSafeInteger(frame.toolCount) || frame.toolCount < 0)) ||
      (frame.label !== undefined &&
        (typeof frame.label !== "string" || [...frame.label].length > 160)) ||
      (frame.currentTool !== undefined &&
        (typeof frame.currentTool !== "string" || [...frame.currentTool].length > 160)) ||
      !Array.isArray(frame.messages) ||
      frame.messages.length > 32 ||
      frame.history?.sessionId !== frame.sessionId ||
      !Array.isArray(frame.history.entries) ||
      frame.history.entries.length > 200
    )
      throw new Error("Invalid observer frame.");
    const metadata = runtimeMetadata(frame.metadata);
    const previous = captures.get(frame.capture);
    if (
      previous &&
      (frame.sessionId !== previous.sessionId ||
        frame.sequence <= previous.sequence ||
        previous.connection !== connection)
    )
      throw new Error("Observer capture identity regressed.");
    const size = Buffer.byteLength(JSON.stringify(frame));
    if (size > MAX_FRAME) throw new Error("Observer frame exceeds bound.");
    while (
      (!previous && captures.size >= 50) ||
      retainedBytes - (previous?.bytes ?? 0) + size > MAX_RETAINED
    ) {
      const evicted = [...captures.entries()].find(
        ([id, record]) => id !== frame.capture && !record.connected,
      );
      if (!evicted) {
        if (!seen.has(frame.capture) && seen.size < 1024) {
          seen.add(frame.capture);
          dropped++;
        }
        changed();
        return;
      }
      captures.delete(evicted[0]);
      retainedBytes -= evicted[1].bytes;
      dropped++;
    }
    retainedBytes += size - (previous?.bytes ?? 0);
    // The observer transport grants no artifact/file read or execution-boundary
    // authority, even if a client adds compatible-looking fields to its frame.
    const history = {
      version: 1,
      sessionId: frame.sessionId,
      leafId: frame.history.leafId,
      entries: frame.history.entries,
      truncated: frame.history.truncated,
    };
    captures.set(frame.capture, {
      capture: frame.capture,
      sessionId: frame.sessionId,
      sequence: frame.sequence,
      state: frame.state,
      label: frame.label?.trim() || `Pi · ${frame.sessionId.slice(0, 8)}`,
      currentTool: frame.currentTool,
      startedAt: previous?.startedAt ?? frame.startedAt ?? Date.now(),
      endedAt:
        frame.state === "running" || frame.state === "queued"
          ? undefined
          : (frame.endedAt ?? previous?.endedAt),
      turnCount: frame.turnCount ?? previous?.turnCount ?? 0,
      toolCount: frame.toolCount ?? previous?.toolCount ?? 0,
      metadata,
      history,
      messages: frame.messages,
      contentLoss: frame.contentLoss,
      bytes: size,
      connection,
      connected: true,
      updatedAt: Date.now(),
    });
    changed();
  };
  pi.on("session_start", async (_event, ctx) => {
    stop();
    if (ctx.mode !== "rpc") return;
    current = ctx;
    revision = 0;
    epoch = randomUUID();
    token = randomUUID();
    const lease = generation;
    try {
      // macOS's per-user TMPDIR can exceed the Unix socket pathname limit.
      const temporary =
        process.platform !== "win32" && Buffer.byteLength(tmpdir()) > 50
          ? "/tmp"
          : tmpdir();
      directory = fs.mkdtempSync(join(temporary, "morino-observer-"));
      fs.chmodSync(directory, 0o700);
      endpoint = join(directory, "events.sock");
      const grant = { endpoint, owner: owner(), token };
      const child = childEntry(grant);
      server = createServer((socket) => {
        if (sockets.size >= 64) {
          socket.destroy();
          return;
        }
        sockets.add(socket);
        socket.unref();
        let buffer = "",
          capture;
        const connection = randomUUID();
        const authenticate = setTimeout(() => {
          if (!capture) socket.destroy();
        }, 2000);
        authenticate.unref();
        socket.setEncoding("utf8");
        socket.on("data", (chunk) => {
          if (lease !== generation) {
            socket.destroy();
            return;
          }
          buffer += chunk;
          let index;
          while ((index = buffer.indexOf("\n")) >= 0) {
            const line = buffer.slice(0, index);
            buffer = buffer.slice(index + 1);
            if (Buffer.byteLength(line) > MAX_FRAME) {
              socket.destroy();
              return;
            }
            try {
              const frame = JSON.parse(line);
              if (capture && capture !== frame.capture)
                throw new Error("Observer connection changed capture.");
              admit(frame, connection);
              capture = frame.capture;
              clearTimeout(authenticate);
            } catch {
              socket.destroy();
              return;
            }
          }
          if (Buffer.byteLength(buffer) > MAX_FRAME) socket.destroy();
        });
        socket.on("error", () => {});
        socket.on("close", () => {
          clearTimeout(authenticate);
          sockets.delete(socket);
          const record = captures.get(capture);
          if (lease === generation && record?.connection === connection) {
            record.connected = false;
            record.currentTool = undefined;
            changed();
          }
        });
      });
      const localServer = server,
        localEndpoint = endpoint,
        localDirectory = directory;
      localServer.on("error", () => {
        if (lease === generation) {
          problem =
            "Observer transport disconnected; retained evidence remains available.";
          for (const record of captures.values()) record.connected = false;
          changed();
        }
      });
      localServer.unref();
      await new Promise((resolve, reject) => {
        localServer.once("error", reject);
        localServer.listen(localEndpoint, resolve);
      });
      if (lease !== generation) {
        localServer.close();
        try {
          fs.unlinkSync(localEndpoint);
        } catch {}
        try {
          fs.rmdirSync(localDirectory);
        } catch {}
        return;
      }
      fs.chmodSync(endpoint, 0o600);
      const candidate = await registerChildren?.(pi, owner(), child);
      if (lease !== generation) {
        candidate?.dispose();
        return;
      }
      registration = candidate;
      if (!registration) {
        problem =
          "Child observer registration is unavailable; native inventory remains readable.";
        releaseTransport();
      }
    } catch {
      if (lease === generation) {
        problem =
          "Child observer integration is unavailable; native inventory remains readable.";
        releaseTransport();
      }
    }
    if (lease === generation) changed();
  });
  pi.on("session_shutdown", stop);
  return {
    available: () => !!current && !!registration && !!server?.listening,
    limitation: () => problem,
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    snapshot() {
      if (!current) throw new Error("Observer is not attached.");
      return {
        version: 1,
        ownerSessionUuid: owner(),
        epoch,
        revision,
        inventoryMode: "independent-companion",
        coverage: {
          complete: false,
          modes: ["native-session"],
          limitations: [
            "Session captures are independent of plugin run/attempt identities; no inferred joins or execution outcomes.",
            "External runners, exact fork boundaries, saved discovery and post-parent-exit streaming are unsupported.",
            ...(problem ? [problem] : []),
          ],
        },
        roots: [...captures.values()].map((record) => ({
          identity: target(record),
          kind: "agent",
          label: record.label,
          state: record.state,
          mode: "native-session",
          freshness: record.connected ? "live" : "disconnected",
          controls: { steer: false },
          startedAt: record.startedAt,
          updatedAt: record.updatedAt,
          ...(record.endedAt !== undefined ? { endedAt: record.endedAt } : {}),
          activity: {
            state: record.state,
            currentTool:
              record.connected &&
              (record.state === "running" || record.state === "queued")
                ? record.currentTool
                : undefined,
            ...(record.turnCount > 0 ? { turnCount: record.turnCount } : {}),
            ...(record.toolCount > 0 ? { toolCount: record.toolCount } : {}),
          },
          children: [],
        })),
        activeExecutions: [...captures.values()].filter(
          (record) =>
            record.connected &&
            (record.state === "running" || record.state === "queued"),
        ).length,
        omitted: { roots: dropped, nodes: dropped, history: 0 },
      };
    },
    inspect(input) {
      const record = captures.get(input.target.nodeId);
      if (!record || !sameTarget(input.target, target(record)))
        throw new Error("Observer target is no longer registered.");
      return {
        version: 1,
        requestId: input.requestId,
        target: input.target,
        revision,
        kind: "agent",
        label: record.label,
        status: record.state,
        fields: {
          task: "unattributed",
          transcript: "available",
          output: "unattributed",
        },
        truncated: {
          task: false,
          messages: 0,
          finalOutput: false,
          transcript: !!record.history?.truncated?.earlier,
        },
        history: record.history,
        messages: [],
        stream: {
          attempt: record.capture,
          sequence: record.sequence,
          sessionId: record.sessionId,
          metadata: record.metadata,
          messages: record.messages,
          ...(record.contentLoss ? { contentLoss: record.contentLoss } : {}),
        },
      };
    },
  };
}
