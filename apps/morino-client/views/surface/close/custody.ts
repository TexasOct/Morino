import type { CloseDecision, WindowCloseKind } from "@morino/sdk";
import { effect, signal } from "nsh";
import { Application } from "nsh/desktop";
import { defineFrontendSlice } from "@/state/registry";
import {
  MorinoCore,
  MorinoHost,
  MorinoI18n,
  MorinoPlugins,
  MorinoSurface,
  type QuitOutcome,
} from "morino-client/native";
import { closeMainWindow } from "@/host/window";
import {
  getPanelContribution,
  getPanelOwner,
  getPanelSpec,
  getPluginRustBackendId,
  getPrimaryPanelKind,
  panelHasRustBackend,
} from "@/plugins/registry";
import { type TilingNode, findLeaf, findLeafContainingPanel } from "@/surface/model";
import {
  activatePanel,
  collapseEmptyLeaf,
  createPanelRenderContext,
  getActiveStageId,
  getOpenPanels,
  openPanel,
  getCloseSnapshot,
  getPanelById,
  getStages,
  getTilingRoot,
  setModalCloseActive,
  syncSurfaceFromCore,
} from "@/surface/store";
import { registerFrameTransientReset } from "@/surface/guards/transientReset";
import { t } from "@/state";

export interface PendingCloseItem {
  panelId: string;
  title: string;
  weight: number;
  prompt: string;
  source: "tsx" | "rust";
}

export interface PendingCloseState {
  needsDecision: boolean;
  intent: "panel" | "window";
  panelId: string;
  pluginId: string;
  title: string;
  prompt: string;
  source: "tsx" | "rust";
  items: PendingCloseItem[];
  windowKind?: WindowCloseKind;
  detail?: string;
  confirmLabel?: string;
  cancelLabel?: string;
}

type CloseStep = "tsx" | "rust" | "finalize";
type ClosePhase = "running" | "awaiting" | "done";

interface CloseEntry {
  intent: "panel" | "window";
  windowKind?: WindowCloseKind;
  decision?: Extract<CloseDecision, { kind: "decide" }>;
  id: number;
  panelId: string;
  pluginId: string;
  kind: string;
  panelTitle: string;
  weight: number;
  step: CloseStep;
  phase: ClosePhase;
  prompt: string;
  source: "tsx" | "rust";
  cancelled: boolean;
  settled: boolean;
  tsxConfirmed: boolean;
  resolve: (closed: boolean) => void;
  promise: Promise<boolean>;
}

const pendingClose = signal<PendingCloseState | null>(null);
const closeQueueBusy = signal(false);

/** A failed service-stop quit awaiting one of its typed failure choices. */
export interface QuitFailureState {
  kind: WindowCloseKind;
  outcome: QuitOutcome;
}

const quitFailure = signal<QuitFailureState | null>(null);

export const getQuitFailure = () => quitFailure();
export function clearQuitFailure() {
  quitFailure.set(null);
  cancelQuitRequest();
}
export async function retryQuitFailure(): Promise<boolean> {
  const failure = quitFailure();
  if (!failure || !failure.outcome.retry) return false;
  quitFailure.set(null);
  return finishQuit(failure.kind, false);
}
export async function forceQuitFailure(): Promise<boolean> {
  const failure = quitFailure();
  if (!failure || !failure.outcome.quitWithoutStopping) return false;
  quitFailure.set(null);
  return finishQuit(failure.kind, true);
}

function cancelQuitRequest() {
  try { Application.cancelQuitRequest(); } catch { /* isolated previews */ }
}

async function beforeQuit(kind: WindowCloseKind, force: boolean): Promise<QuitOutcome> {
  try {
    return await MorinoHost.beforeQuit(kind, force);
  } catch {
    return {
      status: "failed",
      keepRunning: true,
      retry: true,
      quitWithoutStopping: true,
    };
  }
}

async function finishQuit(kind: WindowCloseKind, force: boolean): Promise<boolean> {
  const outcome = await beforeQuit(kind, force);
  if (outcome.status === "ok") {
    quitFailure.set(null);
    try { Application.quit(); } catch { /* isolated previews */ }
    return true;
  }
  quitFailure.set({ kind, outcome });
  return false;
}

