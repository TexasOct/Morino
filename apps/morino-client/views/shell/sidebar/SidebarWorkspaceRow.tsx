import { ActionSheet, createSheetTransition, glassOverlayStyle, glassPopupMacos, glassShadow, Icon, ICON_SIZE, ListRow, menuPopupClass, MOTION, MOTION_CLASS, StatusDot, TYPE, type IconName, type StatusTone } from "@morino/kit";
import { computed, effect, reduceMotion, signal, Text, token, View, type ViewRef } from "nsh";
import { Button as BaseButton, ContextMenu, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { MorinoRuntime, type WorkspaceSummary } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { openProjectActionDialog } from "@/state/dialogs";
import { selectedWorkspaceKey } from "@/shell/workspaceContent";
import {
  getSidebarSearch,
  isCompactLayout,
  monoFontStack,
  reorderWorkspaces,
  t,
  uiTypeStyle,
  workspace,
} from "@/state";
import { createGuardedMenuOpen, isSurfaceBlocked } from "@/surface/guards/gates";
import { isHostConnected, isLocalHost, rollupWorkspaceStatus, workspaceHostLabel, workspaceMetadata } from "./model";
import { sidebarOrderDrag, sidebarOrderDragging, sidebarOrderTransformStyle } from "./orderDrag";
import { sidebarTooltip } from "./SidebarControls";

function statusLabelKey(activity: ReturnType<typeof rollupWorkspaceStatus>["activity"]): string {
  switch (activity) {
    case "error": return "navigator-status-error";
    case "running": return "navigator-status-running";
    case "done": return "navigator-status-done";
    default: return "navigator-status-normal";
  }
}

function AnimatedWorkspaceStatusSlot(props: {
  activity: () => ReturnType<typeof rollupWorkspaceStatus>["activity"];
  tone: () => StatusTone;
}) {
  let slotRef: ViewRef | null = null;
  let prevVisible: boolean | null = null;
  let lastTone: StatusTone = "running";
  const visible = computed(() => props.activity() !== "normal");
  const tone = computed<StatusTone>(() => {
    const nextTone = props.tone();
    if (visible()) lastTone = nextTone;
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
      testID="sidebar-workspace-status-slot"
      class={`flex-none items-center justify-center ${visible() ? "" : "overflow-hidden"}`}
      accessible={visible()}
      accessibilityLabel={visible() ? t(statusLabelKey(props.activity())) : undefined}
      style={{
        width: visible() ? 14 : 0,
        height: 14,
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
      <StatusDot tone={tone()} size={6} pulse={visible() && props.activity() === "running"} />
    </View>
  );
}

function WorkspaceContextMetaRow(props: { icon: IconName; label: string; value: string }) {
  return (
    <View
      class="flex-row items-center gap-2 min-w-0"
      accessibilityLabel={`${props.label}: ${props.value}`}
    >
      <Icon name={props.icon} size={12} tintColor={token("icon")} />
      <Text
        class={`flex-1 min-w-0 truncate ${TYPE.workspaceMetadata} text-popover-foreground`}
        style={uiTypeStyle("workspaceMetadata", { fontFamily: monoFontStack(), numberOfLines: 1 })}
      >
        {props.value}
      </Text>
    </View>
  );
}

function archiveFailureMessage(): string {
  const reason = MorinoRuntime.lastArchiveError?.()?.trim() || workspace().archiveError?.trim();
  return reason && reason.length > 0 ? reason : t("navigator-status-error");
}

function WorkspaceRowMenuItems(props: {
  ws: () => WorkspaceSummary;
  archiving: () => boolean;
  onArchive: () => void;
}) {
  const ws = () => props.ws();
  const hostOnline = () => isHostConnected(workspace(), ws().hostKey);
  const localHost = () => isLocalHost(workspace(), ws().hostKey);
  const meta = () => workspaceMetadata(ws());
  const hostDisplayName = () => workspaceHostLabel(workspace(), ws());
  const worktreeLabel = () =>
    meta().linkedWorktree && meta().worktree
      ? meta().worktree!.split(/[\\/]/).pop() ?? meta().worktree!
      : t("navigator-worktree-main");
  return (
    <>
      <View class="flex-col gap-1 px-2 py-1.5 min-w-0">
        <Text
          class={`${TYPE.projectTitle} font-semibold text-popover-foreground truncate`}
          style={uiTypeStyle("projectTitle", { fontWeight: 600, numberOfLines: 1 })}
        >
          {ws().title}
        </Text>
        <If when={Boolean(meta().branch)}>
          <WorkspaceContextMetaRow
            icon="git-branch"
            label={t("navigator-context-branch")}
            value={meta().branch!}
          />
        </If>
        <If when={Boolean(hostDisplayName())}>
          <WorkspaceContextMetaRow
            icon="server"
            label={t("navigator-context-host")}
            value={hostDisplayName()}
          />
        </If>
        <WorkspaceContextMetaRow
          icon="worktree"
          label={t("navigator-context-worktree")}
          value={worktreeLabel()}
        />
      </View>
      <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
      <MenuItem
        testID="sidebar-workspace-rename"
        disabled={isSurfaceBlocked() || !hostOnline()}
        onSelect={() => openProjectActionDialog({ kind: "rename-workspace", workspaceKey: ws().key, title: ws().title })}
        class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
      >
        <Icon name="pencil" size={14} tintColor={token("icon")} />
        <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("navigator-rename-workspace")}</Text>
      </MenuItem>
      <MenuItem
        testID="sidebar-workspace-archive"
        disabled={isSurfaceBlocked() || !hostOnline() || props.archiving()}
        onSelect={props.onArchive}
        class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
      >
        <Icon name="inbox" size={14} tintColor={token("icon")} />
        <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("navigator-archive-workspace")}</Text>
      </MenuItem>
      <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
      <MenuItem
        testID="sidebar-workspace-copy-path"
        disabled={isSurfaceBlocked()}
        onSelect={() => MorinoRuntime.copyText(ws().rootPath)}
        class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
      >
        <Icon name="copy" size={14} tintColor={token("icon")} />
        <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("common-copy-path")}</Text>
      </MenuItem>
      <If when={localHost()}>
        <MenuItem
          testID="sidebar-workspace-reveal"
          disabled={isSurfaceBlocked()}
          onSelect={() => MorinoRuntime.revealInFinder(ws().rootPath)}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="folder-open" size={14} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("navigator-open-project-folder")}</Text>
        </MenuItem>
      </If>
    </>
  );
}

