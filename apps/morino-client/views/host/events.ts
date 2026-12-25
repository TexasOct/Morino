type HostEventHandler = (payload: unknown) => void;

const listeners = new Map<string, Set<HostEventHandler>>();

export function emitHostEvent(topic: string, payload?: unknown) {
  const set = listeners.get(topic);
  if (!set) return;
  for (const handler of Array.from(set)) handler(payload);
}

export function onHostEvent(topic: string, handler: HostEventHandler): () => void {
  let set = listeners.get(topic);
  if (!set) {
    set = new Set();
    listeners.set(topic, set);
  }
  set.add(handler);
  return () => {
    set?.delete(handler);
    if (set && set.size === 0) listeners.delete(topic);
  };
}
