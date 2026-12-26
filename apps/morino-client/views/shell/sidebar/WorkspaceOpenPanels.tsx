import { asIconName, glassLiftedShadow, glassShadow, Icon, MOTION, MOTION_CLASS, StatusDot, TYPE, type StatusTone } from "@morino/kit";
import { computed, effect, reduceMotion, signal, Text, token, View, type ViewRef } from "nsh";
import { Button as BaseButton, ContextMenu, MenuItem, MenuSeparator } from "nsh/base";
import { CorePanelSidebarLeading, CorePanelSidebarStatus } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { getPanelContribution, getPanelSpec } from "@/plugins/registry";
import { selectedWorkspaceKey, workspaceContentGroups, type WorkspaceContentItem } from "@/shell/workspaceContent";
import { t, uiTypeStyle } from "@/state";
import { isSurfaceBlocked } from "@/surface/guards/gates";
import { collectLeaves, findLeaf } from "@/surface/model";
import { createPanelRenderContext, getOpenPanels, getStages, getTilingRoot, invokeRustTabMenuEntry, readRustTabMenuEntries } from "@/surface/store";
import { getSidebarDragVisual, sidebarGroupTarget, sidebarRowDrag, sidebarRowTarget } from "./drag";

function AnimatedSidebarStatusSlot(props: { status: () => string }) {
  let slotRef: ViewRef | null = null;
  let prevVisible: boolean | null = null;
  let lastTone: StatusTone = "running";
  const visible = computed(() => props.status() !== "idle");
  const tone = computed<StatusTone>(() => {
    const status = props.status();
    if (status === "error") lastTone = "error";
    else if (status === "done") lastTone = "done";
    else if (status === "running") lastTone = "running";
    return lastTone;
  });
  effect(() => {
    const next = visible();
    if (prevVisible !== null && prevVisible !== next && !reduceMotion()) {
      slotRef?.animateLayout(
        next
          ? { type: "bezier", bezier: [0.22, 1, 0.36, 1], duration: MOTION.fastMs }
          : { type: "easeOut", duration: MOTION.feedbackMs },
      );
    }
    prevVisible = next;
  });
  return (
    <View
      ref={(node) => { slotRef = node; }}
      testID="sidebar-row-status-slot"
      class="flex-none items-center justify-center overflow-hidden"
      style={{
        width: visible() ? 16 : 0,
        height: 16,
        marginRight: visible() ? 4 : 0,
        opacity: visible() ? 1 : 0,
        transform: reduceMotion()
          ? undefined
          : [
              { translateX: visible() ? 0 : -3 },
              { scale: visible() ? 1 : 0.45 },
            ],
        transitionProperty: reduceMotion() ? "none" : "opacity, transform",
        transitionDuration: `${visible() ? MOTION.fastMs : MOTION.feedbackMs}ms`,
        transitionTimingFunction: "cubic-bezier(0.22, 1, 0.36, 1)",
      }}
    >
      <StatusDot tone={tone()} size={6} pulse={visible() && props.status() === "running"} />
    </View>
  );
}

