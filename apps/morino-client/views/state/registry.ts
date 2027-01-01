/**
 * Unified TSX frontend state core.
 *
 * Hosts register presentation-only slices here and dispatch local UI actions
 * through one root registry. Business state lives in the Rust ClientCore and
 * is exposed to this frontend only as read-only projections.
 */
type SliceObject = Record<string, unknown>;
type FrontendActionHandler = (payload?: unknown) => void;

const slices = new Map<string, SliceObject>();
const actionHandlers = new Map<string, FrontendActionHandler>();

export function defineFrontendSlice<T extends SliceObject>(name: string, slice: T): T {
  slices.set(name, slice);
  return slice;
}

export function frontendSlice<T extends SliceObject>(name: string): T | undefined {
  return slices.get(name) as T | undefined;
}

export function frontendSlices(): ReadonlyMap<string, SliceObject> {
  return slices;
}

export function registerFrontendAction(
  type: string,
  handler: FrontendActionHandler,
): () => void {
  actionHandlers.set(type, handler);
  return () => {
    if (actionHandlers.get(type) === handler) {
      actionHandlers.delete(type);
    }
  };
}

export function dispatchFrontendAction(type: string, payload?: unknown): boolean {
  const handler = actionHandlers.get(type);
  if (!handler) return false;
  handler(payload);
  return true;
}

export function selectFrontend<T>(
  selector: (slices: ReadonlyMap<string, SliceObject>) => T,
): T {
  return selector(slices);
}
