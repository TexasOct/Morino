import { Icon, MOTION_CLASS, TYPE } from "@morino/kit";
import { signal, Text, token, View } from "nsh";
import { Button as BaseButton, ContextMenu, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { MorinoRuntime, type ProjectSummary } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { openProjectActionDialog } from "@/shell/dialogs";
import {
  getHostFilter,
  getSidebarSearch,
  getWorkspaceOrder,
  isProjectCollapsed,
  reorderProjects,
  t,
  toggleProject,
  workspace,
} from "@/state";
import { isSurfaceBlocked } from "@/surface/guards/gates";
import { sidebarGroupTarget } from "./drag";
import { projectPath, workspacesForProject as modelWorkspacesForProject } from "./model";
import { sidebarOrderDrag, sidebarOrderDragging, sidebarOrderTransformStyle } from "./orderDrag";
import { SidebarWorkspaceRow } from "./SidebarWorkspaceRow";

function ProjectRowMenuItems(props: { project: () => ProjectSummary }) {
  const project = () => props.project();
  return (
    <>
      <MenuItem
        testID="sidebar-project-new-workspace"
        disabled={isSurfaceBlocked()}
        onSelect={() => openProjectActionDialog({ kind: "create-workspace", projectId: project().id, title: "" })}
        class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="plus" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("navigator-new-workspace")}</Text>
      </MenuItem>
      <MenuItem
        testID="sidebar-project-rename"
        disabled={isSurfaceBlocked()}
        onSelect={() => openProjectActionDialog({ kind: "rename-project", projectId: project().id, title: project().title })}
        class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="pencil" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("navigator-rename-project")}</Text>
      </MenuItem>
      <MenuItem
        testID="sidebar-project-remove"
        disabled={isSurfaceBlocked()}
        onSelect={() => openProjectActionDialog({ kind: "remove-project", projectId: project().id, title: project().title })}
        class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="trash" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("navigator-remove-project")}</Text>
      </MenuItem>
      <MenuSeparator class="my-1 h-px bg-border" />
      <MenuItem
        testID="sidebar-project-copy-path"
        disabled={isSurfaceBlocked()}
        onSelect={() => MorinoRuntime.copyText(projectPath(project()))}
        class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="copy" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("git-copy-path")}</Text>
      </MenuItem>
      <MenuItem
        testID="sidebar-project-reveal"
        disabled={isSurfaceBlocked()}
        onSelect={() => MorinoRuntime.revealInFinder(projectPath(project()))}
        class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
      >
        <Icon name="folder-open" size={14} tintColor={token("muted-foreground")} />
        <Text class={`${TYPE.menu} text-popover-foreground`}>{t("navigator-open-project-folder")}</Text>
      </MenuItem>
    </>
  );
}

export function SidebarProjectGroup(props: { project: () => ProjectSummary; first?: () => boolean }) {
  const project = () => props.project();
  const hovered = signal(false);
  const optionsOpen = signal(false);
  const orderMeta = () => ({
    kind: "project" as const,
    id: project().id,
    projectId: null,
    title: project().title,
  });
  const order = sidebarOrderDrag(
    orderMeta,
    (target, after) => reorderProjects(project().id, target, after),
  );
  const dragging = () => sidebarOrderDragging(orderMeta());
  const createDefaultWorkspace = () => {
    void dispatch({
      type: "CreateWorkspace",
      projectId: project().id,
      title: t("workspace-create-title"),
    });
  };
  return (
    <View
      ref={order.target}
      testID={`sidebar-project-${project().id}`}
      class={props.first?.() === false ? "flex-col gap-0.5 pt-[10px]" : "flex-col gap-0.5"}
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
              testID={`sidebar-project-header-${project().id}`}
              accessibilityLabel={project().title}
              onPress={() => void dispatch({ type: "ToggleProject", projectId: project().id })}
              class={`w-full min-h-[35px] flex-row items-center gap-[3px] rounded-[8px] pl-[8.25px] py-[6.75px] pr-[8.25px] ${MOTION_CLASS.row} ${
                dragging() ? "bg-secondary shadow-md" : hovered() ? "bg-foreground/5" : ""
              }`}
              style={hovered() || optionsOpen() ? { paddingRight: 41 } : undefined}
            >
              <View class="w-[14px] h-[14px] items-center justify-center flex-none">
                <Icon
                  name={isProjectCollapsed(project().id) ? "folder" : "folder-open"}
                  size={14}
                  tintColor={token(hovered() ? "foreground" : "muted-foreground")}
                />
              </View>
              <Text
                class={`flex-1 ${TYPE.projectTitle} ${hovered() ? "text-foreground" : "text-muted-foreground"}`}
                style={{ numberOfLines: 1, fontWeight: 550, lineHeight: 18 }}
              >
                {project().title}
              </Text>
            </BaseButton>
          }
          popupClass={`min-w-[176px] rounded-[12px] bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
          popupStartingClass={MOTION_CLASS.menuStartingDown}
          popupEndingClass={MOTION_CLASS.menuEndingDown}
        >
          <ProjectRowMenuItems project={project} />
        </ContextMenu>
        <If when={(hovered() || optionsOpen()) && !isSurfaceBlocked() && !dragging()}>
          <View
            class="absolute right-[8.25px] top-0 bottom-0 flex-row items-center gap-0.5"
            style={{ pointerEvents: "auto" }}
          >
            <BaseButton
              testID={`sidebar-project-add-workspace-${project().id}`}
              accessibilityLabel={t("navigator-new-workspace")}
              onPress={createDefaultWorkspace}
              class={`h-[26px] w-[26px] items-center justify-center rounded-[8px] hover:bg-foreground/6 ${MOTION_CLASS.iconButton}`}
            >
              <Icon name="plus" size={12} tintColor={token("muted-foreground")} />
            </BaseButton>
            <Menu
              open={isSurfaceBlocked() ? false : null}
              onOpenChange={(event) => optionsOpen.set(event.open)}
              trigger={
                <View
                  testID={`sidebar-project-options-${project().id}`}
                  accessibilityLabel={t("navigator-project-options")}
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
              <ProjectRowMenuItems project={project} />
            </Menu>
          </View>
        </If>
      </View>
      <If when={!isProjectCollapsed(project().id)}>
        <View class="flex-col gap-0.5">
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

