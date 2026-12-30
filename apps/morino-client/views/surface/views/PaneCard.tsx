import { TYPE } from "@morino/kit";
import {
  Card,
  glassOverlayStyle,
  glassPopupMacos,
  Icon,
  MOTION_CLASS,
} from "@morino/kit";
import type { PanelInstance } from "@morino/sdk";
import { computed, Text, token, View } from "nsh";
import { Menu } from "nsh/base";
import {
  getAddMenuEntries,
  getPanelSpec,
  renderPluginPanel,
} from "@/plugins/registry";
import { isCompactLayout, isSinglePaneLayout, t } from "@/state";
import { paneTarget } from "@/surface/drag/tabGesture";
import { ADD_MENU_POPUP_CLASS, AddMenuContent } from "@/surface/views/AddMenuContent";
import { asIconName } from "@morino/kit";
import { FocusBoundary } from "@/surface/views/FocusBoundary";
import { PaneHeader } from "@/surface/views/PaneHeader";
import { ConnectionRefreshPill } from "@/surface/views/ConnectionRefreshPill";
import { panelRequiresBackend } from "@/surface/connectionPillModel";
import { dispatch } from "@/host/actions";
import { getActivePreview, getTabDragSettleState, getTabDragState } from "@/surface/drag/coordinator";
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
            class={`h-[30px] flex-row items-center gap-1.5 rounded-full bg-primary px-3.5 shadow-sm ${MOTION_CLASS.button}`}
          >
            <Icon name="plus" size={14} tintColor={token("primary-foreground")} />
            <Text class={`${TYPE.mobileMeta} font-medium text-primary-foreground`}>
              {t("workspace-new-pane")}
            </Text>
          </View>
        }
        popupClass={ADD_MENU_POPUP_CLASS}
        popupStyle={glassOverlayStyle("menu")}
        popupMacos={glassPopupMacos()}
        popupStartingClass={MOTION_CLASS.menuStartingDown}
        popupEndingClass={MOTION_CLASS.menuEndingDown}
      >
        <AddMenuContent
          entries={entries}
          placement={{ leaf: props.leafId }}
          testIdPrefix="placeholder-add"
        />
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
    return Boolean(
      drag?.pointer &&
      drag.sourceLeafId === props.leafId &&
      (drag.preview?.hideSourceLeaf || drag.panelId === activeTab()?.id),
    );
  };
  const settlingSelf = () => {
    const settle = getTabDragSettleState();
    return Boolean(settle && settle.panelId === activeTab()?.id);
  };
  const previewing = () => {
    if (isSinglePaneLayout()) return false;
    return Boolean(getActivePreview()?.leafRects);
  };
  const activeRetainedPanels = computed<PanelInstance[]>(() => {
    const panel = activeTab();
    return panel && panel.mountMode === "retained" ? [panel] : [];
  });

  return (
    <Card
      ref={target}
      testID={previewing() ? undefined : `pane-leaf-${props.leafId}`}
      surface="pane"
      style={{
        opacity: draggedAway() || previewing() || settlingSelf() ? 0 : 1,
        pointerEvents: draggedAway() || settlingSelf() ? "none" : "auto",
      }}
      class={`flex-1 flex-col min-w-0 min-h-0 overflow-hidden shadow-sm ${
        isCompactLayout()
          ? "rounded-t-[20px] rounded-b-none border-x-0 border-b-0 border-border/45"
          : isMultiLeaf() && isFocused()
            ? "border-foreground/22"
            : "border-border/45"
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
          const panelId = panel().id;
          const panelContent = renderPluginPanel(panel().kind, ctx);
          return (
            <View class="flex-1 flex-col min-w-0 min-h-0">
              <PaneHeader
                panel={panel()}
                leafId={props.leafId}
                ctx={ctx}
                multiLeaf={isMultiLeaf()}
              />
              <View class="relative flex-1 flex-col min-w-0 min-h-0">
                <FocusBoundary
                  resource={panelId}
                  class="flex-1 flex-col min-w-0 min-h-0"
                >
                  {panelContent}
                </FocusBoundary>
                <If when={panelRequiresBackend(panel().kind)}>
                  <ConnectionRefreshPill scope={{ kind: "panel", panel }} />
                </If>
              </View>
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