/** Executes the approved close after framework interceptors and close guards. */
export async function finishWindowClose(kind: WindowCloseKind): Promise<boolean> {
  if (kind === "closeWindow") {
    closeMainWindow();
    try { MorinoHost.setActivationPolicy("accessory"); } catch { /* isolated previews */ }
    return true;
  }
  return finishQuit(kind, false);
}
defineFrontendSlice("close", {
  pendingClose,
  closeQueueBusy,
});

const entries: CloseEntry[] = [];
let nextEntryId = 1;
let windowCloseRequest: Promise<boolean> | null = null;
let rustWindowRequest: Promise<boolean> | null = null;
const rustWindowWaiters: Array<(closed: boolean) => void> = [];
let syncSuppressed = 0;
let modalCloseActive = false;

interface RustCloseWatcher {
  panelId: string;
  sawQueueEntry: boolean;
  resolve: (closed: boolean) => void;
}
const rustCloseWatchers: RustCloseWatcher[] = [];

function resolveRustWatcher(watcher: RustCloseWatcher, closed: boolean) {
  const index = rustCloseWatchers.indexOf(watcher);
  if (index >= 0) rustCloseWatchers.splice(index, 1);
  watcher.resolve(closed);
}

/** Resolves pending Rust-backed panel closes once the shared core settles them. */
function syncRustWatchers() {
  if (rustCloseWatchers.length === 0) return;
  const snapshot = getCloseSnapshot();
  const panelIds = new Set(getOpenPanels().map((panel) => panel.id));
  const entries = snapshot?.entries ?? [];
  for (const watcher of [...rustCloseWatchers]) {
    if (!panelIds.has(watcher.panelId)) {
      resolveRustWatcher(watcher, true);
      continue;
    }
    const entry = entries.find((item) => item.panelId === watcher.panelId);
    if (entry) {
      watcher.sawQueueEntry = true;
      continue;
    }
    if (watcher.sawQueueEntry) resolveRustWatcher(watcher, false);
  }
}

function rustClosePending(): PendingCloseState | null {
  const snapshot = getCloseSnapshot();
  if (!snapshot || !snapshot.awaiting) return null;
  const awaiting = snapshot.entries
    .filter((entry) => entry.phase === "awaiting")
    .sort((a, b) => a.weight - b.weight || Number(a.id) - Number(b.id));
  const base = awaiting[0];
  if (!base) return null;
  const items: PendingCloseItem[] = awaiting.map((entry) => {
    const panel = getPanelById(entry.panelId);
    const title = panel?.title ?? entry.kind;
    const prompt = entry.detail || entry.title || snapshot.detail || snapshot.title;
    return {
      panelId: entry.panelId,
      title,
      weight: entry.weight,
      prompt,
      source: "rust",
    };
  });
  return {
    needsDecision: snapshot.needsDecision || awaiting.some((entry) => entry.needsDecision),
    intent: awaiting.every((entry) => entry.removePanel) ? "panel" : "window",
    panelId: base.panelId,
    pluginId: getPanelOwner(base.kind) ?? base.kind,
    title: snapshot.title || getPanelById(base.panelId)?.title || base.kind,
    prompt: snapshot.detail || snapshot.title || base.detail || base.title,
    source: "rust",
    items,
    detail: snapshot.detail || undefined,
    confirmLabel: snapshot.confirmLabel || undefined,
    cancelLabel: snapshot.cancelLabel || undefined,
  };
}

function syncRustWindowClose() {
  if (rustWindowWaiters.length === 0) return;
  const result = MorinoCore.takeWindowCloseResult();
  if (result === 0) return;
  const waiters = rustWindowWaiters.splice(0);
  for (const resolve of waiters) resolve(result === 1);
}

function flushSurface() {
  try { MorinoSurface.flush(); } catch { /* isolated previews */ }
}

/** Synchronizes the shared Rust close queue into the TSX dialog projection. */
export function syncCloseCustody() {
  syncRustWatchers();
  syncRustWindowClose();
  syncPending();
}

