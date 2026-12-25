/**
 * Production workspace layout switching.
 *
 * Layout documents, restore/checkpoint persistence and Schema V2 compatibility
 * live in the shared Rust `SurfaceCore` (`MorinoLayout` / workspace switch
 * action). The TSX frontend only forwards workspace selection changes to it.
 */
import { effect, untracked } from "nsh";
import { workspace } from "@/state";
import { switchWorkspaceLayoutInCore } from "@/surface/store";

/**
 * Forwards a workspace selection change to the shared SurfaceCore. Outgoing
 * layout checkpointing, incoming restore and fallback draft state are owned by
 * Rust; TSX keeps no second layout store.
 */
export function bindWorkspaceLayout() {
  let activeKey: string | null = null;
  effect(() => {
    const key = workspace().selectedWorkspaceKey ?? null;
    if (!key || key === activeKey) return;
    activeKey = key;
    untracked(() => {
      queueMicrotask(() => switchWorkspaceLayoutInCore(key));
    });
  });
}
