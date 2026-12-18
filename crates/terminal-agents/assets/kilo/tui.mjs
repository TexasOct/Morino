import { createConnection } from "node:net";
import { randomUUID } from "node:crypto";

// Kilo's selected TUI route is the authority. Never infer work from PTY output.
export default {
  id: "octarium-terminal-observer",
  async tui(api) {
    const socket = process.env.MORINO_KILO_OBSERVER_SOCKET;
    const token = process.env.MORINO_KILO_OBSERVER_TOKEN;
    if (!socket || !token) return;
    const stream = randomUUID();
    let seq = 0, last, lastSent = 0, client, disposed = false;
    const keys = (items, prefix) => items.map(({ id }) => typeof id === "string" && id.length && Buffer.byteLength(id) <= 200 ? prefix + id : null).filter(Boolean).sort();
    function publish() {
      if (disposed || client) return;
      const route = api.route.current;
      const session = route.name === "session" ? route.params?.sessionID : "";
      const selected = session ? api.state.session.get(session) : null;
      const status = selected && api.state.session.status(session)?.type;
      // Only the home route or an explicit status for the selected session
      // supplies readiness; a missing cache entry can also mean loading.
      const usable = api.state.ready && (route.name === "home" || (selected && ["idle", "busy", "retry"].includes(status)));
      let frame = { event: "observer.lost", session: "" };
      if (usable) {
        const working = status === "busy" || status === "retry";
        const input = selected ? keys(api.state.session.question(session), "question:") : [];
        const permission = selected ? keys(api.state.session.permission(session), "permission:") : [];
        const title = typeof selected?.title === "string" ? [...selected.title].slice(0, 256).join("") : null;
        const state = { working, input, permission, last_turn: working ? "in_progress" : "unknown", session_name: title };
        frame = { event: "observer.state", session, state };
      }
      let signature = JSON.stringify(frame);
      if (Buffer.byteLength(signature) > 7600) {
        frame = { event: "observer.lost", session: "" };
        signature = JSON.stringify(frame);
      }
      if (signature === last && Date.now() - lastSent < 2000) return;
      let delivered = false;
      client = createConnection(socket);
      client.setTimeout(250, () => client?.destroy());
      client.once("error", () => {});
      client.once("connect", () => client?.end(JSON.stringify({ token, ...frame, stream, seq: ++seq }), () => { delivered = true; }));
      client.once("close", () => {
        client = undefined;
        if (delivered) { last = signature; lastSent = Date.now(); }
      });
    }
    const timer = setInterval(publish, 200);
    timer.unref?.();
    api.lifecycle.onDispose(() => { disposed = true; clearInterval(timer); client?.destroy(); });
    publish();
  },
};