/** Reactively syncs Rust close-queue snapshots without polling intervals. */
export function bindCloseCustodySync() {
  effect(() => {
    getCloseSnapshot();
    getOpenPanels();
    queueMicrotask(syncCloseCustody);
  });
}

export const getPendingClose = () => pendingClose();
export const isCloseCustodyBusy = () => closeQueueBusy();

/** Cancels all pending close prompts/guards when the frame layout is reset. */
export function resetCloseCustodyForFrameReset() {
  quitFailure.set(null);
  const current = entries.splice(0);
  for (const entry of current) {
    entry.cancelled = true;
    entry.settled = true;
    entry.phase = "done";
    try { entry.resolve(false); } catch { /* ignore */ }
  }
  for (const watcher of [...rustCloseWatchers]) resolveRustWatcher(watcher, false);
  for (const resolve of rustWindowWaiters.splice(0)) resolve(false);
  rustWindowRequest = null;
  windowCloseRequest = null;
  syncSuppressed = 0;
  pendingClose.set(null);
  closeQueueBusy.set(false);
  if (modalCloseActive) {
    modalCloseActive = false;
    setModalCloseActive(false);
  }
}

registerFrameTransientReset(resetCloseCustodyForFrameReset);

function orderedStages(): { id: string; root: TilingNode }[] {
  const stages = getStages() ?? [];
  const activeId = getActiveStageId();
  const activeIndex = stages.findIndex((stage) => stage.id === activeId);
  if (activeIndex <= 0) return stages;
  return [
    stages[activeIndex]!,
    ...stages.slice(0, activeIndex),
    ...stages.slice(activeIndex + 1),
  ];
}

function findLeafInStages(leafId: string) {
  for (const stage of orderedStages()) {
    const leaf = findLeaf(stage.root, leafId);
    if (leaf) return leaf;
  }
  return findLeaf(getTilingRoot(), leafId);
}

function findLeafForPanelInStages(panelId: string) {
  for (const stage of orderedStages()) {
    const leaf = findLeafContainingPanel(stage.root, panelId);
    if (leaf) return leaf;
  }
  return findLeafContainingPanel(getTilingRoot(), panelId);
}

function panelStillCurrent(entry: CloseEntry): boolean {
  const current = getPanelById(entry.panelId);
  return current !== null && current.kind === entry.kind;
}

function buildPendingItems(awaiting: CloseEntry[]): PendingCloseItem[] {
  const items: PendingCloseItem[] = [];
  const summarized = new Map<string, PendingCloseItem>();
  for (const entry of awaiting) {
    const contribution = getPanelContribution(entry.kind);
    const panel = getPanelById(entry.panelId);
    const summary = contribution?.closeSummary && panel
      ? contribution.closeSummary(createPanelRenderContext(() => getPanelById(entry.panelId) ?? panel))
      : null;
    if (summary) {
      const existing = summarized.get(entry.kind);
      if (existing) {
        if (summary !== existing.prompt) existing.prompt = summary;
        continue;
      }
      const item: PendingCloseItem = {
        panelId: entry.panelId,
        title: summary,
        weight: entry.weight,
        prompt: summary,
        source: entry.source,
      };
      summarized.set(entry.kind, item);
      items.push(item);
      continue;
    }
    items.push({
      panelId: entry.panelId,
      title: entry.panelTitle,
      weight: entry.weight,
      prompt: entry.prompt,
      source: entry.source,
    });
  }
  return items;
}

function windowCloseCopy(kind: WindowCloseKind) {
  if (kind === "quitClient") {
    return {
      title: t("window-confirm-quit-title"),
      detail: t("window-confirm-quit-detail"),
      action: t("window-confirm-quit-action"),
      cancel: t("common-cancel"),
    };
  }
  if (kind === "quitService") {
    return {
      title: t("window-confirm-quit-service-title"),
      detail: t("window-confirm-quit-service-detail"),
      action: t("window-confirm-quit-service-action"),
      cancel: t("common-cancel"),
    };
  }
  return {
    title: t("window-confirm-close-title"),
    detail: t("window-confirm-close-detail"),
    action: t("window-confirm-close-action"),
    cancel: t("common-cancel"),
  };
}

