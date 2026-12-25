import type { ActionHandler, ActionService, ActionType, AppAction } from "@morino/sdk";
import { getHostContext } from "@/host/context";
import { executeDefaultAction } from "@/host/defaults";

// Snapshot the chain at dispatch time. A catalog refresh during an async guard
// must neither skip a handler nor execute the same destructive action twice.
type Handler = ActionHandler<ActionType>;
const chains = new Map<ActionType, Set<Handler>>();

export const actions: ActionService = {
  register(type, handler) {
    const chain = chains.get(type) ?? new Set<Handler>();
    chains.set(type, chain);
    const entry: Handler = (action, context) => (handler as Handler)(action, context);
    chain.add(entry);
    return () => { chain.delete(entry); };
  },
  async dispatch(action, source) {
    if (!action || typeof action.type !== "string") return false;
    const handlers = Array.from(chains.get(action.type) ?? []);
    const run = async (index: number): Promise<boolean> => {
      const handler = handlers[index];
      if (!handler) return executeDefaultAction(action, source);
      let result: Promise<boolean> | undefined;
      return handler(action, { host: getHostContext(), source, next: () => result ??= run(index - 1) });
    };
    return run(handlers.length - 1);
  },
};

export function dispatch(action: AppAction, source?: string) {
  return actions.dispatch(action, source);
}
