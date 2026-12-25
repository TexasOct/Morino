import type { LifecycleEvent, PanelInstance } from "@morino/sdk";
import { cleanup, effect, untracked } from "nsh";
import { getPanelContribution, isPluginBlocked } from "@/plugins/registry";
import { isSinglePaneLayout, workspace } from "@/state";
import { createPanelRenderContext, getActivePanelId, getMainPageId, getOpenPanels, getPanelById, visiblePanelIds } from "@/surface/store";

/** Compare committed projections. Focusing a split sibling leaves the old pane visible. */
function panelKey(panel: PanelInstance): string {
  return `${panel.workspaceKey ?? ""}|${panel.resourceKey}`;
}

export function bindPanelLifecycle() {
  let previous = new Map<string, PanelInstance>();
  let visible = new Set<string>();
  let focused = "";
  let workspaceKey: string | null = null;
  function emit(panel: PanelInstance, event: LifecycleEvent) {
    if (isPluginBlocked(panel.pluginId)) return;
    const handler = getPanelContribution(panel.kind)?.onLifecycle;
    if (handler) handler(createPanelRenderContext(() => getPanelById(panel.id) ?? panel), event);
  }
  function commit(panels: PanelInstance[], shown: Set<string>, activeKey: string, key: string | null) {
    const next = new Map(panels.map((panel) => [panelKey(panel), panel]));
    const oldFocus = previous.get(focused);
    if (oldFocus && focused !== activeKey) emit(oldFocus, "blurred");
    for (const [id, panel] of previous) {
      if (visible.has(id) && !shown.has(id)) emit(panel, "hidden");
      if (!next.has(id)) emit(panel, "disposed");
    }
    for (const panel of panels) {
      const id = panelKey(panel);
      if (workspaceKey !== key && previous.has(id)) emit(panel, "workspaceChanged");
      if (shown.has(id) && !visible.has(id)) emit(panel, "shown");
    }
    const newFocus = next.get(activeKey);
    if (newFocus && focused !== activeKey) emit(newFocus, "focused");
    previous = next;
    visible = shown;
    focused = activeKey;
    workspaceKey = key;
  }
  effect(() => {
    const panels = getOpenPanels();
    const activeId = getMainPageId() ? "" : getActivePanelId();
    const visibleIds = !activeId ? new Set<string>() : isSinglePaneLayout() ? new Set([activeId]) : visiblePanelIds();
    const visibleKeys = new Set<string>();
    for (const panel of panels) {
      if (visibleIds.has(panel.id)) visibleKeys.add(panelKey(panel));
    }
    const activePanel = panels.find((panel) => panel.id === activeId);
    const key = workspace().selectedWorkspaceKey ?? null;
    untracked(() => commit(panels, visibleKeys, activePanel ? panelKey(activePanel) : "", key));
  });
  cleanup(() => commit([], new Set(), "", null));
}