function syncPending() {
  if (syncSuppressed > 0) return;
  const awaiting = entries
    .filter((entry) => !entry.settled && !entry.cancelled && entry.phase === "awaiting")
    .sort((a, b) => a.weight - b.weight || a.id - b.id);

  let next: PendingCloseState | null = null;
  const base = awaiting[0];
  if (base) {
    const windowCopy = base.intent === "window"
      ? windowCloseCopy(base.windowKind ?? "closeWindow")
      : null;
    next = {
      needsDecision: awaiting.some(entry => !!entry.decision),
      intent: awaiting.some(entry => entry.intent === "window") ? "window" : "panel",
      panelId: base.panelId,
      pluginId: base.pluginId,
      title: windowCopy ? windowCopy.title : MorinoI18n.trTitle("workspace-close-tab-named", base.panelTitle),
      prompt: base.prompt,
      detail: windowCopy?.detail,
      confirmLabel: windowCopy?.action,
      cancelLabel: windowCopy?.cancel,
      windowKind: base.windowKind,
      source: base.source,
      items: buildPendingItems(awaiting),
    };
  }
  if (!next) next = rustClosePending();
  const busy = entries.some((entry) => !entry.settled && !entry.cancelled && entry.phase !== "done")
    || Boolean(next);
  if (closeQueueBusy() !== busy) closeQueueBusy.set(busy);
  pendingClose.set(next);
  if ((next !== null) !== modalCloseActive) {
    modalCloseActive = next !== null;
    setModalCloseActive(modalCloseActive);
  }
}

function finish(entry: CloseEntry, closed: boolean) {
  if (entry.settled) return;
  entry.settled = true;
  entry.phase = "done";
  const index = entries.indexOf(entry);
  if (index >= 0) entries.splice(index, 1);
  entry.resolve(closed);
  syncPending();
}

async function runEntry(entry: CloseEntry): Promise<void> {
  while (!entry.cancelled && !entry.settled) {
    if (entry.phase === "awaiting") return;
    if (!panelStillCurrent(entry)) {
      finish(entry, false);
      return;
    }
    const current = getPanelById(entry.panelId)!;
    entry.panelTitle = current.title;

    if (entry.step === "tsx") {
      const contribution = getPanelContribution(entry.kind);
      if (!contribution?.canClose) {
        entry.step = "rust";
        continue;
      }
      const ctx = createPanelRenderContext(() => getPanelById(entry.panelId) ?? current);
      let decision: CloseDecision;
      try {
        decision = await contribution.canClose(ctx);
      } catch {
        finish(entry, false);
        return;
      }
      // Guard against retirement, cancellation, or loss of the last-panel
      // eligibility while the plugin guard was in flight.
      if (entry.cancelled || entry.settled) return;
      if (!panelStillCurrent(entry)) {
        finish(entry, false);
        return;
      }
      if (decision.kind === "confirm" || decision.kind === "decide") {
        if (decision.kind === "decide") entry.decision = decision;
        entry.tsxConfirmed = true;
        entry.step = "rust";
        entry.prompt = decision.prompt;
        entry.source = "tsx";
        entry.phase = "awaiting";
        syncPending();
        return;
      }
      entry.step = "rust";
      continue;
    }

    if (entry.step === "rust") {
      if (!panelHasRustBackend(entry.kind)) {
        entry.step = "finalize";
        continue;
      }
      let rustDecision: ReturnType<typeof MorinoPlugins.checkClose>;
      try {
        rustDecision = MorinoPlugins.checkClose(
          getPluginRustBackendId(entry.pluginId) ?? entry.pluginId,
          current.resourceKey,
        );
      } catch {
        finish(entry, false);
        return;
      }
      if (rustDecision.kind === "confirm") {
        entry.step = "finalize";
        entry.prompt = rustDecision.prompt ?? entry.prompt;
        entry.source = "rust";
        if (!entry.tsxConfirmed) {
          entry.phase = "awaiting";
          syncPending();
          return;
        }
        continue;
      }
      entry.step = "finalize";
      continue;
    }

    if (entry.intent === "window") {
      finish(entry, true);
      return;
    }
    const wasOnly = getOpenPanels().length === 1;
    let closed = false;
    try {
      closed = MorinoCore.requestClosePanel(entry.panelId);
      flushSurface();
      syncSurfaceFromCore();
      closed = closed && getPanelById(entry.panelId) === null;
    } catch {
      closed = false;
    }
    if (closed && wasOnly) {
      const primary = getPrimaryPanelKind();
      const primaryResource = primary ? `${primary}:primary` : null;
      if (primary && primaryResource && current.resourceKey !== primaryResource) {
        openPanel(primary, current.workspaceKey, undefined, primaryResource);
      }
    }
    finish(entry, closed);
    return;
  }
}

