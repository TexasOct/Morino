import { TYPE } from "@morino/kit";
import {
  Card,
  Icon,
  MOTION_CLASS,
} from "@morino/kit";
import type { PanelInstance } from "@morino/sdk";
import { computed, Text, token, View } from "nsh";
import { Menu, MenuItem } from "nsh/base";
import {
  getAddMenuEntries,
  getPanelSpec,
  renderPluginPanel,
} from "@/plugins/registry";
import { isCompactLayout, isSinglePaneLayout, t } from "@/state";
import { paneTarget } from "@/surface/drag/tabGesture";
import { AddMenuItemIcon } from "@/surface/views/AddMenuItemIcon";
import { asIconName } from "@morino/kit";
import { FocusBoundary } from "@/surface/views/FocusBoundary";
import { PaneHeader } from "@/surface/views/PaneHeader";
import { dispatch } from "@/host/actions";
import { getTabDragState } from "@/surface/drag/coordinator";
import { collectLeaves, findLeaf } from "@/surface/model";
import {
  createPanelRenderContext,
  getFocusedLeafId,
  getMergedAddMenuEntries,
  getOpenPanels,
  getTilingRoot,
} from "@/surface/store";

function PanePlaceholder(props: { leafId: string }) {
  const entries = computed(() => getMergedAddMenuEntries(getAddMenuEntries()));
  return (
    <View
      testID="pane-placeholder"
      class="flex-1 items-center justify-center gap-2"
      onPress={() => void dispatch({ type: "FocusLeaf", leaf: props.leafId })}
    >
      <Menu
        trigger={
          <View
            testID="pane-placeholder-add-menu"
            class={`h-[30px] flex-row items-center gap-1.5 rounded-[8px] bg-primary px-3 shadow-sm ${MOTION_CLASS.button}`}
          >
            <Icon name="plus" size={14} tintColor={token("primary-foreground")} />
            <Text class={`${TYPE.mobileMeta} font-medium text-primary-foreground`}>
              {t("workspace-new-pane")}
            </Text>
          </View>
        }
        popupClass={`min-w-[176px] rounded-[10px] border border-border bg-popover p-1 shadow-md ${MOTION_CLASS.menuPopup}`}
        popupStartingClass={MOTION_CLASS.menuStartingDown}
        popupEndingClass={MOTION_CLASS.menuEndingDown}
      >
        <Each of={entries()} key={(entry) => entry.id}>
          {(entry) => (
            <MenuItem
              disabled={entry().disabled}
              testID={`placeholder-add-${entry().id}`}
              onSelect={() => void dispatch({
                type: "InvokeAddMenu",
                kind: entry().panelKind,
                id: entry().id,
                placement: { leaf: props.leafId },
              })}
              class="flex-row items-center gap-2 rounded-[6px] px-2.5 py-1.5 hover:bg-hover focus:bg-hover"
            >
              <AddMenuItemIcon entry={entry()} size={14} />
              <Text class={`${TYPE.small} text-popover-foreground`}>{entry().label}</Text>
            </MenuItem>
          )}
        </Each>
      </Menu>
    </View>
  );
}

/** Renders one tiling leaf: selected tab identity in the header and its active body. */
export function PaneCard(props: { leafId: string }) {
  const target = paneTarget(() => props.leafId);
  const allPanels = () => getOpenPanels();
  const leaf = computed(() => findLeaf(getTilingRoot(), props.leafId));
  const isMultiLeaf = computed(
    () => !isSinglePaneLayout() && collectLeaves(getTilingRoot()).length > 1,
  );
  const isFocused = () => getFocusedLeafId() === props.leafId;
  const activeTab = computed<PanelInstance | null>(() => {
    const id = leaf()?.activeTabId;
    if (!id) return null;
    return allPanels().find((panel) => panel.id === id) ?? null;
  });
  const activeInlinePanels = computed<PanelInstance[]>(() => {
    const panel = activeTab();
    return panel && panel.mountMode === "inline" ? [panel] : [];
  });
  const draggedAway = () => {
    const drag = getTabDragState();
    return Boolean(drag?.preview?.hideSourceLeaf && drag.sourceLeafId === props.leafId);
  };
  const previewing = () => {
    if (isSinglePaneLayout()) return false;
    const drag = getTabDragState();
    return Boolean(drag?.preview?.leafRects);
  };
  const activeRetainedPanels = computed<PanelInstance[]>(() => {
    const panel = activeTab();
    return panel && panel.mountMode === "retained" ? [panel] : [];
  });

  return (
    <Card
      viewRef={target}
      testID={previewing() ? undefined : `pane-leaf-${props.leafId}`}
      surface="pane"
      style={{ opacity: draggedAway() || previewing() ? 0 : 1, pointerEvents: draggedAway() ? "none" : "auto" }}
      class={`flex-1 flex-col min-w-0 min-h-0 overflow-hidden shadow-sm ${
        isMultiLeaf() && isFocused() ? "border-ring/55" : "border-border/45"
      }`}
    >
      {/* Header for active retained panel (body lives in RetainedLayer). */}
      <Each of={activeRetainedPanels()} key={(panel) => panel.id}>
        {(panel) => {
          const ctx = createPanelRenderContext(panel);
          return (
            <View
              class="flex-1 flex-col min-w-0 min-h-0"
              style={{ pointerEvents: "box-none" }}
            >
              <PaneHeader
                panel={panel()}
                leafId={props.leafId}
                ctx={ctx}
                multiLeaf={isMultiLeaf()}
              />
              <View
                class="flex-1 min-w-0 min-h-0"
                style={{ pointerEvents: "none" }}
              />
            </View>
          );
        }}
      </Each>

      {/* Inline active panel body; focus entering it activates this tab and leaf. */}
      <Each of={activeInlinePanels()} key={(panel) => panel.id}>
        {(panel) => {
          const ctx = createPanelRenderContext(panel);
          return (
            <View class="flex-1 flex-col min-w-0 min-h-0">
              <PaneHeader
                panel={panel()}
                leafId={props.leafId}
                ctx={ctx}
                multiLeaf={isMultiLeaf()}
              />
              <FocusBoundary
                resource={panel().id}
                class="flex-1 flex-col min-w-0 min-h-0"
              >
                {renderPluginPanel(panel().kind, ctx)}
              </FocusBoundary>
            </View>
          );
        }}
      </Each>

      <If when={!activeTab()}>
        <PanePlaceholder leafId={props.leafId} />
      </If>
    </Card>
  );
}
