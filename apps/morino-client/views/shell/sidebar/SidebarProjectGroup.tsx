import { ActionSheet, createSheetTransition, glassOverlayStyle, glassPopupMacos, Icon, ICON_SIZE, ListRow, MenuGlassPrimer, menuPopupClass, MOTION_CLASS, TYPE } from "@morino/kit";
import { reduceMotion, signal, Text, token, View } from "nsh";
import { Button as BaseButton, ContextMenu, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { MorinoRuntime, type ProjectSummary } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { openProjectActionDialog } from "@/state/dialogs";
import {
  getHostFilter,
  getSidebarSearch,
  getWorkspaceOrder,
  isCompactLayout,
  isProjectCollapsed,
  reorderProjects,
  t,
  uiTypeStyle,
  workspace,
} from "@/state";
import { createGuardedMenuOpen, isSurfaceBlocked } from "@/surface/guards/gates";
import { sidebarGroupTarget } from "./drag";
import {
  isHostConnected,
  isLocalHost,
  projectPath,
  workspacesForProject as modelWorkspacesForProject,
} from "./model";
import { sidebarOrderDrag, sidebarOrderDragging, sidebarOrderTransformStyle } from "./orderDrag";
import { sidebarTooltip } from "./SidebarControls";
import { SidebarWorkspaceRow } from "./SidebarWorkspaceRow";

function ProjectRowMenuItems(props: { project: () => ProjectSummary }) {
  const project = () => props.project();
  const hostOnline = () => isHostConnected(workspace(), project().hostKey);
  const localHost = () => isLocalHost(workspace(), project().hostKey);
  return (
    <>
      <MenuItem
        testID="sidebar-project-new-workspace"
        disabled={isSurfaceBlocked() || !hostOnline()}
        onSelect={() => openProjectActionDialog({ kind: "create-workspace", projectId: project().id, title: "" })}
        class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
      >
        <Icon name="plus" size={14} tintColor={token("icon")} />
        <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("navigator-new-workspace")}</Text>
      </MenuItem>
      <MenuItem
        testID="sidebar-project-rename"
        disabled={isSurfaceBlocked() || !hostOnline()}
        onSelect={() => openProjectActionDialog({ kind: "rename-project", projectId: project().id, title: project().title })}
        class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
      >
        <Icon name="pencil" size={14} tintColor={token("icon")} />
        <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("navigator-rename-project")}</Text>
      </MenuItem>
      <MenuItem
        testID="sidebar-project-remove"
        disabled={isSurfaceBlocked() || !hostOnline()}
        onSelect={() => openProjectActionDialog({ kind: "remove-project", projectId: project().id, title: project().title })}
        class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
      >
        <Icon name="trash" size={14} tintColor={token("icon")} />
        <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("navigator-remove-project")}</Text>
      </MenuItem>
      <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
      <MenuItem
        testID="sidebar-project-copy-path"
        disabled={isSurfaceBlocked()}
        onSelect={() => MorinoRuntime.copyText(projectPath(project()))}
        class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
      >
        <Icon name="copy" size={14} tintColor={token("icon")} />
        <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("common-copy-path")}</Text>
      </MenuItem>
      <If when={localHost()}>
        <MenuItem
          testID="sidebar-project-reveal"
          disabled={isSurfaceBlocked()}
          onSelect={() => MorinoRuntime.revealInFinder(projectPath(project()))}
          class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
        >
          <Icon name="folder-open" size={14} tintColor={token("icon")} />
          <Text class={`${TYPE.menu} text-popover-foreground`} style={uiTypeStyle("menu")}>{t("navigator-open-project-folder")}</Text>
        </MenuItem>
      </If>
    </>
  );
}

