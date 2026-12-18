import { createConnection } from "node:net";
import { randomUUID } from "node:crypto";

// OpenCode's selected TUI session is the authority, not the server's next event.
// Polling reads native state/route changes; elapsed silence is never evidence.
export default {
  id: "octarium-terminal-observer",
  setup(api) {
    const socket = process.env.MORINO_OPENCODE_OBSERVER_SOCKET;
    const token = process.env.MORINO_OPENCODE_OBSERVER_TOKEN;
    if (!socket || !token) return;
    const stream = randomUUID();
    let disposed = false;
    const resume = process.env.MORINO_OPENCODE_RESUME_SESSION;
    let restoring = Boolean(resume);
    let seq = 0;
    let selected;
    let generation = 0;
    let queue = Promise.resolve();
    let last;
    let lastSnapshot = 0;
    let retry = false;
    let lastTurn = "unknown";
    let workingDelta;
    const deltas = new Map();
    const syncing = new Set();

    const root = (id) => {
      const seen = new Set();
      while (typeof id === "string" && !seen.has(id)) {
        seen.add(id);
        const session = api.data.session.get(id);
        if (!session) return;
        if (!session.parentID) return id;
        id = session.parentID;
      }
    };
    const send = (session, state, revision, event = "observer.state") => {
      queue = queue.then(() => {
        if (disposed || revision !== generation) return;
        const frame = JSON.stringify({ token, event, session, ...(state ? { state } : {}), seq: ++seq, stream });
        return new Promise((resolve) => {
          const client = createConnection(socket);
          let delivered = false;
          let finished = false;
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
      }).catch(() => { retry = true; });
    };
    const selection = () => {
      const route = api.ui.router.current();
      const id = route.type === "session" ? root(route.sessionID) : "";
      if (id !== selected) {
        selected = id;
        generation += 1;
        deltas.clear();
        workingDelta = undefined;
        lastTurn = "unknown";
        last = undefined;
      }
      return id;
    };
    const hydrate = (kind, member) => {
      const key = `${kind}:${member}`;
      if (syncing.has(key)) return;
      syncing.add(key);
      Promise.resolve().then(() => api.data.session[kind].sync(member))
        .catch(() => {}) // Keep unknown until a native read succeeds.
        .finally(() => { syncing.delete(key); });
    };
    const unavailable = () => {
      if (last !== "unavailable" || retry) {
        last = "unavailable";
        retry = false;
        send("", undefined, generation, "observer.lost");
      }
    };
    const publish = () => {
      if (disposed) return;
      // Do not project the home route as a successful empty selection while an
      // exact restart target is loading or unavailable.
      if (restoring) { unavailable(); return; }
      const id = selection();
      // A newly selected but unhydrated session must not inherit the old idle
      // state. A later full snapshot recovers from this explicit uncertainty.
      if (id === undefined) { unavailable(); return; }
      const title = id ? api.data.session.get(id)?.title : undefined;
      const name = typeof title === "string" ? [...title].filter((c) => !/[\u0000-\u001f\u007f-\u009f]/u.test(c)).slice(0, 256).join("").trim() : "";
      const state = { working: false, input: [], permission: [], last_turn: lastTurn, session_name: name || null };
      if (id) {
        state.working = api.data.session.status(id) === "running";
        // Listener ordering is not a cache barrier. Retain the native event
        // until the cache catches up rather than briefly reporting stale idle.
        if (workingDelta !== undefined) {
          if (state.working === workingDelta) workingDelta = undefined;
          else state.working = workingDelta;
        }
        if (state.working) state.last_turn = "in_progress";
        let hydrated = true;
        for (const member of new Set([id, ...api.data.session.family(id)])) {
          if (root(member) !== id) continue;
          // Undefined means unhydrated, not an empty list of blockers.
          for (const kind of ["permission", "form"]) {
            const items = api.data.session[kind].list(member);
            if (items === undefined) { hydrate(kind, member); hydrated = false; continue; }
            const keys = new Set(items.map((item) => `${kind}:${item.id}`));
            for (const [key, delta] of deltas) {
              if (delta.owner !== member || delta.kind !== kind) continue;
              if (keys.has(key) === delta.present) deltas.delete(key);
              else if (delta.present) keys.add(key);
              else keys.delete(key);
            }
            state[kind === "permission" ? "permission" : "input"].push(...keys);
          }
        }
        if (!hydrated) { unavailable(); return; }
      }
      state.input.sort();
      state.permission.sort();
      const signature = JSON.stringify([id, state]);
      // Repair receiver-side loss even when the last socket write succeeded.
      if (signature === last && !retry && Date.now() - lastSnapshot < 2000) return;
      last = signature;
      lastSnapshot = Date.now();
      retry = false;
      send(id, state, generation);
    };
    const receive = ({ details: event }) => {
      const data = event.data;
      if (!data || disposed) return;
      selection();
      // Preserve ask/reply deltas until the cache catches up with the event.
      const owner = event.type === "form.created" ? data.form?.sessionID : data.sessionID;
      if (selected && owner === selected) {
        if (event.type === "session.execution.started") {
          workingDelta = true;
          lastTurn = "in_progress";
        } else {
          const outcome = {
            "session.execution.succeeded": "ended",
            "session.execution.failed": "failed",
            "session.execution.interrupted": "interrupted",
          }[event.type];
          if (outcome) { workingDelta = false; lastTurn = outcome; }
        }
      }
      const kind = event.type.startsWith("permission.") ? "permission" : "form";
      const present = event.type === "permission.asked" || event.type === "form.created";
      const resolved = ["permission.replied", "form.replied", "form.cancelled"].includes(event.type);
      const request = event.type === "form.created" ? data.form?.id : data.requestID ?? data.id;
      if (selected && root(owner) === selected && typeof request === "string" && (present || resolved)) {
        deltas.set(`${kind}:${request}`, { owner, kind, present });
      }
      // Event listeners may run before cache mutation; the interval reconciles
      // native status too, including idle -> working -> idle and session switches.
      publish();
    };
    const unsubscribe = api.data.listen(receive);
    if (resume) {
      Promise.resolve().then(() => api.data.session.sync(resume)).then(() => {
        if (disposed) return;
        if (!api.data.session.get(resume)) throw new Error("Saved session is unavailable");
        api.ui.router.navigate({ type: "session", sessionID: resume });
        restoring = false;
        publish();
      }).catch(() => {
        if (!disposed) send("", undefined, generation, "observer.restore_failed");
      });
    }
    publish();
    const timer = setInterval(publish, 200);
    timer.unref?.();
    return () => {
      disposed = true;
      generation += 1;
      clearInterval(timer);
      unsubscribe();
      deltas.clear();
    };
  },
};
