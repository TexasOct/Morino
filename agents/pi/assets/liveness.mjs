const REGISTRY = Symbol.for("@agegr/pi-web/session-liveness/v1");
const HOST = Symbol.for("morino.session-liveness.host/v1");
const STATUS_KEY = "morino-session-liveness";

// Install before session_start, when pi-subagents registers its provider.
export function installSessionLivenessHost(scope = globalThis) {
  const existing = scope[REGISTRY];
  if (existing?.[HOST]) return existing[HOST];
  if (existing !== undefined) {
    throw new Error("The session-liveness registry already has another host");
  }
  const providers = new Map();
  const host = {
    sample(sessionId) {
      let active = false;
      let subagentsRegistered = false;
      for (const provider of providers.values()) {
        if (provider.sessionId !== sessionId) continue;
        subagentsRegistered ||= provider.name === "pi-subagents";
        try {
          const current = provider.isActive();
          active ||= current !== false;
        } catch {
          // A failed provider cannot establish that its work has finished.
          active = true;
        }
      }
      return {
        kind: "morino.session-liveness",
        version: 1,
        sessionId,
        active,
        subagentsRegistered,
      };
    },
  };
  scope[REGISTRY] = {
    version: 1,
    [HOST]: host,
    register(provider) {
      if (
        !provider ||
        typeof provider.name !== "string" ||
        !provider.name ||
        provider.name.length > 128 ||
        typeof provider.sessionId !== "string" ||
        !provider.sessionId ||
        provider.sessionId.length > 512 ||
        typeof provider.isActive !== "function"
      ) {
        throw new Error("Invalid session-liveness provider");
      }
      const key = JSON.stringify([provider.sessionId, provider.name]);
      if (!providers.has(key) && providers.size >= 256) {
        throw new Error("Session-liveness provider capacity reached");
      }
      const owned = {
        name: provider.name,
        sessionId: provider.sessionId,
        isActive: provider.isActive,
      };
      providers.set(key, owned);
      return () => {
        if (providers.get(key) === owned) providers.delete(key);
      };
    },
  };
  return host;
}

export default function sessionLivenessExtension(pi) {
  const host = installSessionLivenessHost();
  let timer;
  let current;
  let last;
  let closed = true;
  const publish = () => {
    if (!current || current.mode !== "rpc") return;
    const sessionId = current.sessionManager.getSessionId();
    const text = JSON.stringify(host.sample(sessionId));
    if (text === last) return;
    current.ui.setStatus(STATUS_KEY, text);
    last = text;
  };
  const stop = () => {
    closed = true;
    if (timer !== undefined) clearInterval(timer);
    timer = undefined;
    current = undefined;
    last = undefined;
  };
  pi.on("session_start", (_event, ctx) => {
    stop();
    closed = false;
    current = ctx;
    publish();
    timer = setInterval(publish, 200);
    timer.unref?.();
  });
  for (const event of ["agent_start", "agent_settled", "message_start"]) {
    pi.on(event, (_event, ctx) => {
      if (closed) return;
      current = ctx;
      publish();
    });
  }
  pi.on("session_shutdown", stop);
}
