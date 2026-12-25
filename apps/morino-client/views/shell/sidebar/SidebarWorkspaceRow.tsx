import { Icon, MOTION_CLASS, StatusDot, TYPE, type IconName, type StatusTone } from "@morino/kit";
import { signal, Text, token, View } from "nsh";
import { Button as BaseButton, ContextMenu, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { MorinoRuntime, type WorkspaceSummary } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { openProjectActionDialog } from "@/shell/dialogs";
import { selectedWorkspaceKey } from "@/shell/workspaceContent";
import { reorderWorkspaces, t, workspace } from "@/state";
import { isSurfaceBlocked } from "@/surface/guards/gates";
import { sidebarRowTarget } from "./drag";
import { rollupWorkspaceStatus, workspaceMetadata } from "./model";
import { sidebarOrderDrag, sidebarOrderDragging, sidebarOrderTransformStyle } from "./orderDrag";

function WorkspaceContextMetaRow(props: { icon: IconName; label: string; value: string }) {
  return (
    <View
      class="flex-row items-center gap-2 min-w-0"
      accessibilityLabel={`${props.label}: ${props.value}`}
    >
      <Icon name={props.icon} size={12} tintColor={token("muted-foreground")} />
      <Text class={`flex-1 min-w-0 truncate ${TYPE.workspaceMetadata} text-popover-foreground`} style={{ numberOfLines: 1, lineHeight: 15 }}>
        {props.value}
      </Text>
    </View>
  );
}

function WorkspaceRowMenuItems(props: { ws: () => WorkspaceSummary }) {
  const ws = () => props.ws();
  const meta = () => workspaceMetadata(ws());
  const worktreeLabel = () =>
    meta().linkedWorktree && meta().worktree
      ? meta().worktree!.split(/[\\/]/).pop() ?? meta().worktree!
      : t("navigator-worktree-main");
  return (
    <>
      <View class="flex-col gap-1 px-2 py-1.5 min-w-0">
        <Text
          class={`${TYPE.bodySmall} font-semibold text-popover-foreground truncate`}
          style={{ numberOfLines: 1 }}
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
        <If when={Boolean(ws().hostLabel)}>
          <WorkspaceContextMetaRow
            icon="server"
            label={t("navigator-context-host")}
            value={ws().hostLabel!}
          />
        </If>
        <WorkspaceContextMetaRow
          icon="worktree"
          label={t("navigator-context-worktree")}
          value={worktreeLabel()}
        />
      </View>
      <MenuSeparator class="my-1 h-px bg-border" />
      <MenuItem
        testID="sidebar-workspace-rename"
        disabled={isSurfaceBlocked()}
        onSelect={() => openProjectActionDialog({ kind: "rename-workspace", workspaceKey: ws().key, title: ws().title })}
        class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="pencil" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("navigator-rename-workspace")}</Text>
      </MenuItem>
      <MenuItem
        testID="sidebar-workspace-archive"
        disabled={isSurfaceBlocked()}
        onSelect={() => void dispatch({ type: "ArchiveWorkspace", workspaceKey: ws().key })}
        class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="inbox" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("navigator-archive-workspace")}</Text>
      </MenuItem>
      <MenuSeparator class="my-1 h-px bg-border" />
      <MenuItem
        testID="sidebar-workspace-copy-path"
        disabled={isSurfaceBlocked()}
        onSelect={() => MorinoRuntime.copyText(ws().rootPath)}
        class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="copy" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("git-copy-path")}</Text>
      </MenuItem>
      <MenuItem
        testID="sidebar-workspace-reveal"
        disabled={isSurfaceBlocked()}
        onSelect={() => MorinoRuntime.revealInFinder(ws().rootPath)}
        class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="folder-open" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("navigator-open-project-folder")}</Text>
      </MenuItem>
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
    if (ws().hostLabel) facts.push({ icon: "server", text: ws().hostLabel! });
    return facts;
  };
  const accessibility = () =>
    [ws().title, ws().projectTitle, meta().branch ?? "", ws().hostLabel ?? ""]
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
  );
  const dragging = () => sidebarOrderDragging(orderMeta());
  return (
    <View
      ref={order.target}
      testID={`sidebar-workspace-row-${ws().key}`}
      class="w-full"
      style={sidebarOrderTransformStyle(orderMeta())}
    >
      <View
        {...order.handlers}
        class="relative w-full"
        onMouseEnter={() => hovered.set(true)}
        onMouseLeave={() => hovered.set(false)}
      >
        <ContextMenu
          disabled={isSurfaceBlocked()}
          trigger={
            <BaseButton
              testID={`sidebar-workspace-${ws().key}`}
              selected={selected()}
              accessibilityLabel={accessibility()}
              onPress={() => void dispatch({ type: "SwitchWorkspace", workspaceKey: ws().key })}
              class={`w-full flex-col items-stretch gap-[3px] min-h-[39px] rounded-[8px] pl-[14.25px] py-[6.75px] ${MOTION_CLASS.row} ${
                dragging()
                  ? "bg-secondary shadow-md"
                  : selected()
                    ? "bg-selected-row shadow-sm"
                    : hovered() ? "bg-foreground/5" : ""
              }`}
              style={{ paddingRight: hovered() || optionsOpen() ? 41 : 8.25 }}
            >
              <View class="flex-row items-center gap-1 min-w-0">
                <View class="w-[10px] h-[10px] items-center justify-center flex-none">
                  <If when={status().activity !== "normal"}>
                    <StatusDot tone={status().tone} size={6} />
                  </If>
                </View>
                <Text
                  class={`flex-1 min-w-0 ${TYPE.workspace} ${selected() || hovered() ? "text-foreground" : "text-foreground/90"}`}
                  style={{ numberOfLines: 1, lineHeight: 17.6175, fontWeight: selected() ? 520 : undefined }}
                >
                  {ws().title}
                </Text>
              </View>
              <If when={metadataParts().length > 0}>
                <View class="flex-row items-center gap-2 pl-[17px] min-w-0">
                  <Each of={metadataParts()} key={(fact) => fact.text}>
                    {(fact) => (
                      <View class="flex-row items-center gap-1 min-w-0">
                        <Icon name={fact().icon} size={12} tintColor={token("muted-foreground")} />
                        <Text class={`${TYPE.workspaceMetadata} text-muted-foreground`} style={{ numberOfLines: 1, lineHeight: 15 }}>
                          {fact().text}
                        </Text>
                      </View>
                    )}
                  </Each>
                </View>
              </If>
            </BaseButton>
          }
          popupClass={`min-w-[176px] rounded-[12px] bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
          popupStartingClass={MOTION_CLASS.menuStartingDown}
          popupEndingClass={MOTION_CLASS.menuEndingDown}
        >
          <WorkspaceRowMenuItems ws={ws} />
        </ContextMenu>
        <If when={(hovered() || optionsOpen()) && !isSurfaceBlocked() && !dragging()}>
          <View
            class="absolute right-[8.25px] top-0 bottom-0 flex-row items-center justify-center"
            style={{ pointerEvents: "auto" }}
          >
            <Menu
              open={isSurfaceBlocked() ? false : null}
              onOpenChange={(event) => optionsOpen.set(event.open)}
              trigger={
                <View
                  testID={`sidebar-workspace-options-${ws().key}`}
                  accessibilityLabel={t("navigator-workspace-options")}
                  class={`h-[26px] w-[26px] items-center justify-center rounded-[8px] hover:bg-foreground/6 ${MOTION_CLASS.iconButton}`}
                  style={{ pointerEvents: isSurfaceBlocked() ? "none" : "auto" }}
                >
                  <Icon name="dots" size={12} tintColor={token("muted-foreground")} />
                </View>
              }
              popupClass={`min-w-[176px] rounded-[12px] bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
              popupStartingClass={MOTION_CLASS.menuStartingDown}
              popupEndingClass={MOTION_CLASS.menuEndingDown}
            >
              <WorkspaceRowMenuItems ws={ws} />
            </Menu>
          </View>
        </If>
      </View>
    </View>
  );
}