/**
 * Sequentially negotiates closing `panelId` with the TSX `canClose` hook and
 * the owning Rust backend's `checkClose`. Simultaneous requests share one
 * close queue and aggregate their pending confirmations.
 */
export function requestClosePanel(panelId: string): Promise<boolean> {
  const pending = entries.find((entry) => entry.intent === "panel" && entry.panelId === panelId && !entry.settled);
  if (pending) return pending.promise;

  const target = getPanelById(panelId);
  if (!target) return Promise.resolve(false);
  if (panelHasRustBackend(target.kind) && !getPanelContribution(target.kind)?.canClose) {
    return requestRustClosePanel(panelId);
  }
  return enqueueClose(target, "panel");
}

function requestRustClosePanel(panelId: string): Promise<boolean> {
  return new Promise<boolean>((resolve) => {
    const watcher: RustCloseWatcher = { panelId, sawQueueEntry: false, resolve };
    rustCloseWatchers.push(watcher);
    let accepted = false;
    try {
      accepted = MorinoCore.requestClosePanel(panelId);
      flushSurface();
    } catch {
      accepted = false;
    }
    if (!accepted) {
      resolveRustWatcher(watcher, false);
      return;
    }
    syncSurfaceFromCore();
    syncCloseCustody();
  });
}

function enqueueClose(
  target: NonNullable<ReturnType<typeof getPanelById>>,
  intent: "panel" | "window",
  windowKind?: WindowCloseKind,
): Promise<boolean> {
  let resolve!: (closed: boolean) => void;
  const promise = new Promise<boolean>((settle) => {
    resolve = settle;
  });
  const entry: CloseEntry = {
    intent,
    windowKind,
    id: nextEntryId++,
    panelId: target.id,
    pluginId: target.pluginId,
    kind: target.kind,
    panelTitle: target.title,
    weight: getPanelSpec(target.kind)?.closeOrderWeight ?? 50,
    step: "tsx",
    phase: "running",
    prompt: t("workspace-close-explanation"),
    source: "tsx",
    cancelled: false,
    settled: false,
    tsxConfirmed: false,
    resolve,
    promise,
  };
  entries.push(entry);
  syncPending();
  void runEntry(entry);
  return promise;
}

/**
 * Runs every close guard on behalf of a window or app exit. Unlike panel close,
 * approval preserves every panel and its layout; any guard refusal aborts exit.
 */
export function requestWindowClose(kind: WindowCloseKind = "closeWindow"): Promise<boolean> {
  if (rustWindowRequest) return rustWindowRequest;
  if (windowCloseRequest) return windowCloseRequest;
  if (entries.some((entry) => !entry.settled && !entry.cancelled)) return Promise.resolve(false);
  const panels = getOpenPanels();
  const hasTsGuard = panels.some((panel) => Boolean(getPanelContribution(panel.kind)?.canClose));
  if (!hasTsGuard) {
    const code = MorinoCore.requestWindowClose(kind);
    flushSurface();
    if (code === 2) return Promise.resolve(true);
    if (code === 0) return Promise.resolve(false);
    rustWindowRequest = new Promise<boolean>((resolve) => {
      rustWindowWaiters.push(resolve);
      syncCloseCustody();
    }).finally(() => {
      rustWindowRequest = null;
    });
    return rustWindowRequest;
  }
  const guarded = panels.filter((panel) =>
    panelHasRustBackend(panel.kind) || Boolean(getPanelContribution(panel.kind)?.canClose),
  );
  if (guarded.length === 0) return Promise.resolve(true);
  windowCloseRequest = Promise.all(guarded.map((panel) => enqueueClose(panel, "window", kind)))
    .then((results) => results.every(Boolean))
    .finally(() => { windowCloseRequest = null; });
  return windowCloseRequest;
}

