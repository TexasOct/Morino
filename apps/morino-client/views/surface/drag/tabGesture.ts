import { cleanup, type ViewRef } from "nsh";
import { dispatch } from "@/host/actions";
import { getLeafForPanel, getPanelById } from "@/surface/store";
import { getPanelSpec } from "@/plugins/registry";
import { captureDragGeometry, paneTarget, segmentTarget, stageTarget } from "@/surface/drag/geometry";
import { prepareTabDragGeometry } from "@/surface/drag/coordinator";

export { paneTarget };

export interface TabGestureOptions {
  stageId?: () => string;
  leafId?: () => string;
  standalone?: boolean;
  source?: "tab" | "header";
  disabled?: () => boolean;
}

/**
 * Starts a tab/header drag with a one-time geometry snapshot, then forwards
 * pointer points through the framework actions. Follows Rust's responder
 * semantics: horizontal scrolling does not reclaim an active drag.
 */
export function tabGesture(resource: () => string, options: TabGestureOptions = {}) {
  const fixed = () => {
    const panel = getPanelById(resource());
    return panel ? getPanelSpec(panel.kind)?.dragPolicy === "fixed" : false;
  };
  const blocked = () => Boolean(options.disabled?.()) || fixed();
  let node: ViewRef | null = null;
  let started: Promise<boolean> | null = null;
  let active = false;
  let seq = 0;
  let latest: { x: number; y: number } | null = null;
  let releasePending = true;
  let registered = false;

  cleanup(() => {
    active = false;
    seq += 1;
    started = null;
  });

  function setNode(next: ViewRef | null) {
    node = next;
    if (!next || registered) return;
    if (options.stageId && options.standalone) {
      stageTarget(options.stageId)(next);
      registered = true;
    } else if (options.stageId && options.leafId) {
      segmentTarget(options.stageId, options.leafId)(next);
      registered = true;
    }
  }

  async function pump(x: number, y: number, release: boolean) {
    latest = { x, y };
    const promise = started;
    if (!promise) return;
    const ticket = ++seq;
    let ok = false;
    try {
      ok = await promise;
    } catch {
      ok = false;
    }
    if (ticket !== seq || !active) return;
    if (!release) releasePending = false;
    if (!ok) {
      active = false;
      started = null;
      return;
    }
    await dispatch({ type: "UpdateTabDrag", point: { x, y } });
    if (ticket !== seq || !active) return;
    if (release && started === promise) {
      active = false;
      started = null;
      await dispatch({ type: "FinishTabDrag" });
    }
  }

  async function begin(pageX: number, pageY: number) {
    active = true;
    releasePending = true;
    seq += 1;
    latest = { x: pageX, y: pageY };
    const resourceId = resource();
    const leafId = getLeafForPanel(resourceId)?.id ?? "";
    const geometry = await captureDragGeometry({
      sourceLeafId: leafId,
      sourceKind: options.source ?? "tab",
      pointer: { x: pageX, y: pageY },
      tabNode: node,
    });
    if (!active) return;
    prepareTabDragGeometry(geometry);
    const promise = dispatch({ type: "BeginTabDrag", resource: resourceId });
    started = promise;
    const ok = await promise;
    if (!active) return;
    if (!ok) {
      active = false;
      started = null;
      return;
    }
    if (latest) void pump(latest.x, latest.y, releasePending);
  }

  return {
    ref: setNode,
    onMoveShouldSetResponderCapture: (_: unknown, g: { dx: number; dy: number }) =>
      !blocked() && Math.hypot(g.dx, g.dy) > 5,
    onResponderGrant: (e: { pageX: number; pageY: number }) => {
      if (blocked()) return false;
      void begin(e.pageX, e.pageY);
      return true;
    },
    onResponderMove: (e: { pageX: number; pageY: number }) => {
      releasePending = false;
      if (started) void pump(e.pageX, e.pageY, false);
      else if (latest) {
        latest = { x: e.pageX, y: e.pageY };
        releasePending = false;
      }
    },
    onResponderRelease: (e: { pageX: number; pageY: number }) => {
      releasePending = true;
      if (started) void pump(e.pageX, e.pageY, true);
      else if (latest) latest = { x: e.pageX, y: e.pageY };
    },
    onResponderTerminationRequest: () => false,
    onResponderTerminate: () => {
      active = false;
      seq += 1;
      const hadDrag = started !== null;
      started = null;
      if (hadDrag) void dispatch({ type: "CancelTabDrag" });
    },
  };
}
