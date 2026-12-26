import { glassLiftedShadow, Icon, MOTION_CLASS, StatusDot, TYPE, type IconName } from "@morino/kit";
import { signal, Text, token, View } from "nsh";
import { Button as BaseButton, ContextMenu, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { MorinoRuntime, type WorkspaceSummary } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { openProjectActionDialog } from "@/shell/dialogs";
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
import { isSurfaceBlocked } from "@/surface/guards/gates";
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

function WorkspaceContextMetaRow(props: { icon: IconName; label: string; value: string }) {
  return (
    <View
      class="flex-row items-center gap-2 min-w-0"
      accessibilityLabel={`${props.label}: ${props.value}`}
    >
      <Icon name={props.icon} size={12} tintColor={token("muted-foreground")} />
      <Text
        class={`flex-1 min-w-0 truncate ${TYPE.workspaceMetadata} text-popover-foreground`}
        style={uiTypeStyle("workspaceMetadata", { fontFamily: monoFontStack(), numberOfLines: 1 })}
      >
        {props.value}
      </Text>
    </View>
  );
}

function WorkspaceRowMenuItems(props: { ws: () => WorkspaceSummary }) {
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
        class="flex-row items-center gap-[8.25px] rounded-[9px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="pencil" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("navigator-rename-workspace")}</Text>
      </MenuItem>
      <MenuItem
        testID="sidebar-workspace-archive"
        disabled={isSurfaceBlocked() || !hostOnline()}
        onSelect={() => {
          void dispatch({ type: "ArchiveWorkspace", workspaceKey: ws().key }).then((ok) => {
            if (!ok) void dispatch({ type: "ShowToast", message: t("navigator-status-error"), level: "error" });
          });
        }}
        class="flex-row items-center gap-[8.25px] rounded-[9px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="inbox" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("navigator-archive-workspace")}</Text>
      </MenuItem>
      <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
      <MenuItem
        testID="sidebar-workspace-copy-path"
        disabled={isSurfaceBlocked()}
        onSelect={() => MorinoRuntime.copyText(ws().rootPath)}
        class="flex-row items-center gap-[8.25px] rounded-[9px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="copy" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("common-copy-path")}</Text>
      </MenuItem>
      <If when={localHost()}>
        <MenuItem
          testID="sidebar-workspace-reveal"
          disabled={isSurfaceBlocked()}
          onSelect={() => MorinoRuntime.revealInFinder(ws().rootPath)}
          class="flex-row items-center gap-[8.25px] rounded-[9px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
        >
          <Icon name="folder-open" size={14} tintColor={token("muted-foreground")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("navigator-open-project-folder")}</Text>
        </MenuItem>
      </If>
    </>
  );
}

export function SidebarWorkspaceRow(props: { ws: () => WorkspaceSummary; mode: () => "projects" | "activity" }) {
  const ws = () => props.ws();
  const hovered = signal(false);
  const optionsOpen = signal(false);
  const selected = () => selectedWorkspaceKey() === ws().key;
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
    if (hostDisplayName()) facts.push({ icon: "server", text: hostDisplayName() });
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
  );
  const dragging = () => sidebarOrderDragging(orderMeta());
  const showActions = () => (hovered() || optionsOpen() || compact()) && !dragging();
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
        <View {...(compact() ? {} : order.handlers)} class="w-full">
          <ContextMenu
            disabled={isSurfaceBlocked()}
            trigger={
              <BaseButton
                testID={`sidebar-workspace-${ws().key}`}
                selected={selected()}
                disabled={isSurfaceBlocked() || !hostOnline()}
                disabledStyle={{ opacity: 1 }}
                accessibilityLabel={accessibility()}
                onPress={() => {
                  if (isSurfaceBlocked() || !hostOnline()) return;
                  void dispatch({ type: "SwitchWorkspace", workspaceKey: ws().key });
                }}
                class={`w-full flex-col items-stretch gap-[3px] min-h-[39px] rounded-[10px] border-[0.5px] pl-[12px] py-[6.75px] ${MOTION_CLASS.row} ${
                  dragging()
                    ? "border-glass-edge bg-secondary shadow-md"
                    : selected()
                      ? "border-glass-edge bg-selected-row"
                      : hovered() ? "border-transparent bg-glass-fill" : "border-transparent"
                }`}
                style={{
                  paddingRight: showActions() ? (compact() ? 86 : 32) : 8.25,
                  boxShadow: selected() && !dragging() ? glassLiftedShadow() : undefined,
                }}
              >
                <View class="flex-row items-center gap-[7px] min-w-0">
                  <View
                    class="w-[10px] h-[10px] items-center justify-center flex-none"
                    accessible={status().activity !== "normal"}
                    accessibilityLabel={status().activity !== "normal" ? t(statusLabelKey(status().activity)) : undefined}
                  >
                    <If when={status().activity !== "normal"}>
                      <StatusDot tone={status().tone} size={6} />
                    </If>
                  </View>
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
                    class="flex-row items-center gap-2 pl-[17px] min-w-0 overflow-hidden"
                    tooltip={sidebarTooltip(() => metadataParts().map((fact) => fact.text).join(" · "))}
                  >
                    <Each of={metadataParts()} key={(fact) => `${fact.icon}:${fact.text}`}>
                      {(fact) => (
                        <View class="flex-row items-center gap-1 min-w-0">
                          <Icon name={fact().icon} size={12} tintColor={token("muted-foreground")} />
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
            }
            popupClass={`min-w-[176px] rounded-[14px] border border-border/70 bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
            popupStartingClass={MOTION_CLASS.menuStartingDown}
            popupEndingClass={MOTION_CLASS.menuEndingDown}
          >
            <WorkspaceRowMenuItems ws={ws} />
          </ContextMenu>
        </View>
        <View
          class={`absolute right-[2px] top-0 bottom-0 flex-row items-center justify-center gap-0.5 ${MOTION_CLASS.hoverActions} ${
            showActions() ? "opacity-100" : "opacity-0 focus-within:opacity-100"
          }`}
          style={{ pointerEvents: showActions() ? "auto" : "none" }}
        >
          <Menu
            open={isSurfaceBlocked() ? false : null}
            onOpenChange={(event) => optionsOpen.set(event.open)}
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
                <Icon name="dots" size={12} tintColor={token("muted-foreground")} />
              </View>
            }
            popupClass={`min-w-[176px] rounded-[14px] border border-border/70 bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
            popupStartingClass={MOTION_CLASS.menuStartingDown}
            popupEndingClass={MOTION_CLASS.menuEndingDown}
          >
            <WorkspaceRowMenuItems ws={ws} />
          </Menu>
          <If when={compact() && canReorder()}>
            <View
              {...order.handlers}
              testID="sidebar-drag-handle"
              accessibilityLabel={t("navigator-reorder-workspace")}
              class="h-[36px] w-[36px] items-center justify-center rounded-full flex-none"
            >
              <Icon name="grip-vertical" size={16} tintColor={token(dragging() ? "foreground" : "muted-foreground")} />
            </View>
          </If>
        </View>
      </View>
    </View>
  );
}