export function hasPendingWindowClose(): boolean {
  return entries.some((entry) => entry.intent === "window" && !entry.settled);
}

/** Closes every panel in `leaf` in leaf tab order. */
export function requestCloseLeaf(leaf: string): Promise<boolean> {
  const target = findLeafInStages(leaf);
  if (!target) return Promise.resolve(false);
  if (target.tabIds.length === 0) {
    collapseEmptyLeaf(target.id);
    return Promise.resolve(true);
  }
  const closes = target.tabIds.map((panelId) => requestClosePanel(panelId));
  return Promise.all(closes).then((results) => results.every(Boolean));
}

/** Closes every other panel in the leaf holding `resource` (a panel id), keeping it focused. */
export function requestCloseOtherPanels(resource: string): Promise<boolean> {
  const keep = getPanelById(resource);
  if (!keep) return Promise.resolve(false);
  const leaf = findLeafForPanelInStages(keep.id);
  if (!leaf) return Promise.resolve(false);
  const closes = leaf.tabIds
    .filter((panelId) => panelId !== keep.id)
    .map((panelId) => requestClosePanel(panelId));
  if (getPanelById(keep.id)) activatePanel(keep.id);
  if (closes.length === 0) return Promise.resolve(true);
  return Promise.all(closes).then((results) => results.every(Boolean));
}

/**
 * Drops pending close custody for panels already retired elsewhere, resolving
 * their in-flight requests as not closed and ignoring any late guard results.
 */
export function cancelRetiredClose(panelIds: string[]): void {
  const ids = new Set(panelIds);
  if (ids.size === 0) return;
  const matched = entries.filter((entry) => !entry.settled && ids.has(entry.panelId));
  if (matched.length === 0) return;
  syncSuppressed += 1;
  try {
    for (const entry of matched) {
      entry.cancelled = true;
      finish(entry, false);
    }
  } finally {
    syncSuppressed -= 1;
    syncPending();
  }
}

async function applyDecision(entry: CloseEntry, choice: "save" | "discard" | "keepOpen") {
  const decision = entry.decision;
  entry.decision = undefined;
  if (decision) {
    try {
      if (!await decision.decide(choice)) return finish(entry, false);
    } catch { return finish(entry, false); }
  }
  if (choice !== "keepOpen") await runEntry(entry);
}

export function confirmClosePanel(choice: "save" | "discard" = "save") {
  const awaiting = entries.filter((entry) => entry.phase === "awaiting" && !entry.cancelled);
  if (awaiting.length === 0) {
    const rust = getCloseSnapshot();
    if (rust?.awaiting) {
      try {
        if (rust.needsDecision) MorinoCore.decideClose(choice);
        else MorinoCore.confirmClose();
        flushSurface();
      } catch { /* isolated previews */ }
      syncSurfaceFromCore();
    }
    syncCloseCustody();
    return;
  }
  syncSuppressed += 1;
  try {
    for (const entry of awaiting) {
      if (entry.phase !== "awaiting") continue;
      entry.phase = "running";
      void applyDecision(entry, choice);
    }
  } finally {
    syncSuppressed -= 1;
    syncPending();
  }
}

/** Cancels every pending close request, including guards still in flight. */
export function cancelClosePanel() {
  const windowLevel = entries.some((entry) => !entry.settled && entry.intent === "window")
    || windowCloseRequest !== null
    || rustWindowRequest !== null;
  if (windowLevel) cancelQuitRequest();
  const active = entries.filter((entry) => !entry.settled);
  if (active.length === 0) {
    try {
      if (getCloseSnapshot()?.pending) {
        MorinoCore.cancelClose();
        flushSurface();
      }
    } catch { /* isolated previews */ }
    syncSurfaceFromCore();
    syncCloseCustody();
    return;
  }
  syncSuppressed += 1;
  try {
    for (const entry of active) {
      entry.cancelled = true;
      void applyDecision(entry, "keepOpen");
      finish(entry, false);
    }
  } finally {
    syncSuppressed -= 1;
    syncPending();
  }
}
