import { TYPE } from "@morino/kit";
import type { PanelInstance } from "@morino/sdk";
import { LAYOUT, MOTION_CLASS, Icon, StatusDot, type IconName, type StatusTone } from "@morino/kit";
import type { JSX } from "nsh";
import { computed, Scroll, signal, Text, token, View } from "nsh";
import { Button as BaseButton, ContextMenu, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { getAddMenuEntries, getPanelContribution, getPanelSpec } from "@/plugins/registry";
import { isCompactLayout, t } from "@/state";
import { AddMenuItemIcon } from "@/surface/views/AddMenuItemIcon";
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
import { isSurfaceBlocked } from "@/surface/guards/gates";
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
      popupClass={`min-w-[176px] rounded-[12px] bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
      popupStartingClass={MOTION_CLASS.menuStartingDown}
      popupEndingClass={MOTION_CLASS.menuEndingDown}
    >
      <MenuItem
        testID={`top-tab-menu-close-${props.panelId}`}
        disabled={isSurfaceBlocked()}
        onSelect={close}
        class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="close" size={13} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-close-tab")}</Text>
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
            class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
          >
            <Icon
              name={asIconName(entry().icon)}
              size={13}
              tintColor={token("muted-foreground")}
            />
            <Text class={`${TYPE.menu} text-popover-foreground`}>{entry().label}</Text>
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
            class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
          >
            <Icon
              name={asIconName(entry().icon)}
              size={13}
              tintColor={token("muted-foreground")}
            />
            <Text class={`${TYPE.menu} text-popover-foreground`}>{entry().label}</Text>
          </MenuItem>
        )}
      </Each>
      <MenuSeparator class="my-1 h-px bg-border/60" />
      <If
        when={props.split}
        else={
          <>
            <MenuItem
              testID="top-tab-menu-split-horizontal"
              disabled={isSurfaceBlocked()}
              onSelect={() => { const leaf = getLeafForPanelId(props.panelId); if (leaf) void dispatch({ type: "SplitLeaf", leaf, axis: "horizontal" }); }}
              class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
            >
              <Icon name="columns-2" size={13} tintColor={token("muted-foreground")} />
              <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-split-horizontal")}</Text>
            </MenuItem>
            <MenuItem
              testID="top-tab-menu-split-vertical"
              disabled={isSurfaceBlocked()}
              onSelect={() => { const leaf = getLeafForPanelId(props.panelId); if (leaf) void dispatch({ type: "SplitLeaf", leaf, axis: "vertical" }); }}
              class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
            >
              <Icon name="rows-2" size={13} tintColor={token("muted-foreground")} />
              <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-split-vertical")}</Text>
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
          class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="external-link" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-detach-pane")}</Text>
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
      class={`relative flex-row items-center flex-none rounded-[8px] ${isActive() ? "bg-selected-row shadow-sm" : hovered() ? "bg-foreground/5" : ""}`}
      style={{ height: LAYOUT.titlebarTabHeight, opacity: getTabDragState()?.panelId === panel().id ? 0.42 : 1 }}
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
        class={`flex-row items-center gap-1 h-full min-w-[120px] max-w-[176px] overflow-hidden rounded-[8px] pl-2 pr-6 ${MOTION_CLASS.row}`}
      >
        <If
          when={panel().nativeChrome}
          else={
            <>
              <Icon
                name={panelIcon(panel())}
                size={15}
                tintColor={token(isActive() || hovered() ? "foreground" : "muted-foreground")}
              />
              {statusDot(panel())}
            </>
          }
        >
          <View
            class={`flex-row items-center ${isActive() || hovered() ? "text-foreground" : "text-muted-foreground"}`}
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
        class={`items-center justify-center rounded-[3.75px] hover:bg-foreground/8 ${MOTION_CLASS.iconButton}`}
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
        <Icon name="close" size={11.25} tintColor={token("muted-foreground")} />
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
  const groupRef = stageTarget(() => stageId());
  return (
    <View
      ref={groupRef}
      testID="top-tab-split-group"
      desktop={{ windowDrag: false }}
      class={`flex-row items-center flex-none gap-0.5 rounded-[8px] overflow-hidden ${
        isActiveStage() ? "bg-foreground/7" : "bg-foreground/5"
      }`}
      style={{ height: LAYOUT.topSplitGroupHeight }}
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
              class="flex-row items-center rounded-none"
              style={{ opacity: 1, height: LAYOUT.topSplitSegmentHeight }}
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
                class={`flex-row items-center gap-1 h-full min-w-[120px] max-w-[156px] rounded-none px-2 ${
                  isFocused() ? "bg-foreground/10" : "hover:bg-foreground/5"
                } ${MOTION_CLASS.row}`}
              >
                <If
                  when={leaf().panel.nativeChrome}
                  else={
                    <>
                      <Icon
                        name={panelIcon(leaf().panel)}
                        size={12}
                        tintColor={token(isFocused() ? "foreground" : "muted-foreground")}
                      />
                      {statusDot(leaf().panel)}
                    </>
                  }
                >
                  <View
                    class={`flex-row items-center ${isFocused() ? "text-foreground" : "text-muted-foreground"}`}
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
        <Menu
          open={isSurfaceBlocked() ? false : null}
          trigger={
            <View
              testID="top-tab-split-menu"
            class="h-[30px] w-6 items-center justify-center rounded-none hover:bg-foreground/6"
            style={{ pointerEvents: isSurfaceBlocked() ? "none" : "auto", opacity: isSurfaceBlocked() ? 0.45 : 1 }}
          >
            <Icon
              name="columns-2"
              size={16}
              tintColor={token(isActiveStage() ? "primary" : "muted-foreground")}
            />
          </View>
        }
        popupClass={`min-w-[172px] rounded-[12px] bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
        popupStartingClass={MOTION_CLASS.menuStartingDown}
        popupEndingClass={MOTION_CLASS.menuEndingDown}
      >
        <MenuItem
          testID="group-menu-flip"
          disabled={isSurfaceBlocked() || leaves().length <= 1}
          onSelect={() => {
            void (async () => {
              await dispatch({ type: "ActivateStage", stage: stageId() });
              await dispatch({ type: "FlipSplitAxis", index: 0 });
            })();
          }}
          class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="columns-2" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-flip-split")}</Text>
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
          class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="replace" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-swap-panes")}</Text>
        </MenuItem>
        <MenuItem
          testID="group-menu-equalize"
          onSelect={() => {
            void (async () => {
              await dispatch({ type: "ActivateStage", stage: stageId() });
              await dispatch({ type: "EqualizeSplits" });
            })();
          }}
          class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="layout-dashboard" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-equalize-splits")}</Text>
        </MenuItem>
        <MenuItem
          testID="group-menu-detach"
          disabled={isSurfaceBlocked() || !activeLeaf()}
          onSelect={() => {
            if (activeLeaf()) {
              void dispatch({ type: "DetachLeafToStage", leaf: activeLeaf() });
            }
          }}
          class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="external-link" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-detach-pane")}</Text>
        </MenuItem>
        <If when={tuckedPanels().length > 0}>
          <MenuSeparator class="my-1 h-px bg-border/60" />
          <Each of={tuckedPanels()} key={(panel) => panel.id}>
            {(panel) => (
              <MenuItem
                onSelect={() => void dispatch({ type: "RestoreTucked", resource: panel().id })}
                class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
              >
                <Icon name="panel-right-open" size={13} tintColor={token("muted-foreground")} />
                <Text class={`${TYPE.menu} text-popover-foreground`}>{panel().title}</Text>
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
  return (
    <View testID="titlebar-tucked-strip" class="flex-row items-center gap-0.5 min-w-0">
      <Each of={visible()} key={(panel) => panel.id}>
        {(panel) => (
          <BaseButton
            testID="titlebar-tucked-item"
            disabled={isSurfaceBlocked()}
            onPress={() => void dispatch({ type: "RestoreTucked", resource: panel().id })}
            class={`h-[31px] flex-row items-center gap-1 rounded-[8px] px-2 bg-foreground/5 hover:bg-foreground/10 max-w-[175px] ${MOTION_CLASS.row}`}
          >
            <Icon
              name={panelIcon(panel())}
              size={14}
              tintColor={token("muted-foreground")}
            />
            <Text class={`${TYPE.secondary} text-foreground`} style={{ numberOfLines: 1 }}>
              {panel().title}
            </Text>
          </BaseButton>
        )}
      </Each>
      <If when={overflow().length > 0}>
        <Menu
          open={isSurfaceBlocked() ? false : null}
          trigger={
            <View
              testID="titlebar-tucked-menu"
              class="h-[31px] px-2 items-center justify-center rounded-[8px] bg-foreground/5 hover:bg-foreground/10"
              style={{ pointerEvents: isSurfaceBlocked() ? "none" : "auto", opacity: isSurfaceBlocked() ? 0.45 : 1 }}
            >
              <Text class={`${TYPE.secondary} text-foreground`}>{`+${overflow().length}`}</Text>
            </View>
          }
          popupClass={`min-w-[168px] rounded-[12px] bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
          popupStartingClass={MOTION_CLASS.menuStartingDown}
          popupEndingClass={MOTION_CLASS.menuEndingDown}
        >
          <Each of={overflow()} key={(panel) => panel.id}>
            {(panel) => (
              <MenuItem
                onSelect={() => void dispatch({ type: "RestoreTucked", resource: panel().id })}
                class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
              >
                <Icon
                  name={panelIcon(panel())}
                  size={13}
                  tintColor={token("muted-foreground")}
                />
                <Text class={`${TYPE.menu} text-popover-foreground`}>{panel().title}</Text>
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
  const primary = computed(() => addEntries().filter((item) => item.section === "primary"));
  const profile = computed(() => addEntries().filter((item) => item.section === "profile"));
  const agent = computed(() => addEntries().filter((item) => item.section === "agent"));
  const dropMarker = computed(() => {
    const target = getTabDragState()?.target;
    if (!target) return null;
    if (target.kind === "topDetachToStage") return target.index ?? currentTopStages().length;
    if (target.kind === "topStageReorder") return target.index;
    if (target.kind === "topStageMerge" || target.kind === "topSplitMerge") return 0;
    return null;
  });
  const addItem = (item: () => { id: string; panelKind: string; icon: string; iconKind?: string; label: string; disabled: boolean }) => (
    <MenuItem
      disabled={isSurfaceBlocked() || item().disabled}
      testID={`top-add-${item().id}`}
      onSelect={() => void dispatch({
        type: "InvokeAddMenu",
        kind: item().panelKind,
        id: item().id,
        placement: "newStage",
      })}
      class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
    >
      <AddMenuItemIcon entry={item()} size={14} />
      <Text class={`${TYPE.menu} text-popover-foreground`}>{item().label}</Text>
    </MenuItem>
  );
  const addMenu = (
    <Menu
      open={isSurfaceBlocked() || addEntries().length === 0 ? false : null}
      trigger={
        <View
          testID="top-tab-new-button"
          desktop={{ windowDrag: false }}
          accessibilityLabel={t("workspace-new-tab")}
          class={`h-7 w-7 items-center justify-center rounded-[3.75px] hover:bg-foreground/6 ${MOTION_CLASS.iconButton}`}
          style={{
            pointerEvents: isSurfaceBlocked() || addEntries().length === 0 ? "none" : "auto",
            opacity: isSurfaceBlocked() || addEntries().length === 0 ? 0.45 : 1,
          }}
        >
          <Icon name="plus" size={16} tintColor={token("muted-foreground")} />
        </View>
      }
      popupClass={`min-w-[176px] rounded-[12px] bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
      popupStartingClass={MOTION_CLASS.menuStartingDown}
      popupEndingClass={MOTION_CLASS.menuEndingDown}
    >
      <Each of={primary()} key={(item) => item.id}>{(item) => addItem(item)}</Each>
      <If when={profile().length > 0}>
        <MenuSeparator class="my-1 h-px bg-border/60" />
        <Each of={profile()} key={(item) => item.id}>{(item) => addItem(item)}</Each>
      </If>
      <If when={agent().length > 0}>
        <MenuSeparator class="my-1 h-px bg-border/60" />
        <Each of={agent()} key={(item) => item.id}>{(item) => addItem(item)}</Each>
      </If>
    </Menu>
  );
  return (
    <View ref={bindStripNode} class="flex-1 flex-row items-center min-w-0">
      <Scroll
        horizontal
        scrollbar={false}
        class="min-w-0"
        style={{ height: LAYOUT.topSplitGroupHeight + 2 }}
        contentClass="flex-row items-center gap-1"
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
