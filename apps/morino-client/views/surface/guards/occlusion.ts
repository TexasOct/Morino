import { effect, signal } from "nsh";
import { defineFrontendSlice } from "@/state/registry";
import { MorinoOcclusion } from "morino-client/native";

const reasons = new Map<string, number>();
const version = signal(0);
defineFrontendSlice("interaction", { occlusionVersion: version });

let versionPending = false;
function bumpOcclusionVersion() {
  if (versionPending) return;
  versionPending = true;
  queueMicrotask(() => {
    versionPending = false;
    version.update((v) => v + 1);
  });
}


/** Registers one ref-counted occlusion lease (`modal:*`, `settings`, `sidebar-overlay`, ...). */
export function acquireOcclusion(reason: string) {
  reasons.set(reason, (reasons.get(reason) ?? 0) + 1);
  bumpOcclusionVersion();
  try { MorinoOcclusion.acquire(reason); MorinoOcclusion.sync(); } catch { /* isolated tests */ }
}

/** Releases one occlusion lease. */
export function releaseOcclusion(reason: string) {
  const current = reasons.get(reason) ?? 0;
  if (current <= 0) return;
  if (current <= 1) reasons.delete(reason);
  else reasons.set(reason, current - 1);
  bumpOcclusionVersion();
  try { MorinoOcclusion.release(reason); MorinoOcclusion.sync(); } catch { /* isolated tests */ }
}

export function occlusionCount(reason?: string): number {
  version();
  if (reason !== undefined) return reasons.get(reason) ?? 0;
  let total = 0;
  for (const count of reasons.values()) total += count;
  return total;
}

export function hasOcclusionReason(prefix: string): boolean {
  version();
  for (const [reason, count] of reasons) {
    if (count > 0 && reason.startsWith(prefix)) return true;
  }
  return false;
}

export const isOcclusionActive = () => occlusionCount() > 0;

/** Tracks modals rendered through the kit Dialog so RetainedLayer can occlude native views. */
export const isDialogModalOpen = () => hasOcclusionReason("modal:");

/** Back-compat boolean seam used by Dialog's registered occlusion handler. */
export function setDialogModalOpen(active: boolean, reason = "dialog") {
  const key = reason.startsWith("modal:") ? reason : `modal:${reason}`;
  if (active) acquireOcclusion(key);
  else releaseOcclusion(key);
}

/** Acquires a `modal:<reason>` occlusion lease while `active()` is true. */
export function useOcclusion(reason: string, active: () => boolean) {
  const key = reason.startsWith("modal:") ? reason : `modal:${reason}`;
  effect(() => {
    const on = active();
    let cancelled = false;
    if (on) queueMicrotask(() => { if (!cancelled) acquireOcclusion(key); });
    return () => {
      cancelled = true;
      if (on) queueMicrotask(() => releaseOcclusion(key));
    };
  });
}

export function resetOcclusionForTest() {
  reasons.clear();
  bumpOcclusionVersion();
  try { MorinoOcclusion.clearReasons(); MorinoOcclusion.sync(); } catch { /* isolated tests */ }
}