export function SidebarProjectGroup(props: { project: () => ProjectSummary; first?: () => boolean }) {
  const project = () => props.project();
  const hovered = signal(false);
  const optionsMenu = createGuardedMenuOpen();
  const optionsSheet = createSheetTransition(optionsMenu.open);
  const creating = signal(false);
  const hostOnline = () => isHostConnected(workspace(), project().hostKey);
  const compact = () => isCompactLayout();
  const canReorder = () => !isSurfaceBlocked() && getSidebarSearch().trim().length === 0;
  const orderMeta = () => ({
    kind: "project" as const,
    id: project().id,
    projectId: null,
    title: project().title,
  });
  const order = sidebarOrderDrag(
    orderMeta,
    (target, after) => reorderProjects(project().id, target, after),
    canReorder,
    { longPress: compact },
  );
  const dragging = () => sidebarOrderDragging(orderMeta());
  const showActions = () => (hovered() || optionsMenu.open() || compact()) && !dragging();
  const createDefaultWorkspace = () => {
    if (isSurfaceBlocked() || !hostOnline() || creating()) return;
    creating.set(true);
    void dispatch({
      type: "CreateWorkspace",
      projectId: project().id,
      title: t("workspace-create-title"),
    })
      .then((ok) => {
        if (!ok) void dispatch({ type: "ShowToast", message: t("navigator-status-error"), level: "error" });
      })
      .finally(() => creating.set(false));
  };
  const renderHeaderButton = () => (
    <BaseButton
      testID={`sidebar-project-header-${project().id}`}
      accessibilityLabel={project().title}
      accessibilityState={{ expanded: !isProjectCollapsed(project().id) }}
      onPress={() => {
        if (order.shouldSuppressPress()) return;
        void dispatch({ type: "ToggleProject", projectId: project().id });
      }}
      class={`w-full ${compact() ? "min-h-[36px]" : "min-h-[26px]"} flex-row items-center gap-[6px] rounded-[9px] pl-[8px] py-0 ${MOTION_CLASS.row} ${
        dragging() ? "bg-secondary shadow-md" : hovered() ? "bg-foreground/5" : ""
      }`}
      style={{
        paddingRight: showActions() ? (compact() ? 80 : 58) : 8,
      }}
    >
      <View
        class={`w-[14px] h-[14px] items-center justify-center flex-none ${
          reduceMotion() ? "" : MOTION_CLASS.chevron
        }`}
        style={{
          transform: [{ rotate: isProjectCollapsed(project().id) ? "0deg" : "90deg" }],
        }}
      >
        <Icon
          name="chevron-right"
          size={13.5}
          tintColor={token(hovered() ? "icon-active" : "icon")}
        />
      </View>
      <View
        class="flex-1 min-w-0 overflow-hidden"
        tooltip={sidebarTooltip(() => project().title)}
      >
        <Text
          class={`w-full ${TYPE.projectTitle} ${hovered() ? "text-foreground" : "text-muted-foreground"}`}
          style={uiTypeStyle("projectTitle", { fontWeight: 550, numberOfLines: 1 })}
        >
          {project().title}
        </Text>
      </View>
    </BaseButton>
  );
  return (
    <View
      ref={order.target}
      testID={`sidebar-project-${project().id}`}
      class={props.first?.() === false ? "flex-col gap-0.5 pt-2.5" : "flex-col gap-0.5"}
      style={sidebarOrderTransformStyle(orderMeta())}
    >
      <View
        class="relative w-full"
        onMouseEnter={() => hovered.set(true)}
        onMouseLeave={() => hovered.set(false)}
      >
        <View {...order.handlers} class="w-full">
          <If when={!compact()} else={renderHeaderButton()}>
            <ContextMenu
              disabled={isSurfaceBlocked()}
              trigger={renderHeaderButton()}
              popupClass={menuPopupClass("min-w-[176px]")}
              popupStyle={glassOverlayStyle("menu")}
              popupMacos={glassPopupMacos()}
              popupStartingClass={MOTION_CLASS.menuStartingDown}
              popupEndingClass={MOTION_CLASS.menuEndingDown}
            >
              <MenuGlassPrimer />
              <ProjectRowMenuItems project={project} />
            </ContextMenu>
          </If>
        </View>
        <View
          class={`absolute right-[4px] top-0 bottom-0 flex-row items-center ${compact() ? "gap-2" : "gap-0.5"} ${MOTION_CLASS.hoverActions} ${
            showActions() ? "opacity-100" : "opacity-0 focus-within:opacity-100"
          }`}
          style={{ pointerEvents: showActions() ? "auto" : "none" }}
        >
          <BaseButton
            testID={`sidebar-project-add-workspace-${project().id}`}
            accessibilityLabel={t("navigator-new-workspace")}
            tooltip={sidebarTooltip(() => t("navigator-new-workspace"))}
            disabled={isSurfaceBlocked() || !hostOnline() || creating()}
            disabledStyle={{ opacity: hostOnline() ? 1 : 0.45 }}
            hitSlop={compact() ? { top: 6, right: 4, bottom: 6, left: 4 } : undefined}
            onPress={createDefaultWorkspace}
            class={`${compact() ? "h-[32px] w-[32px]" : "h-[24px] w-[24px]"} items-center justify-center rounded-full hover:bg-foreground/6 ${MOTION_CLASS.iconButton}`}
          >
            <Icon name="plus" size={compact() ? ICON_SIZE.sm() : 12} tintColor={token("icon")} />
          </BaseButton>
          <If
            when={!compact()}
            else={
              <BaseButton
                testID={`sidebar-project-options-${project().id}`}
                accessibilityLabel={t("navigator-project-options")}
                disabled={isSurfaceBlocked()}
                hitSlop={{ top: 6, right: 4, bottom: 6, left: 4 }}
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
                  testID={`sidebar-project-options-${project().id}`}
                  accessibilityLabel={t("navigator-project-options")}
                  tooltip={sidebarTooltip(() => t("navigator-project-options"))}
                  class={`h-[24px] w-[24px] items-center justify-center rounded-full hover:bg-foreground/6 ${MOTION_CLASS.iconButton}`}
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
              <MenuGlassPrimer />
              <ProjectRowMenuItems project={project} />
            </Menu>
          </If>
        </View>
      </View>
      <If when={compact()}>
        <ActionSheet
          testID={`sidebar-project-sheet-${project().id}`}
          open={optionsMenu.open()}
          onClose={optionsSheet.close}
          onDismissed={optionsSheet.onDismissed}
          title={project().title}
          closeLabel={t("common-close")}
        >
          <ListRow
            testID="sidebar-project-new-workspace"
            title={t("navigator-new-workspace")}
            leading={<Icon name="plus" size={ICON_SIZE.md()} tintColor={token("icon")} />}
            disabled={isSurfaceBlocked() || !hostOnline()}
            onPress={() => {
              optionsSheet.closeThen(() => {
                openProjectActionDialog({ kind: "create-workspace", projectId: project().id, title: "" });
              });
            }}
          />
          <ListRow
            testID="sidebar-project-rename"
            title={t("navigator-rename-project")}
            leading={<Icon name="pencil" size={ICON_SIZE.md()} tintColor={token("icon")} />}
            disabled={isSurfaceBlocked() || !hostOnline()}
            onPress={() => {
              optionsSheet.closeThen(() => {
                openProjectActionDialog({ kind: "rename-project", projectId: project().id, title: project().title });
              });
            }}
          />
          <ListRow
            testID="sidebar-project-remove"
            title={t("navigator-remove-project")}
            leading={<Icon name="trash" size={ICON_SIZE.md()} tintColor={token("icon")} />}
            disabled={isSurfaceBlocked() || !hostOnline()}
            onPress={() => {
              optionsSheet.closeThen(() => {
                openProjectActionDialog({ kind: "remove-project", projectId: project().id, title: project().title });
              });
            }}
          />
          <View class="my-1 mx-2 h-px bg-border/55" />
          <ListRow
            testID="sidebar-project-copy-path"
            title={t("common-copy-path")}
            leading={<Icon name="copy" size={ICON_SIZE.md()} tintColor={token("icon")} />}
            disabled={isSurfaceBlocked()}
            onPress={() => {
              optionsSheet.close();
              MorinoRuntime.copyText(projectPath(project()));
            }}
          />
          <If when={isLocalHost(workspace(), project().hostKey)}>
            <ListRow
              testID="sidebar-project-reveal"
              title={t("navigator-open-project-folder")}
              leading={<Icon name="folder-open" size={ICON_SIZE.md()} tintColor={token("icon")} />}
              disabled={isSurfaceBlocked()}
              onPress={() => {
                optionsSheet.close();
                MorinoRuntime.revealInFinder(projectPath(project()));
              }}
            />
          </If>
        </ActionSheet>
      </If>
      <If when={!isProjectCollapsed(project().id)}>
        <View class="flex-col gap-1">
          <Each
            of={modelWorkspacesForProject(
              workspace(),
              project().id,
              getHostFilter(),
              getSidebarSearch(),
              getWorkspaceOrder()[project().id] ?? [],
            )}
            key={(ws) => ws.key}
          >
            {(ws) => <SidebarWorkspaceRow ws={ws} mode={() => "projects"} />}
          </Each>
        </View>
      </If>
    </View>
  );
}

