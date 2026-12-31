import { TYPE } from "@morino/kit";
import type { PanelInstance } from "@morino/sdk";
import { GLASS_CLASS, glassLiftedShadow, glassOverlayStyle, glassPopupMacos, glassShadow, LAYOUT, MenuGlassPrimer, menuPopupClass, MOTION_CLASS, Icon, StatusDot, type IconName, type StatusTone } from "@morino/kit";
import type { JSX } from "nsh";
import { computed, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, ContextMenu, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { getAddMenuEntries, getPanelContribution, getPanelSpec } from "@/plugins/registry";
import { isCompactLayout, t, uiTypeStyle } from "@/state";
import { ADD_MENU_POPUP_CLASS, AddMenuContent } from "@/surface/views/AddMenuContent";
import { asIconName } from "@morino/kit";
import { dispatch } from "@/host/actions";
import { CorePanelLeading } from "morino-client/native";
import { collectLeaves } from "@/surface/model";
import {
  createPanelRenderContext,
  getActiveStageId,
  getFocusedLeafId,
  getMergedAddMenuEntries,
  getOpenPanels,
  getPanelById,
  getStages,
  invokeRustTabMenuEntry,
  readRustTabMenuEntries,
} from "@/surface/store";
import { bindStripNode, stageTarget } from "@/surface/drag/geometry";
import { tabGesture } from "@/surface/drag/tabGesture";
import { createGuardedMenuOpen, isSurfaceBlocked } from "@/surface/guards/gates";
import { getTabDragState } from "@/surface/drag/coordinator";

interface TopLeafSpec {
  leafId: string;
  panel: PanelInstance;
  tucked: boolean;
}

interface TopStageSpec {
  stageId: string;
  split: boolean;
  leaves: TopLeafSpec[];
}

function currentTopStages(): TopStageSpec[] {
  const panels = new Map(getOpenPanels().map((panel) => [panel.id, panel]));
  return getStages().flatMap((stage) => {
    const stageLeaves = collectLeaves(stage.root);
    const leaves = stageLeaves.flatMap((leaf) => {
      const panelId = leaf.activeTabId ?? leaf.tabIds[0];
      const panel = panelId ? panels.get(panelId) : undefined;
      if (!panel) return [];
      return [{
        leafId: leaf.id,
        panel,
        tucked: stage.maximizedLeafId !== null && stage.maximizedLeafId !== leaf.id,
      }];
    });
    if (leaves.length === 0) return [];
    return [{ stageId: stage.id, split: stageLeaves.length > 1, leaves }];
  });
}

function stageTuckedPanels(stageId: string): PanelInstance[] {
  const stage = getStages().find((entry) => entry.id === stageId);
  if (!stage?.maximizedLeafId) return [];
  const panels = new Map(getOpenPanels().map((panel) => [panel.id, panel]));
  return collectLeaves(stage.root)
    .filter((leaf) => leaf.id !== stage.maximizedLeafId)
    .flatMap((leaf) => leaf.tabIds.flatMap((id) => {
      const panel = panels.get(id);
      return panel ? [panel] : [];
    }));
}

function currentTuckedPanels(): PanelInstance[] {
  return stageTuckedPanels(getActiveStageId());
}

function TabContextMenu(props: { panelId: string; split: boolean; children?: JSX.Element }) {
  const ctx = computed(() => {
    const panel = getPanelById(props.panelId);
    return panel ? createPanelRenderContext(() => getPanelById(props.panelId) ?? panel) : null;
  });
  const entries = computed(() => {
    const panel = getPanelById(props.panelId);
    const renderCtx = ctx();
    if (!panel || !renderCtx) return [];
    return getPanelContribution(panel.kind)?.tabMenuEntries?.(renderCtx) ?? [];
  });
  const inlineEditorActive = () => Boolean(getPanelById(props.panelId)?.inlineEditorActive);
  const close = () => void dispatch({ type: "ClosePanel", resource: props.panelId });
  return (
    <ContextMenu
      disabled={isSurfaceBlocked() || inlineEditorActive()}
      trigger={props.children}
      popupClass={menuPopupClass("min-w-[176px]")}
      popupStyle={glassOverlayStyle("menu")}
      popupMacos={glassPopupMacos()}
      popupStartingClass={MOTION_CLASS.menuStartingDown}
      popupEndingClass={MOTION_CLASS.menuEndingDown}
    >
      <MenuGlassPrimer />
      <MenuItem
        testID={`top-tab-menu-close-${props.panelId}`}
        disabled={isSurfaceBlocked()}
        onSelect={close}
        class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
      >
        <Icon name="close" size={13} tintColor={token("icon")} />
        <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-close-tab")}</Text>
      </MenuItem>
      <Each of={readRustTabMenuEntries(props.panelId)} key={(entry) => entry.id}>
        {(entry) => (
          <MenuItem
            testID={`top-tab-menu-rust-${entry().id}`}
            disabled={isSurfaceBlocked() || entry().disabled}
            onSelect={() => {
              if (entry().id === "rename") {
                void dispatch({ type: "FocusPanel", resource: props.panelId });
              }
              invokeRustTabMenuEntry(props.panelId, entry().id);
            }}
            class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
          >
            <Icon
              name={asIconName(entry().icon)}
              size={13}
              tintColor={token("icon")}
            />
            <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{entry().label}</Text>
          </MenuItem>
        )}
      </Each>
      <Each of={entries()} key={(entry) => entry.id}>
        {(entry) => (
          <MenuItem
            testID={`top-tab-menu-${entry().id}`}
            disabled={isSurfaceBlocked() || (entry().disabled?.() ?? false)}
            onSelect={() => {
              const renderCtx = ctx();
              if (renderCtx) entry().onSelect(renderCtx);
            }}
            class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
          >
            <Icon
              name={asIconName(entry().icon)}
              size={13}
              tintColor={token("icon")}
            />
            <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{entry().label}</Text>
          </MenuItem>
        )}
      </Each>
      <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
      <If
        when={props.split}
        else={
          <>
            <MenuItem
              testID="top-tab-menu-split-horizontal"
              disabled={isSurfaceBlocked()}
              onSelect={() => { const leaf = getLeafForPanelId(props.panelId); if (leaf) void dispatch({ type: "SplitLeaf", leaf, axis: "horizontal" }); }}
              class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
            >
              <Icon name="columns-2" size={13} tintColor={token("icon")} />
              <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-split-horizontal")}</Text>
            </MenuItem>
            <MenuItem
              testID="top-tab-menu-split-vertical"
              disabled={isSurfaceBlocked()}
              onSelect={() => { const leaf = getLeafForPanelId(props.panelId); if (leaf) void dispatch({ type: "SplitLeaf", leaf, axis: "vertical" }); }}
              class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
            >
              <Icon name="rows-2" size={13} tintColor={token("icon")} />
              <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-split-vertical")}</Text>
            </MenuItem>
          </>
        }
      >
        <MenuItem
          testID="top-tab-menu-detach"
          disabled={isSurfaceBlocked()}
          onSelect={() => {
            const leaf = getLeafForPanelId(props.panelId);
            if (leaf) void dispatch({ type: "DetachLeafToStage", leaf });
          }}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="external-link" size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-detach-pane")}</Text>
        </MenuItem>
      </If>
    </ContextMenu>
  );
}

function panelIcon(panel: PanelInstance): IconName {
  return asIconName(panel.icon || getPanelSpec(panel.kind)?.icon || "stack");
}

function panelStatusTone(panel: PanelInstance): StatusTone {
  switch (panel.status) {
    case "running": return "running";
    case "done": return "done";
    case "error": return "error";
    default: return "idle";
  }
}

function statusDot(panel: PanelInstance) {
  return panel.status !== "idle" ? <StatusDot tone={panelStatusTone(panel)} size={6} /> : null;
}

/** Finds the leaf holding a panel resource in the current stages. */
function getLeafForPanelId(panelId: string): string | null {
  for (const stage of getStages()) {
    for (const leaf of collectLeaves(stage.root)) {
      if (leaf.tabIds.includes(panelId)) return leaf.id;
    }
  }
  return null;
}

function StandaloneStageTab(props: { spec: () => TopStageSpec }) {
  const panel = () => props.spec().leaves[0]!.panel;
  const isActive = () => getActiveStageId() === props.spec().stageId;
  const gesture = tabGesture(() => panel().id, {
    stageId: () => props.spec().stageId,
    standalone: true,
    disabled: isSurfaceBlocked,
  });
  const hovered = signal(false);
  const closeHovered = signal(false);
  const closeVisible = () => hovered() || (isCompactLayout() && isActive());
  return (
    <TabContextMenu panelId={panel().id} split={false}>
    <View
      {...gesture}
      testID="top-tab-standalone"
      desktop={{ windowDrag: false }}
      class={`relative flex-row items-center flex-none rounded-full border-[0.5px] ${isActive() ? "border-glass-edge bg-selected-row" : hovered() ? "border-transparent bg-glass-fill" : "border-transparent"}`}
      style={{
        height: LAYOUT.titlebarTabHeight,
        opacity: getTabDragState()?.panelId === panel().id ? 0.42 : 1,
        boxShadow: isActive() ? glassLiftedShadow() : undefined,
      }}
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={() => hovered.set(false)}
    >
      <BaseButton
        testID={`top-tab-standalone-${panel().id}`}
        selected={isActive()}
        disabled={isSurfaceBlocked()}
        onPress={() => {
          void dispatch({ type: "ActivateStage", stage: props.spec().stageId });
        }}
        class={`flex-row items-center gap-1 h-full min-w-[120px] max-w-[176px] overflow-hidden rounded-full pl-2.5 pr-6 ${MOTION_CLASS.row}`}
      >
        <If
          when={panel().nativeChrome}
          else={
            <>
              <Icon
                name={panelIcon(panel())}
                size={15}
                tintColor={token(isActive() || hovered() ? "icon-active" : "icon")}
              />
              {statusDot(panel())}
            </>
          }
        >
          <View
            class={`flex-row items-center ${isActive() || hovered() ? "text-icon-active" : "text-icon"}`}
          >
            <CorePanelLeading panelId={panel().id} />
          </View>
        </If>
        <Text
          class={`min-w-0 flex-1 truncate ${TYPE.secondary} ${isActive() ? "font-medium text-foreground" : hovered() ? "text-foreground" : "text-muted-foreground opacity-80"}`}
          style={{ numberOfLines: 1, lineHeight: 16, textOverflow: "ellipsis" }}
        >
          {panel().title}
        </Text>
      </BaseButton>
      <BaseButton
        testID={`close-tab-${panel().id}`}
        accessibilityLabel={t("workspace-close-tab")}
        disabled={isSurfaceBlocked()}
        onPress={() => void dispatch({ type: "ClosePanel", resource: panel().id })}
        onMouseEnter={() => closeHovered.set(true)}
        onMouseLeave={() => closeHovered.set(false)}
        class={`items-center justify-center rounded-full hover:bg-foreground/8 ${MOTION_CLASS.iconButton}`}
        style={{
          position: "absolute",
          right: 2,
          top: 5.5,
          width: 20,
          height: 20,
          opacity: closeVisible() ? (closeHovered() ? 1 : 0.6) : 0,
          pointerEvents: closeVisible() ? "auto" : "none",
        }}
      >
        <Icon name="close" size={11.25} tintColor={token("icon")} />
      </BaseButton>
    </View>
    </TabContextMenu>
  );
}

function SplitGroupStage(props: { spec: () => TopStageSpec }) {
  const leaves = () => props.spec().leaves;
  const stageId = () => props.spec().stageId;
  const isActiveStage = () => getActiveStageId() === stageId();
  const firstLeaf = () => leaves()[0]?.leafId;
  const secondLeaf = () => leaves()[1]?.leafId;
  const activeLeaf = () =>
    getStages().find((stage) => stage.id === stageId())?.activeLeafId ?? firstLeaf() ?? "";
  const tuckedPanels = () => stageTuckedPanels(stageId());
  const splitMenu = createGuardedMenuOpen();
  const groupRef = stageTarget(() => stageId());
  return (
    <View
      ref={groupRef}
      testID="top-tab-split-group"
      desktop={{ windowDrag: false }}
      class={`flex-row items-center flex-none gap-[2px] p-[2.5px] overflow-hidden ${GLASS_CLASS.track}`}
      style={{ height: LAYOUT.topSplitGroupHeight, boxShadow: glassShadow() }}
    >
      <Each of={leaves()} key={(leaf) => leaf.leafId}>
        {(leaf) => {
          const gesture = tabGesture(() => leaf().panel.id, {
            stageId,
            leafId: () => leaf().leafId,
            disabled: isSurfaceBlocked,
          });
          const isFocused = () =>
            isActiveStage() && getFocusedLeafId() === leaf().leafId;
          return (
            <TabContextMenu panelId={leaf().panel.id} split={true}>
            <View
              {...gesture}
              testID="top-tab-split-segment"
              class="flex-row items-center h-full rounded-full"
              style={{ opacity: 1 }}
            >
              <BaseButton
                selected={isFocused()}
                disabled={isSurfaceBlocked()}
                onPress={() => {
                  if (leaf().tucked) {
                    void dispatch({ type: "RestoreTucked", resource: leaf().panel.id });
                  } else {
                    void dispatch({
                      type: "FocusStageLeaf",
                      stage: stageId(),
                      leaf: leaf().leafId,
                    });
                  }
                }}
                class={`flex-row items-center gap-1 h-full min-w-[120px] max-w-[156px] rounded-full px-2.5 ${
                  isFocused() ? "bg-selected-row" : "hover:bg-glass-fill"
                } ${MOTION_CLASS.row}`}
                style={{ boxShadow: isFocused() ? glassLiftedShadow() : undefined }}
              >
                <If
                  when={leaf().panel.nativeChrome}
                  else={
                    <>
                      <Icon
                        name={panelIcon(leaf().panel)}
                        size={12}
                        tintColor={token(isFocused() ? "icon-active" : "icon")}
                      />
                      {statusDot(leaf().panel)}
                    </>
                  }
                >
                  <View
                    class={`flex-row items-center ${isFocused() ? "text-icon-active" : "text-icon"}`}
                  >
                    <CorePanelLeading panelId={leaf().panel.id} />
                  </View>
                </If>
                <Text
                  class={`min-w-0 flex-1 truncate ${TYPE.secondary} ${isFocused() ? "font-medium text-foreground" : "text-muted-foreground"}`}
                  style={{ numberOfLines: 1, textOverflow: "ellipsis" }}
                >
                  {leaf().panel.title}
                </Text>
              </BaseButton>
            </View>
            </TabContextMenu>
          );
        }}
      </Each>
      <If when={leaves().length > 1}>
        <View class="w-px h-[14px] bg-border/60 mx-[1px] flex-none" />
        <Menu
          open={splitMenu.open()}
          onOpenChange={splitMenu.onOpenChange}
          trigger={
            <View
              testID="top-tab-split-menu"
            class="h-full w-[26px] items-center justify-center rounded-full hover:bg-foreground/8"
            style={{ pointerEvents: isSurfaceBlocked() ? "none" : "auto", opacity: isSurfaceBlocked() ? 0.45 : 1 }}
          >
            <Icon
              name="columns-2"
              size={14}
              tintColor={token(isActiveStage() ? "icon-active" : "icon")}
            />
          </View>
        }
        popupClass={menuPopupClass("min-w-[172px]")}
        popupStyle={glassOverlayStyle("menu")}
        popupMacos={glassPopupMacos()}
        popupStartingClass={MOTION_CLASS.menuStartingDown}
        popupEndingClass={MOTION_CLASS.menuEndingDown}
      >
        <MenuGlassPrimer />
        <MenuItem
          testID="group-menu-flip"
          disabled={isSurfaceBlocked() || leaves().length <= 1}
          onSelect={() => {
            void (async () => {
              await dispatch({ type: "ActivateStage", stage: stageId() });
              await dispatch({ type: "FlipSplitAxis", index: 0 });
            })();
          }}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="columns-2" size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-flip-split")}</Text>
        </MenuItem>
        <MenuItem
          testID="group-menu-swap"
          disabled={isSurfaceBlocked() || !firstLeaf() || !secondLeaf()}
          onSelect={() => {
            if (firstLeaf() && secondLeaf()) {
              void dispatch({
                type: "SwapStageLeaves",
                stage: stageId(),
                first: firstLeaf()!,
                second: secondLeaf()!,
              });
            }
          }}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="replace" size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-swap-panes")}</Text>
        </MenuItem>
        <MenuItem
          testID="group-menu-equalize"
          onSelect={() => {
            void (async () => {
              await dispatch({ type: "ActivateStage", stage: stageId() });
              await dispatch({ type: "EqualizeSplits" });
            })();
          }}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="layout-dashboard" size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-equalize-splits")}</Text>
        </MenuItem>
        <MenuItem
          testID="group-menu-detach"
          disabled={isSurfaceBlocked() || !activeLeaf()}
          onSelect={() => {
            if (activeLeaf()) {
              void dispatch({ type: "DetachLeafToStage", leaf: activeLeaf() });
            }
          }}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="external-link" size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{t("workspace-detach-pane")}</Text>
        </MenuItem>
        <If when={tuckedPanels().length > 0}>
          <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
          <Each of={tuckedPanels()} key={(panel) => panel.id}>
            {(panel) => (
              <MenuItem
                onSelect={() => void dispatch({ type: "RestoreTucked", resource: panel().id })}
                class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
              >
                <Icon name="panel-right-open" size={13} tintColor={token("icon")} />
                <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{panel().title}</Text>
              </MenuItem>
            )}
          </Each>
        </If>
      </Menu>
      </If>
    </View>
  );
}

function TuckedStrip(props: { tabs: () => PanelInstance[] }) {
  const limit = () => (isCompactLayout() ? 1 : 2);
  const visible = () => props.tabs().slice(0, limit());
  const overflow = () => props.tabs().slice(limit());
  const tuckedMenu = createGuardedMenuOpen();
  return (
    <View testID="titlebar-tucked-strip" class="flex-row items-center gap-0.5 min-w-0">
      <Each of={visible()} key={(panel) => panel.id}>
        {(panel) => (
          <BaseButton
            testID="titlebar-tucked-item"
            disabled={isSurfaceBlocked()}
            onPress={() => void dispatch({ type: "RestoreTucked", resource: panel().id })}
            class={`h-[31px] flex-row items-center gap-1 rounded-full border border-border/45 px-2.5 bg-foreground/5 hover:bg-foreground/10 max-w-[175px] ${MOTION_CLASS.row}`}
          >
            <Icon
              name={panelIcon(panel())}
              size={14}
              tintColor={token("icon")}
            />
            <Text class={`${TYPE.secondary} text-foreground`} style={{ numberOfLines: 1 }}>
              {panel().title}
            </Text>
          </BaseButton>
        )}
      </Each>
      <If when={overflow().length > 0}>
        <Menu
          open={tuckedMenu.open()}
          onOpenChange={tuckedMenu.onOpenChange}
          trigger={
            <View
              testID="titlebar-tucked-menu"
              class="h-[31px] px-2.5 items-center justify-center rounded-full border border-border/45 bg-foreground/5 hover:bg-foreground/10"
              style={{ pointerEvents: isSurfaceBlocked() ? "none" : "auto", opacity: isSurfaceBlocked() ? 0.45 : 1 }}
            >
              <Text class={`${TYPE.secondary} text-foreground`}>{`+${overflow().length}`}</Text>
            </View>
          }
          popupClass={menuPopupClass("min-w-[168px]")}
          popupStyle={glassOverlayStyle("menu")}
          popupMacos={glassPopupMacos()}
          popupStartingClass={MOTION_CLASS.menuStartingDown}
          popupEndingClass={MOTION_CLASS.menuEndingDown}
        >
          <MenuGlassPrimer />
          <Each of={overflow()} key={(panel) => panel.id}>
            {(panel) => (
              <MenuItem
                onSelect={() => void dispatch({ type: "RestoreTucked", resource: panel().id })}
                class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
              >
                <Icon
                  name={panelIcon(panel())}
                  size={13}
                  tintColor={token("icon")}
                />
                <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu", { numberOfLines: 1 })}>{panel().title}</Text>
              </MenuItem>
            )}
          </Each>
        </Menu>
      </If>
    </View>
  );
}

export function TopTabStrip() {
  const specs = computed(() => currentTopStages());
  const tucked = computed(() => currentTuckedPanels());
  const addEntries = computed(() => getMergedAddMenuEntries(getAddMenuEntries()));
  const addMenuOpen = createGuardedMenuOpen(() => isSurfaceBlocked() || addEntries().length === 0);
  const dropMarker = computed(() => {
    const target = getTabDragState()?.target;
    if (!target) return null;
    if (target.kind === "topDetachToStage") return target.index ?? currentTopStages().length;
    if (target.kind === "topStageReorder") return target.index;
    if (target.kind === "topStageMerge" || target.kind === "topSplitMerge") return 0;
    return null;
  });
  const addMenu = (
    <Menu
      open={addMenuOpen.open()}
      onOpenChange={addMenuOpen.onOpenChange}
      placement="bottom"
      align="start"
      offset={6}
      trigger={
        <View
          testID="top-tab-new-button"
          desktop={{ windowDrag: false }}
          accessibilityLabel={t("workspace-new-tab")}
          class={`h-[30px] w-[30px] items-center justify-center ${GLASS_CLASS.iconQuiet} ${MOTION_CLASS.iconButton}`}
          style={{
            pointerEvents: isSurfaceBlocked() || addEntries().length === 0 ? "none" : "auto",
            opacity: isSurfaceBlocked() || addEntries().length === 0 ? 0.45 : 1,
          }}
        >
          <Icon name="plus" size={15} tintColor={token("icon")} />
        </View>
      }
      popupClass={ADD_MENU_POPUP_CLASS}
      popupStyle={glassOverlayStyle("menu")}
      popupMacos={glassPopupMacos()}
      popupStartingClass={MOTION_CLASS.menuStartingDown}
      popupEndingClass={MOTION_CLASS.menuEndingDown}
    >
      <AddMenuContent
        entries={addEntries}
        placement="newStage"
        testIdPrefix="top-add"
        disabled={isSurfaceBlocked}
      />
    </Menu>
  );
  return (
    <View ref={bindStripNode} class="flex-1 flex-row items-center min-w-0">
      <Scroll
        horizontal
        scrollbar={false}
        class="min-w-0"
        style={{ height: LAYOUT.topSplitGroupHeight + 2 }}
        contentClass="flex-row items-center gap-1.5"
      >
        <Each of={specs()} key={(spec) => spec.stageId}>
          {(spec) => (
            <If
              when={spec().split}
              else={<StandaloneStageTab spec={spec} />}
            >
              <SplitGroupStage spec={spec} />
            </If>
          )}
        </Each>
        <If when={dropMarker() !== null}>
          <View
            testID="top-drop-slot-marker"
            class="w-[2px] h-[20px] rounded-full bg-primary"
          />
        </If>
        <If when={tucked().length > 0}>
          <TuckedStrip tabs={tucked} />
        </If>
        {addMenu}
      </Scroll>
      <View class="flex-1 min-w-[72px] h-full" desktop={{ windowDrag: false }} />
    </View>
  );
}