export function SidebarWorkspaceRow(props: { ws: () => WorkspaceSummary; mode: () => "projects" | "activity" }) {
  const ws = () => props.ws();
  const hovered = signal(false);
  const optionsMenu = createGuardedMenuOpen();
  const optionsSheet = createSheetTransition(optionsMenu.open);
  const archiving = signal(false);
  const selected = () => selectedWorkspaceKey() === ws().key;
  const triggerArchive = () => {
    if (isSurfaceBlocked() || !hostOnline() || archiving()) return;
    archiving.set(true);
    void dispatch({ type: "ArchiveWorkspace", workspaceKey: ws().key })
      .then((ok) => {
        if (!ok) void dispatch({ type: "ShowToast", message: archiveFailureMessage(), level: "error" });
      })
      .finally(() => archiving.set(false));
  };
  const status = () => rollupWorkspaceStatus(ws());
  const meta = () => workspaceMetadata(ws());
  const hostDisplayName = () => workspaceHostLabel(workspace(), ws());
  const hostOnline = () => isHostConnected(workspace(), ws().hostKey);
  const compact = () => isCompactLayout();
  const canReorder = () =>
    props.mode() === "projects" && !isSurfaceBlocked() && getSidebarSearch().trim().length === 0;
  const metadataParts = () => {
    const facts: Array<{ icon: IconName; text: string }> = [];
    if (props.mode() === "activity" && ws().projectTitle) {
      facts.push({ icon: "folder", text: ws().projectTitle });
    }
    if (meta().branch || meta().worktree) {
      facts.push({
        icon: "git-branch",
        text: meta().branch ?? t("navigator-detached-head"),
      });
    }
    if (meta().linkedWorktree && meta().worktree) {
      facts.push({ icon: "worktree", text: meta().worktree!.split(/[\\/]/).pop() ?? meta().worktree! });
    }
    if (hostDisplayName() && (workspace().hosts ?? []).length > 1) {
      facts.push({ icon: "server", text: hostDisplayName() });
    }
    return facts;
  };
  const accessibility = () =>
    [ws().title, t(statusLabelKey(status().activity)), meta().branch ?? "", hostDisplayName()]
      .filter((part) => part.length > 0)
      .join(" · ");
  const orderMeta = () => ({
    kind: "workspace" as const,
    id: ws().key,
    projectId: ws().projectId,
    title: ws().title,
  });
  const order = sidebarOrderDrag(
    orderMeta,
    (target, after) => reorderWorkspaces(ws().projectId, ws().key, target, after),
    canReorder,
    { longPress: compact },
  );
  const dragging = () => sidebarOrderDragging(orderMeta());
  const showActions = () => (hovered() || optionsMenu.open() || compact()) && !dragging();
  const worktreeLabel = () =>
    meta().linkedWorktree && meta().worktree
      ? meta().worktree!.split(/[\\/]/).pop() ?? meta().worktree!
      : t("navigator-worktree-main");
  const renderWorkspaceButton = () => (
    <BaseButton
      testID={`sidebar-workspace-${ws().key}`}
      selected={selected()}
      disabled={isSurfaceBlocked() || !hostOnline()}
      disabledStyle={{ opacity: 1 }}
      accessibilityLabel={accessibility()}
      onPress={() => {
        if (order.shouldSuppressPress() || isSurfaceBlocked() || !hostOnline()) return;
        void dispatch({ type: "SwitchWorkspace", workspaceKey: ws().key });
      }}
      class={`w-full flex-col items-stretch gap-[4px] min-h-[38px] ${compact() ? "rounded-[12px]" : "rounded-[10px]"} border-[0.5px] pl-[11.5px] py-[8px] ${MOTION_CLASS.row} ${
        dragging()
          ? "border-glass-edge bg-secondary shadow-md"
          : selected()
            ? "border-border bg-selected-row"
            : hovered() ? "border-transparent bg-glass-fill" : "border-transparent"
      }`}
      style={{
        paddingRight: showActions() ? (compact() ? 42 : 34) : 11.5,
        boxShadow: selected() && !dragging() ? glassShadow() : undefined,
      }}
    >
      <View class="flex-row items-center min-w-0">
        <AnimatedWorkspaceStatusSlot
          activity={() => status().activity}
          tone={() => status().tone}
        />
        <View
          class="flex-1 min-w-0 overflow-hidden"
          tooltip={sidebarTooltip(() => ws().title)}
        >
          <Text
            class={`w-full ${TYPE.workspace} ${selected() || hovered() ? "text-foreground" : "text-foreground/90"}`}
            style={uiTypeStyle("workspace", {
              numberOfLines: 1,
              fontWeight: selected() ? 520 : undefined,
            })}
          >
            {ws().title}
          </Text>
        </View>
      </View>
      <If when={metadataParts().length > 0}>
        <View
          class="flex-row items-center gap-2.5 min-w-0 overflow-hidden"
          tooltip={sidebarTooltip(() => metadataParts().map((fact) => fact.text).join(" · "))}
        >
          <Each of={metadataParts()} key={(fact) => `${fact.icon}:${fact.text}`}>
            {(fact) => (
              <View class="flex-row items-center gap-1 min-w-0">
                <Icon name={fact().icon} size={compact() ? 13 : 12} tintColor={token("icon")} />
                <Text
                  class={`${TYPE.workspaceMetadata} text-muted-foreground`}
                  style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1 })}
                >
                  {fact().text}
                </Text>
              </View>
            )}
          </Each>
        </View>
      </If>
    </BaseButton>
  );
  return (
    <View
      ref={order.target}
      testID={`sidebar-workspace-row-${ws().key}`}
      class="w-full"
      style={sidebarOrderTransformStyle(orderMeta())}
    >
      <View
        class="relative w-full"
        onMouseEnter={() => hovered.set(true)}
        onMouseLeave={() => hovered.set(false)}
      >
        <View {...order.handlers} class="w-full">
          <If when={!compact()} else={renderWorkspaceButton()}>
            <ContextMenu
              disabled={isSurfaceBlocked()}
              trigger={renderWorkspaceButton()}
              popupClass={menuPopupClass("min-w-[176px]")}
              popupStyle={glassOverlayStyle("menu")}
              popupMacos={glassPopupMacos()}
              popupStartingClass={MOTION_CLASS.menuStartingDown}
              popupEndingClass={MOTION_CLASS.menuEndingDown}
            >
              <WorkspaceRowMenuItems ws={ws} archiving={archiving} onArchive={triggerArchive} />
            </ContextMenu>
          </If>
        </View>
        <View
          class={`absolute right-[4px] top-0 bottom-0 flex-row items-center justify-center gap-0.5 ${MOTION_CLASS.hoverActions} ${
            showActions() ? "opacity-100" : "opacity-0 focus-within:opacity-100"
          }`}
          style={{ pointerEvents: showActions() ? "auto" : "none" }}
        >
          <If
            when={!compact()}
            else={
              <BaseButton
                testID={`sidebar-workspace-options-${ws().key}`}
                accessibilityLabel={t("navigator-workspace-options")}
                disabled={isSurfaceBlocked()}
                hitSlop={{ top: 6, right: 6, bottom: 6, left: 6 }}
                onPress={() => optionsMenu.setOpen(true)}
                class={`h-[32px] w-[32px] items-center justify-center rounded-full hover:bg-foreground/6 ${MOTION_CLASS.iconButton}`}
              >
                <Icon name="dots" size={ICON_SIZE.sm()} tintColor={token("icon")} />
              </BaseButton>
            }
          >
            <Menu
              open={optionsMenu.open()}
              onOpenChange={optionsMenu.onOpenChange}
              placement="bottom"
              align="start"
              offset={4}
              trigger={
                <View
                  testID={`sidebar-workspace-options-${ws().key}`}
                  accessibilityLabel={t("navigator-workspace-options")}
                  tooltip={sidebarTooltip(() => t("navigator-workspace-options"))}
                  class={`h-[26px] w-[26px] items-center justify-center rounded-full hover:bg-foreground/6 ${MOTION_CLASS.iconButton}`}
                  style={{ pointerEvents: isSurfaceBlocked() ? "none" : "auto" }}
                >
                  <Icon name="dots" size={12} tintColor={token("icon")} />
                </View>
              }
              popupClass={menuPopupClass("min-w-[176px]")}
              popupStyle={glassOverlayStyle("menu")}
              popupMacos={glassPopupMacos()}
              popupStartingClass={MOTION_CLASS.menuStartingDown}
              popupEndingClass={MOTION_CLASS.menuEndingDown}
            >
              <WorkspaceRowMenuItems ws={ws} archiving={archiving} onArchive={triggerArchive} />
            </Menu>
          </If>
        </View>
      </View>
      <If when={compact()}>
        <ActionSheet
          testID={`sidebar-workspace-sheet-${ws().key}`}
          open={optionsMenu.open()}
          onClose={optionsSheet.close}
          onDismissed={optionsSheet.onDismissed}
          title={ws().title}
          closeLabel={t("common-close")}
        >
          <View class="flex-col gap-1.5 rounded-[12px] bg-inset/55 px-3.5 py-2.5 mb-1">
            <If when={Boolean(meta().branch)}>
              <WorkspaceContextMetaRow
                icon="git-branch"
                label={t("navigator-context-branch")}
                value={meta().branch!}
              />
            </If>
            <If when={Boolean(hostDisplayName())}>
              <WorkspaceContextMetaRow
                icon="server"
                label={t("navigator-context-host")}
                value={hostDisplayName()}
              />
            </If>
            <WorkspaceContextMetaRow
              icon="worktree"
              label={t("navigator-context-worktree")}
              value={worktreeLabel()}
            />
          </View>
          <ListRow
            testID="sidebar-workspace-rename"
            title={t("navigator-rename-workspace")}
            leading={<Icon name="pencil" size={ICON_SIZE.md()} tintColor={token("icon")} />}
            disabled={isSurfaceBlocked() || !hostOnline()}
            onPress={() => {
              optionsSheet.closeThen(() => {
                openProjectActionDialog({ kind: "rename-workspace", workspaceKey: ws().key, title: ws().title });
              });
            }}
          />
          <ListRow
            testID="sidebar-workspace-archive"
            title={t("navigator-archive-workspace")}
            leading={<Icon name="inbox" size={ICON_SIZE.md()} tintColor={token("icon")} />}
            disabled={isSurfaceBlocked() || !hostOnline() || archiving()}
            onPress={() => {
              optionsSheet.close();
              triggerArchive();
            }}
          />
          <View class="my-1 mx-2 h-px bg-border/55" />
          <ListRow
            testID="sidebar-workspace-copy-path"
            title={t("common-copy-path")}
            leading={<Icon name="copy" size={ICON_SIZE.md()} tintColor={token("icon")} />}
            disabled={isSurfaceBlocked()}
            onPress={() => {
              optionsSheet.close();
              MorinoRuntime.copyText(ws().rootPath);
            }}
          />
          <If when={isLocalHost(workspace(), ws().hostKey)}>
            <ListRow
              testID="sidebar-workspace-reveal"
              title={t("navigator-open-project-folder")}
              leading={<Icon name="folder-open" size={ICON_SIZE.md()} tintColor={token("icon")} />}
              disabled={isSurfaceBlocked()}
              onPress={() => {
                optionsSheet.close();
                MorinoRuntime.revealInFinder(ws().rootPath);
              }}
            />
          </If>
        </ActionSheet>
      </If>
    </View>
  );
}

