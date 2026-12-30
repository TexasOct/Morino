/**
 * Production workspace layout switching.
 *
 * Layout documents, restore/checkpoint persistence and Schema V2 compatibility
 * live in the shared Rust `SurfaceCore` (`MorinoLayout` / workspace switch
 * action). The TSX frontend only forwards workspace selection changes to it.
 */
import { effect, untracked } from "nsh";
import { workspace } from "@/state";
import { getActiveWorkspaceKey, switchWorkspaceLayoutInCore } from "@/surface/store";

/**
 * Forwards a workspace selection change to the shared SurfaceCore. Outgoing
 * layout checkpointing, incoming restore and fallback draft state are owned by
 * Rust; TSX keeps no second layout store.
 */
export function bindWorkspaceLayout() {
  let lastRequested: string | null = null;
  let lastCoreKey: string | null = null;
  effect(() => {
    const key = workspace().selectedWorkspaceKey ?? null;
    const coreKey = getActiveWorkspaceKey();
    if (!key) {
      lastCoreKey = coreKey;
      return;
    }
    if (key === lastRequested && (coreKey === key || coreKey === lastCoreKey)) {
      lastCoreKey = coreKey;
      return;
    }
    lastRequested = key;
    lastCoreKey = coreKey;
    untracked(() => {
      queueMicrotask(() => switchWorkspaceLayoutInCore(key));
    });
  });
}
