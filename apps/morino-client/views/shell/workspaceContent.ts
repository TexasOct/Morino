import type { PanelInstance } from "@morino/sdk";
import { collectLeaves } from "@/surface/model";
import { activePanel, getOpenPanels, getStages } from "@/surface/store";
import { activeWorkspace, workspace } from "@/state";

export interface WorkspaceContentItem {
  panel: PanelInstance;
  leafId: string;
  tucked: boolean;
  active: boolean;
}

export interface WorkspaceContentGroup {
  stageId: string;
  stageIndex: number;
  split: boolean;
  items: WorkspaceContentItem[];
}

/** Selected workspace key; `null` means no workspace is selected, not the first row. */
export function selectedWorkspaceKey(): string | null {
  return workspace().selectedWorkspaceKey ?? activeWorkspace()?.key ?? null;
}

export function panelBelongsToWorkspace(panel: PanelInstance, key: string | null): boolean {
  if (key === null) return panel.workspaceKey === null;
  // Legacy/default panels may not have adopted a key yet; never leak another workspace's panel.
  return panel.workspaceKey === key || panel.workspaceKey === null;
}

/**
 * Projects the current workspace's open panels in the same stage / leaf / tab
 * order as the tiling tree so the sidebar and right canvas always agree.
 */
export function workspaceContentGroups(): WorkspaceContentGroup[] {
  const key = selectedWorkspaceKey();
  const panels = new Map(
    getOpenPanels()
      .filter((panel) => panelBelongsToWorkspace(panel, key))
      .map((panel) => [panel.id, panel]),
  );
  const focused = activePanel()?.id ?? null;
  const groups: WorkspaceContentGroup[] = [];
  getStages().forEach((stage, stageIndex) => {
    const leaves = collectLeaves(stage.root);
    const items: WorkspaceContentItem[] = [];
    for (const leaf of leaves) {
      const tucked = stage.maximizedLeafId !== null && stage.maximizedLeafId !== leaf.id;
      for (const panelId of leaf.tabIds) {
        const panel = panels.get(panelId);
        if (!panel) continue;
        items.push({
          panel,
          leafId: leaf.id,
          tucked,
          active: focused === panel.id,
        });
      }
    }
    if (items.length === 0) return;
    groups.push({
      stageId: stage.id,
      stageIndex,
      split: leaves.length > 1,
      items,
    });
  });
  return groups;
}

export function workspaceContentPanels(): PanelInstance[] {
  return workspaceContentGroups().flatMap((group) => group.items.map((item) => item.panel));
}