function WorkspacePanelRow(props: {
  item: () => WorkspaceContentItem;
  stageId: () => string;
  stageIndex: () => number;
  grouped: () => boolean;
}) {
  const hovered = signal(false);
  const selected = () => props.item().active;
  const panel = () => props.item().panel;
  const icon = () => asIconName(panel().icon || getPanelSpec(panel().kind)?.icon || "stack");
  const meta = () => {
    const current = panel();
    return {
      panelId: current.id,
      title: current.title,
      stageId: props.stageId(),
      stageIndex: props.stageIndex(),
      leafId: props.item().leafId,
      grouped: props.grouped(),
    };
  };
  const drag = sidebarRowDrag(meta);
  const target = sidebarRowTarget(meta);
  const highlighted = () => getSidebarDragVisual()?.preview?.highlightRow === panel().id;
  const dragging = () => getSidebarDragVisual()?.panelId === panel().id;
  const renderCtx = computed(() => createPanelRenderContext(panel));
  const tsxEntries = computed(
    () => getPanelContribution(panel().kind)?.tabMenuEntries?.(renderCtx()) ?? [],
  );
  const leafTabs = () => findLeaf(getTilingRoot(), props.item().leafId)?.tabIds ?? [];
  const paneCount = () => {
    const stage = getStages().find((entry) => entry.id === props.stageId());
    return stage ? collectLeaves(stage.root).length : 1;
  };
  return (
    <View
      ref={target}
      {...drag.handlers}
      testID={`sidebar-panel-row-${panel().id}`}
      class="w-full"
    >
      <ContextMenu
        disabled={isSurfaceBlocked() || Boolean(panel().inlineEditorActive)}
        trigger={
      <BaseButton
        testID={`sidebar-panel-${panel().id}`}
        selected={selected()}
        onPress={() => void dispatch({ type: "FocusPanel", resource: panel().id })}
        class={`w-full flex-row items-center min-h-[34px] border-[0.5px] py-1 ${
          props.grouped() ? "rounded-[9px] px-[8px]" : "rounded-[10px] px-[11.5px]"
        } ${MOTION_CLASS.row} ${
          highlighted()
            ? "border-transparent bg-primary/10"
            : selected()
              ? "border-glass-edge bg-selected-row"
              : hovered() ? "border-transparent bg-glass-fill" : "border-transparent"
        }`}
        style={{
          opacity: dragging() ? 0.45 : 1,
          boxShadow: selected() && !highlighted() ? glassLiftedShadow() : undefined,
        }}
        onMouseEnter={() => hovered.set(true)}
        onMouseLeave={() => hovered.set(false)}
      >
        <View
          class={`flex-row items-center flex-none mr-1.5 ${
            selected() || hovered() ? "text-foreground" : "text-muted-foreground"
          }`}
        >
          <If
            when={panel().nativeChrome}
            else={
              <>
                <AnimatedSidebarStatusSlot status={() => panel().status} />
                <View
                  testID="sidebar-row-icon-slot"
                  class="w-[16px] h-[16px] items-center justify-center flex-none"
                >
                  <Icon
                    name={icon()}
                    size={16}
                    tintColor={token(selected() || hovered() ? "foreground" : "muted-foreground")}
                  />
                </View>
              </>
            }
          >
            <View testID="sidebar-row-status-slot" class="flex-none items-center justify-center">
              <CorePanelSidebarStatus panelId={panel().id} />
            </View>
            <View testID="sidebar-row-icon-slot" class="flex-none items-center justify-center">
              <CorePanelSidebarLeading panelId={panel().id} />
            </View>
          </If>
        </View>
        <Text
          class={`min-w-0 flex-1 truncate ${TYPE.workspace} text-foreground`}
          style={uiTypeStyle("workspace", {
            numberOfLines: 1,
            fontWeight: selected() ? 520 : undefined,
            textOverflow: "ellipsis",
          })}
        >
          {panel().title}
        </Text>
      </BaseButton>
        }
        popupClass={`min-w-[176px] rounded-[14px] border border-border/70 bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
        popupStartingClass={MOTION_CLASS.menuStartingDown}
        popupEndingClass={MOTION_CLASS.menuEndingDown}
      >
        <MenuItem
          testID="sidebar-panel-menu-close"
          disabled={isSurfaceBlocked()}
          onSelect={() => void dispatch({ type: "ClosePanel", resource: panel().id })}
          class="flex-row items-center gap-[8.25px] rounded-[9px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="close" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("workspace-close-tab")}</Text>
        </MenuItem>
        <MenuItem
          testID="sidebar-panel-menu-close-others"
          disabled={isSurfaceBlocked() || leafTabs().length <= 1}
          onSelect={() => void dispatch({ type: "CloseOtherPanels", resource: panel().id })}
          class="flex-row items-center gap-[8.25px] rounded-[9px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="circle-x" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("workspace-close-other-tabs")}</Text>
        </MenuItem>
        <Each of={readRustTabMenuEntries(panel().id)} key={(entry) => entry.id}>
          {(entry) => (
            <MenuItem
              testID={`sidebar-panel-menu-rust-${entry().id}`}
              disabled={isSurfaceBlocked() || entry().disabled}
              onSelect={() => {
                if (entry().id === "rename") {
                  void dispatch({ type: "FocusPanel", resource: panel().id });
                }
                invokeRustTabMenuEntry(panel().id, entry().id);
              }}
              class="flex-row items-center gap-[8.25px] rounded-[9px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
            >
              <Icon name={asIconName(entry().icon)} size={13} tintColor={token("muted-foreground")} />
              <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{entry().label}</Text>
            </MenuItem>
          )}
        </Each>
        <Each of={tsxEntries()} key={(entry) => entry.id}>
          {(entry) => (
            <MenuItem
              testID={`sidebar-panel-menu-${entry().id}`}
              disabled={isSurfaceBlocked() || (entry().disabled?.() ?? false)}
              onSelect={() => entry().onSelect(renderCtx())}
              class="flex-row items-center gap-[8.25px] rounded-[9px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
            >
              <Icon name={asIconName(entry().icon)} size={13} tintColor={token("muted-foreground")} />
              <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{entry().label}</Text>
            </MenuItem>
          )}
        </Each>
        <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
        <MenuItem
          testID="sidebar-panel-menu-split-horizontal"
          disabled={isSurfaceBlocked()}
          onSelect={() => void dispatch({ type: "SplitLeaf", leaf: props.item().leafId, axis: "horizontal" })}
          class="flex-row items-center gap-[8.25px] rounded-[9px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="columns-2" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("workspace-split-horizontal")}</Text>
        </MenuItem>
        <MenuItem
          testID="sidebar-panel-menu-split-vertical"
          disabled={isSurfaceBlocked()}
          onSelect={() => void dispatch({ type: "SplitLeaf", leaf: props.item().leafId, axis: "vertical" })}
          class="flex-row items-center gap-[8.25px] rounded-[9px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="rows-2" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("workspace-split-vertical")}</Text>
        </MenuItem>
        <MenuItem
          testID="sidebar-panel-menu-detach"
          disabled={isSurfaceBlocked() || paneCount() <= 1}
          onSelect={() => void dispatch({ type: "DetachLeafToStage", leaf: props.item().leafId })}
          class="flex-row items-center gap-[8.25px] rounded-[9px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="external-link" size={13} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("workspace-detach-pane")}</Text>
        </MenuItem>
      </ContextMenu>
    </View>
  );
}

export function WorkspaceOpenPanels() {
  const groups = computed(() => workspaceContentGroups());
  return (
    <Each of={groups()} key={(group) => group.stageId}>
      {(group) => {
        const groupMeta = () => ({
          stageId: group().stageId,
          stageIndex: group().stageIndex,
          firstResource: group().items[0]?.panel.id ?? null,
        });
        const groupRef = sidebarGroupTarget(groupMeta);
        const highlighted = () =>
          getSidebarDragVisual()?.preview?.highlightGroup === group().stageId;
        return (
          <View
            ref={(node) => {
              if (group().split) groupRef(node);
            }}
            testID={group().split ? "sidebar-split-group" : undefined}
            class={group().split
              ? `flex-col gap-[2px] rounded-[12px] border-[0.5px] border-glass-edge p-[3px] ${
                  highlighted() ? "bg-primary/10" : "bg-glass-fill"
                }`
              : `flex-col gap-1 ${highlighted() ? "rounded-[10px] bg-primary/10" : ""}`}
            style={group().split ? { boxShadow: glassShadow() } : undefined}
          >
            <Each of={group().items} key={(item) => item.panel.id}>
              {(item) => (
                <WorkspacePanelRow
                  item={item}
                  stageId={() => group().stageId}
                  stageIndex={() => group().stageIndex}
                  grouped={() => group().split}
                />
              )}
            </Each>
          </View>
        );
      }}
    </Each>
  );
}

