import { asIconName, glassLiftedShadow, glassOverlayStyle, glassPopupMacos, glassShadow, Icon, MENU_CLASS, MenuGlassPrimer, menuPopupClass, MOTION, MOTION_CLASS, StatusDot, TYPE, type StatusTone } from "@morino/kit";
import { computed, effect, reduceMotion, Scroll, signal, Text, token, View, type ViewRef } from "nsh";
import { Button as BaseButton, ContextMenu, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { CorePanelSidebarLeading, CorePanelSidebarStatus, MorinoCore } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { getAddMenuEntries, getPanelContribution, getPanelSpec } from "@/plugins/registry";
import { selectedWorkspaceKey, workspaceContentGroups, type WorkspaceContentItem } from "@/shell/workspaceContent";
import { t, uiTypeStyle } from "@/state";
import { createGuardedMenuOpen, isSurfaceBlocked } from "@/surface/guards/gates";
import { collectLeaves, findLeaf } from "@/surface/model";
import { createPanelRenderContext, getMergedAddMenuEntries, getOpenPanels, getStages, getTilingRoot, invokeRustTabMenuEntry, readRustTabMenuEntries } from "@/surface/store";
import { ADD_MENU_POPUP_CLASS, AddMenuContent } from "@/surface/views/AddMenuContent";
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
        transitionTimingFunction: visible() ? "cubic-bezier(0.22, 1, 0.36, 1)" : "ease-out",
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
        onPress={() =>
          void dispatch({
            type: props.item().tucked ? "RestoreTucked" : "FocusPanel",
            resource: panel().id,
          })
        }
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
                    tintColor={token(selected() || hovered() ? "icon-active" : "icon")}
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
        popupClass={menuPopupClass("min-w-[176px]")}
        popupStyle={glassOverlayStyle("menu")}
        popupMacos={glassPopupMacos()}
        popupStartingClass={MOTION_CLASS.menuStartingDown}
        popupEndingClass={MOTION_CLASS.menuEndingDown}
      >
        <MenuGlassPrimer />
        <MenuItem
          testID="sidebar-panel-menu-close"
          disabled={isSurfaceBlocked()}
          onSelect={() => void dispatch({ type: "ClosePanel", resource: panel().id })}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="close" size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("workspace-close-tab")}</Text>
        </MenuItem>
        <MenuItem
          testID="sidebar-panel-menu-close-others"
          disabled={isSurfaceBlocked() || leafTabs().length <= 1}
          onSelect={() => void dispatch({ type: "CloseOtherPanels", resource: panel().id })}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="circle-x" size={13} tintColor={token("icon")} />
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
              class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
            >
              <Icon name={asIconName(entry().icon)} size={13} tintColor={token("icon")} />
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
              class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
            >
              <Icon name={asIconName(entry().icon)} size={13} tintColor={token("icon")} />
              <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{entry().label}</Text>
            </MenuItem>
          )}
        </Each>
        <MenuSeparator class={MENU_CLASS.separator} />
        <MenuItem
          testID="sidebar-panel-menu-split-horizontal"
          disabled={isSurfaceBlocked()}
          onSelect={() => void dispatch({ type: "SplitLeaf", leaf: props.item().leafId, axis: "horizontal" })}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="columns-2" size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("workspace-split-horizontal")}</Text>
        </MenuItem>
        <MenuItem
          testID="sidebar-panel-menu-split-vertical"
          disabled={isSurfaceBlocked()}
          onSelect={() => void dispatch({ type: "SplitLeaf", leaf: props.item().leafId, axis: "vertical" })}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="rows-2" size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("workspace-split-vertical")}</Text>
        </MenuItem>
        <MenuItem
          testID="sidebar-panel-menu-detach"
          disabled={isSurfaceBlocked() || paneCount() <= 1}
          onSelect={() => void dispatch({ type: "DetachLeafToStage", leaf: props.item().leafId })}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="external-link" size={13} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("workspace-detach-pane")}</Text>
        </MenuItem>
      </ContextMenu>
    </View>
  );
}

export function WorkspaceOpenPanels() {
  const groups = computed(() => workspaceContentGroups());
  const hasWorkspace = () =>
    selectedWorkspaceKey() !== null || MorinoCore.hasWorkspace() || groups().length > 0;
  const addEntries = computed(() => getMergedAddMenuEntries(getAddMenuEntries()));
  const addMenu = createGuardedMenuOpen(() => isSurfaceBlocked() || addEntries().length === 0);

  return (
    <View class="flex-1 flex-col w-full min-w-0 min-h-0">
      <If when={hasWorkspace()}>
        <View
          testID="sidebar-workspace-sessions"
          class="flex-none flex-row items-center justify-between gap-1 pt-[10px] pb-[2px] pl-[22px] pr-[14px]"
        >
          <Text
            class={`flex-1 min-w-0 truncate ${TYPE.workspaceMetadata} text-muted-foreground`}
            style={uiTypeStyle("workspaceMetadata", { fontWeight: 500, numberOfLines: 1 })}
          >
            {t("navigator-current-workspace-sessions")}
          </Text>
          <Menu
            open={addMenu.open()}
            onOpenChange={addMenu.onOpenChange}
            placement="bottom"
            align="end"
            offset={4}
            trigger={
              <View
                testID="sidebar-create-session"
                accessibilityLabel={t("workspace-new-pane")}
                class={`h-[26px] w-[26px] items-center justify-center rounded-full hover:bg-glass-fill-hover ${MOTION_CLASS.iconButton}`}
                style={{
                  pointerEvents: isSurfaceBlocked() || addEntries().length === 0 ? "none" : "auto",
                  opacity: isSurfaceBlocked() || addEntries().length === 0 ? 0.45 : 1,
                }}
              >
                <Icon name="plus" size={14} tintColor={token("icon")} />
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
              testIdPrefix="sidebar-add"
              disabled={isSurfaceBlocked}
            />
          </Menu>
        </View>
      </If>

      <Scroll
        testID="sidebar-workspace-sessions-scroll"
        class="flex-1 min-w-0 min-h-0"
        contentClass="flex-col gap-1 px-[10px] pt-[8px] pb-[18px]"
        scrollbar={false}
        fadingEdgeLength={{ start: 18, end: 18 }}
      >
        <If when={hasWorkspace() && groups().length === 0}>
          <Text
            class={`px-3 py-1 ${TYPE.secondary} text-muted-foreground`}
            style={uiTypeStyle("secondary")}
          >
            {t("shell-no-sessions-detail")}
          </Text>
        </If>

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
      </Scroll>
    </View>
  );
}

