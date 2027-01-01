import { GLASS_CLASS, glassLiftedShadow, glassShadow, Icon, LAYOUT, MOTION_CLASS, Spinner, TYPE } from "@morino/kit";
import { colorScheme, computed, safeArea, Scroll, signal, Text, token, View, windowSize } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { CoreMainPageNavigation, type ProjectSummary } from "morino-client/native";
import { dispatch } from "@/host/actions";
import { runCommand } from "@/host/commands";
import { getHostContext } from "@/host/context";
import {
  archivesDialogOpen,
  notificationCenterOpen,
  toggleNotificationCenter,
} from "@/state/dialogs";
import { HostPill } from "@/shell/Titlebar";
import {
  getHostFilter,
  getNavigatorMode,
  getNotificationCenter,
  getPreferences,
  getProjectOrder,
  getSessionsResizeStep,
  getSidebarSearch,
  getSidebarWidthRange,
  getWorkspaceOrder,
  isCompactLayout,
  isSettingsOpen,
  isSidebarFullscreen,
  isSidebarOverlay,
  isSidebarSearchOpen,
  resetSessionsHeight,
  resetSidebarWidth,
  sessionsHeight,
  sessionsHeightRange,
  setSessionsHeight,
  setSidebarSearchOpen,
  setSidebarWidth,
  sidebarDisplayWidth,
  sidebarWidth,
  t,
  toggleQuickAppearance,
  uiInputStyle,
  uiTypeStyle,
  workspace,
} from "@/state";
import { isSurfaceBlocked } from "@/surface/guards/gates";
import { animateDisclosure } from "@/surface/motion";
import { getOpenPanels } from "@/surface/store";
import { ResizeGrip } from "@/surface/views/ResizeGrip";
import { bindSidebarDragRoot } from "./drag";
import { activityGroups, filterProjects, flattenSearchResults, searchSidebarResults, workspaceHostLabel, workspaceMetadata, type SearchResult } from "./model";
import { isSidebarOrderDragging } from "./orderDrag";
import { SidebarDragLayer, sidebarTooltip, UpdateBanner, ViewSwitcher } from "./SidebarControls";
import { SidebarProjectGroup } from "./SidebarProjectGroup";
import { SidebarWorkspaceRow } from "./SidebarWorkspaceRow";
import { WorkspaceOpenPanels } from "./WorkspaceOpenPanels";

function useOrderedProjects(): ProjectSummary[] {
  const order = getProjectOrder();
  const rank = new Map(order.map((id, index) => [id, index]));
  const list = filterProjects(workspace(), getHostFilter(), getSidebarSearch()).slice();
  if (rank.size > 0) {
    list.sort((a, b) => {
      const ra = rank.get(a.id) ?? Number.MAX_SAFE_INTEGER;
      const rb = rank.get(b.id) ?? Number.MAX_SAFE_INTEGER;
      return ra - rb;
    });
  }
  return list;
}

function activateSearchResult(result: SearchResult) {
  if (result.kind === "workspace" && result.workspaceKey) {
    void dispatch({ type: "SwitchWorkspace", workspaceKey: result.workspaceKey });
  } else if (result.panelId) {
    void dispatch({ type: "FocusPanel", resource: result.panelId });
  }
  void dispatch({ type: "SetSidebarSearch", query: "" });
}


/** Shared bottom floating glass dock preserved identically across Workspace and Settings. */
function SidebarFooterDock() {
  const footerHover = signal<string | null>(null);
  return (
    <View
      class={`flex-col flex-none ${isSidebarFullscreen() ? "gap-2 px-4 pt-1" : "gap-1.5 px-[10px] pt-1"}`}
      style={{ paddingBottom: isSidebarFullscreen() ? Math.max(10, safeArea().bottom + 4) : 10 }}
    >
      <View
        testID="sidebar-footer-dock"
        class={`w-full flex-row items-center justify-start ${GLASS_CLASS.track} ${
          isSidebarFullscreen() ? "gap-1.5 p-[5px]" : "gap-1 p-[4px]"
        }`}
        style={{ boxShadow: glassShadow() }}
      >
        <View class="flex-none flex-row items-center gap-0">
          <BaseButton
            testID="open-settings"
            selected={isSettingsOpen()}
            accessibilityLabel={t("settings-title")}
            tooltip={sidebarTooltip(() => t("settings-title"))}
            onPress={() => void runCommand("shell.settings")}
            onMouseEnter={() => footerHover.set("settings")}
            onMouseLeave={() => footerHover.set(null)}
            class={`flex-none p-0 items-center justify-center ${MOTION_CLASS.iconButton} ${
              isSettingsOpen()
                ? GLASS_CLASS.liftedPill
                : footerHover() === "settings" ? "rounded-full bg-glass-fill-hover" : GLASS_CLASS.iconQuiet
            }`}
            style={{
              width: isSidebarFullscreen() ? 40 : LAYOUT.sidebarFooterButton,
              height: isSidebarFullscreen() ? 40 : LAYOUT.sidebarFooterButton,
              boxShadow: isSettingsOpen() ? glassLiftedShadow() : undefined,
            }}
          >
            <Icon
              name="settings"
              size={isSidebarFullscreen() ? 18 : 16}
              tintColor={token(isSettingsOpen() || footerHover() === "settings" ? "icon-active" : "icon")}
            />
          </BaseButton>
          <BaseButton
            testID="sidebar-refresh"
            accessibilityLabel={t("navigator-daemon-archives")}
            tooltip={sidebarTooltip(() => t("navigator-daemon-archives"))}
            disabled={isSurfaceBlocked()}
            disabledStyle={{ opacity: 1 }}
            onPress={() => void dispatch({ type: "RequestArchives" })}
            onMouseEnter={() => footerHover.set("archive")}
            onMouseLeave={() => footerHover.set(null)}
            class={`flex-none p-0 items-center justify-center ${MOTION_CLASS.iconButton} ${
              archivesDialogOpen()
                ? GLASS_CLASS.liftedPill
                : footerHover() === "archive" ? "rounded-full bg-glass-fill-hover" : GLASS_CLASS.iconQuiet
            }`}
            style={{
              width: isSidebarFullscreen() ? 40 : LAYOUT.sidebarFooterButton,
              height: isSidebarFullscreen() ? 40 : LAYOUT.sidebarFooterButton,
              boxShadow: archivesDialogOpen() ? glassLiftedShadow() : undefined,
            }}
          >
            <Icon name="inbox" size={isSidebarFullscreen() ? 18 : 16} tintColor={token(archivesDialogOpen() || footerHover() === "archive" ? "icon-active" : "icon")} />
          </BaseButton>
          <BaseButton
            testID="sidebar-footer-notifications"
            selected={notificationCenterOpen()}
            accessibilityLabel={t("notifications-badge-label", {
              count: getNotificationCenter().unreadCount,
            })}
            tooltip={sidebarTooltip(() =>
              t("notifications-badge-label", {
                count: getNotificationCenter().unreadCount,
              }),
            )}
            disabled={isSurfaceBlocked()}
            disabledStyle={{ opacity: 1 }}
            onPress={toggleNotificationCenter}
            onMouseEnter={() => footerHover.set("notifications")}
            onMouseLeave={() => footerHover.set(null)}
            class={`relative flex-none p-0 items-center justify-center ${MOTION_CLASS.iconButton} ${
              notificationCenterOpen()
                ? GLASS_CLASS.liftedPill
                : footerHover() === "notifications"
                  ? "rounded-full bg-glass-fill-hover"
                  : GLASS_CLASS.iconQuiet
            }`}
            style={{
              width: isSidebarFullscreen() ? 40 : LAYOUT.sidebarFooterButton,
              height: isSidebarFullscreen() ? 40 : LAYOUT.sidebarFooterButton,
              boxShadow: notificationCenterOpen() ? glassLiftedShadow() : undefined,
            }}
          >
            <Icon
              name="bell"
              size={isSidebarFullscreen() ? 18 : 16}
              tintColor={token(
                notificationCenterOpen() || footerHover() === "notifications"
                  ? "icon-active"
                  : "icon",
              )}
            />
            <If when={getNotificationCenter().unreadCount > 0}>
              <View
                testID="sidebar-footer-notifications-badge"
                class="absolute -top-0.5 -right-0.5 min-w-[14px] h-[14px] px-[3px] rounded-full bg-primary items-center justify-center"
              >
                <Text
                  class="text-[9px] leading-[11px] font-semibold text-primary-foreground"
                  style={{ fontVariant: ["tabular-nums"] }}
                >
                  {getNotificationCenter().unreadCount > 99
                    ? "99+"
                    : String(getNotificationCenter().unreadCount)}
                </Text>
              </View>
            </If>
          </BaseButton>
          <BaseButton
            testID="sidebar-theme-toggle"
            selected={colorScheme() === "dark"}
            accessibilityLabel={t("settings-theme")}
            tooltip={sidebarTooltip(() => t("settings-theme"))}
            onPress={toggleQuickAppearance}
            onMouseEnter={() => footerHover.set("theme")}
            onMouseLeave={() => footerHover.set(null)}
            class={`flex-none p-0 items-center justify-center ${MOTION_CLASS.iconButton} ${
              footerHover() === "theme" ? "rounded-full bg-glass-fill-hover" : GLASS_CLASS.iconQuiet
            }`}
            style={{
              width: isSidebarFullscreen() ? 40 : LAYOUT.sidebarFooterButton,
              height: isSidebarFullscreen() ? 40 : LAYOUT.sidebarFooterButton,
            }}
          >
            <Icon
              name={colorScheme() === "dark" ? "moon" : "sun"}
              size={isSidebarFullscreen() ? 18 : 16}
              tintColor={token(footerHover() === "theme" ? "icon-active" : "icon")}
            />
          </BaseButton>
        </View>
        <View class="flex-1 min-w-0 flex-row items-center justify-end overflow-hidden">
          <HostPill />
        </View>
      </View>
    </View>
  );
}

/** Shell navigation column hosting the Settings panel navigation locked to the same width as Workspace. */
export function SettingsSidebar(props: { fullWidth?: boolean } = {}) {
  return (
    <View
      testID="settings-navigation"
      class={`relative flex-col min-h-0 ${props.fullWidth ? "flex-1" : "flex-none"}`}
      style={{ width: props.fullWidth ? "100%" : sidebarDisplayWidth() }}
    >
      <View class="flex-1 min-h-0 flex-col">
        <CoreMainPageNavigation kind="morino.settings" />
      </View>
      <SidebarFooterDock />
      <If when={!props.fullWidth}>
        <ResizeGrip
          testID="sidebar-resize-grip"
          label={t("shell-resize-navigation")}
          axis="x"
          value={sidebarWidth}
          min={() => getSidebarWidthRange().minWidth}
          max={() => getSidebarWidthRange().maxWidth}
          step={10}
          disabled={isSurfaceBlocked()}
          onChange={setSidebarWidth}
          class="absolute top-0 bottom-0"
          style={{ position: "absolute", right: -5, top: 0, bottom: 0, width: 10 }}
        />
      </If>
    </View>
  );
}

/** Rust-parity transparent Dia workspace sidebar (`apps/morino-client/src/nsh/sidebar.rs`). */
export function Sidebar() {
  const searchIndex = signal(0);
  const composing = signal(false);
  const addHovered = signal(false);
  const queryActive = () => getSidebarSearch().trim().length > 0;
  const hasProjects = () => (workspace().projects ?? []).length > 0;
  const emptyStateMeta = () => {
    const snap = workspace();
    if (snap.connected && hasProjects()) {
      return { icon: "list" as const, heading: t("navigator-no-workspaces"), hint: "", spinning: false };
    }
    if (snap.connected) {
      return { icon: "folder" as const, heading: t("navigator-no-projects"), hint: "", spinning: false };
    }
    if (snap.linkPhase === "reconnecting") {
      return { icon: "refresh-cw" as const, heading: t("shell-reconnecting"), hint: t("navigator-not-connected-hint"), spinning: true };
    }
    if (snap.linkPhase === "syncing") {
      return { icon: "refresh-cw" as const, heading: t("shell-syncing"), hint: t("navigator-not-connected-hint"), spinning: true };
    }
    if (snap.linkPhase === "connecting") {
      return { icon: "loader-circle" as const, heading: t("navigator-host-connecting"), hint: t("navigator-not-connected-hint"), spinning: true };
    }
    return {
      icon: "server" as const,
      heading: t("shell-not-connected"),
      hint: t("navigator-not-connected-hint"),
      spinning: false,
    };
  };
  const searchWorkspaceSubtitle = (ws: ReturnType<typeof searchSidebarResults>["workspaces"][number]) => {
    const meta = workspaceMetadata(ws);
    const parts: string[] = [];
    if (ws.projectTitle) parts.push(ws.projectTitle);
    if (meta.branch || meta.worktree) parts.push(meta.branch ?? t("navigator-detached-head"));
    if (meta.linkedWorktree && meta.worktree) {
      parts.push(meta.worktree.split(/[\\/]/).pop() ?? meta.worktree);
    }
    const hostName = workspaceHostLabel(workspace(), ws);
    if (hostName) parts.push(hostName);
    return parts.join(" · ");
  };
  const filteredProjects = computed(() => useOrderedProjects());
  const activityGroupsModel = computed(() =>
    activityGroups(
      workspace(),
      getHostFilter(),
      getSidebarSearch(),
      getProjectOrder(),
      getWorkspaceOrder(),
    ),
  );
  const searchWorkspaceResults = computed(() =>
    searchSidebarResults(workspace(), getSidebarSearch(), getOpenPanels()).workspaces,
  );
  const searchPanelResults = computed(() =>
    searchSidebarResults(workspace(), getSidebarSearch(), getOpenPanels()).panels,
  );
  const flatSearch = computed(() =>
    flattenSearchResults(workspace(), getSidebarSearch(), getOpenPanels()),
  );
  const clampedSearchIndex = () => {
    const list = flatSearch();
    if (list.length === 0) return 0;
    return Math.max(0, Math.min(list.length - 1, searchIndex()));
  };
  const moveSearchSelection = (delta: number) => {
    const list = flatSearch();
    if (list.length === 0) return;
    searchIndex.set(Math.max(0, Math.min(list.length - 1, clampedSearchIndex() + delta)));
  };
  const confirmSearchSelection = () => {
    const item = flatSearch()[clampedSearchIndex()];
    if (item) activateSearchResult(item);
  };

  return (
    <View
      testID="sidebar"
      class={`relative flex-col min-h-0 ${isSidebarFullscreen() ? "flex-1" : "flex-none"}`}
      style={{ width: isSidebarFullscreen() ? "100%" : sidebarDisplayWidth() }}
    >
      {/* Collapsible search bar (desktop) / Always-visible search bar (fullscreen mobile) */}
      <If when={!isSettingsOpen() && (isSidebarFullscreen() || isSidebarSearchOpen() || getSidebarSearch().length > 0)}>
      <View class={isSidebarFullscreen() ? "px-4 pt-0 pb-3.5" : "px-[10px] pt-0 pb-2"}>
        <View
          testID="sidebar-search-bar"
          class={`w-full flex-row items-center rounded-full border-[0.5px] border-border bg-glass-fill ${
            isSidebarFullscreen() ? "h-11 px-3.5 gap-2.5" : "h-[30px] px-2.5 gap-2"
          } transition-colors duration-[130ms] ease-out focus-within:border-border/80 focus-within:bg-selected-row`}
        >
          <Icon name="search" size={isSidebarFullscreen() ? 15 : 13} tintColor={token("icon")} />
          <Input
            testID="sidebar-search"
            value={getSidebarSearch()}
            placeholder={t("navigator-search-placeholder")}
            accessibilityLabel={t("navigator-search-placeholder")}
            onChange={({ value }) => {
              searchIndex.set(0);
              void dispatch({ type: "SetSidebarSearch", query: value });
            }}
            onCompositionChange={(event) => composing.set(event.composing)}
            onBlur={() => composing.set(false)}
            onSubmit={() => {
              if (!composing()) confirmSearchSelection();
            }}
            onKeyDown={(e: { key: string; preventDefault?: () => void }) => {
              if (composing()) return;
              if (e.key === "ArrowDown") { e.preventDefault?.(); moveSearchSelection(1); }
              else if (e.key === "ArrowUp") { e.preventDefault?.(); moveSearchSelection(-1); }
              else if (e.key === "Escape") {
                e.preventDefault?.();
                animateDisclosure();
                setSidebarSearchOpen(false);
                void dispatch({ type: "SetSidebarSearch", query: "" });
              }
            }}
            class={`flex-1 min-w-0 bg-transparent ${TYPE.workspace} text-foreground placeholder:text-muted-foreground`}
            style={uiInputStyle("workspace")}
          />
          <If when={getSidebarSearch().length > 0 || (!isSidebarFullscreen() && isSidebarSearchOpen())}>
            <BaseButton
              testID="sidebar-search-clear"
              accessibilityLabel={t("navigator-search-clear")}
              onPress={() => {
                if (!isSidebarFullscreen()) {
                  animateDisclosure();
                  setSidebarSearchOpen(false);
                }
                void dispatch({ type: "SetSidebarSearch", query: "" });
              }}
              class={`${isSidebarFullscreen() ? "h-7 w-7" : "h-[22px] w-[22px]"} items-center justify-center rounded-full hover:bg-foreground/6`}
            >
              <Icon name="close" size={isSidebarFullscreen() ? 14 : 12} tintColor={token("icon")} />
            </BaseButton>
          </If>
        </View>
      </View>
      </If>

      {/* Single navigation header row: text ViewSwitcher + B1 Add project pill */}
      <If when={!queryActive()}>
      <View class={isSidebarFullscreen() ? "flex-row items-center justify-between gap-2 px-4 pb-3" : "flex-row items-center justify-between gap-1.5 px-[10px] pb-1.5"}>
        <ViewSwitcher />
        <BaseButton
          testID="sidebar-add-project"
          accessibilityLabel={t("navigator-add-project")}
          tooltip={sidebarTooltip(() => t("navigator-add-project"))}
          onPress={() => void dispatch({ type: "RequestAddProject" })}
          class={`flex-row items-center gap-1.5 rounded-full border-[0.5px] border-border/80 ${
            isSidebarFullscreen() ? "h-[38px] px-3.5" : "h-[26px] px-2.5"
          } ${MOTION_CLASS.button} ${
            addHovered() ? "bg-selected-row border-glass-edge" : "bg-selected-row/85"
          }`}
          style={{ boxShadow: glassShadow() }}
          onMouseEnter={() => addHovered.set(true)}
          onMouseLeave={() => addHovered.set(false)}
        >
          <Icon name="folder-plus" size={isSidebarFullscreen() ? 14 : 13} tintColor={token(addHovered() ? "icon-active" : "icon")} />
          <Text
            class={`${isSidebarFullscreen() ? TYPE.workspace : TYPE.secondary} font-medium text-foreground`}
            style={uiTypeStyle(isSidebarFullscreen() ? "workspace" : "secondary", { fontWeight: 500, numberOfLines: 1 })}
          >
            {t("navigator-add-project")}
          </Text>
        </BaseButton>
      </View>
      <If when={isSidebarFullscreen()}>
        <View class="mx-4 mb-1 h-px bg-border/35" />
      </If>
      </If>

      <Scroll
        class="flex-1 min-w-0 min-h-0"
        contentClass={isSidebarFullscreen() ? "px-4 pt-2 pb-4" : "px-[10px] pt-[2px] pb-2.5"}
        scrollbar={false}
        scrollable={!isSidebarOrderDragging()}
        fadingEdgeLength={{ start: 14, end: 14 }}
      >
        <If
          when={queryActive()}
          else={
        <If
          when={getNavigatorMode() === "projects"}
          else={
            <If
              when={activityGroupsModel().length > 0}
              else={
                <View class="items-center justify-center gap-2 px-3 py-10">
                  <If
                    when={emptyStateMeta().spinning}
                    else={<Icon name={emptyStateMeta().icon} size={24} tintColor={token("icon")} />}
                  >
                    <Spinner name={emptyStateMeta().icon} size={24} tintColor={token("icon")} />
                  </If>
                  <Text class={`${TYPE.workspace} text-muted-foreground text-center`} style={uiTypeStyle("workspace", { fontWeight: 500 })}>
                    {emptyStateMeta().heading}
                  </Text>
                  <If when={emptyStateMeta().hint.length > 0}>
                    <Text class={`${TYPE.secondary} text-muted-foreground text-center`} style={uiTypeStyle("secondary")}>
                      {emptyStateMeta().hint}
                    </Text>
                  </If>
                </View>
              }
            >
              <View testID="sidebar-activity-list" class="gap-2">
                <Each of={activityGroupsModel()} key={(group) => group.activity}>
                  {(group) => (
                    <View class="flex-col gap-1">
                      <View class="flex-row items-center gap-1 px-2 pt-2 pb-1">
                        <Icon
                          name={
                            group().activity === "error"
                              ? "triangle-alert"
                              : group().activity === "running"
                                ? "circle-gauge"
                                : group().activity === "done"
                                  ? "circle-check-big"
                                  : "circle-check"
                          }
                          size={12}
                          tintColor={token(
                            group().activity === "error"
                              ? "status-error"
                              : group().activity === "running"
                                ? "status-running"
                                : group().activity === "done"
                                  ? "status-done"
                                  : "icon",
                          )}
                        />
                        <Text class={`${TYPE.secondary} text-muted-foreground`} style={uiTypeStyle("secondary")}>
                          {t(group().labelKey)}
                        </Text>
                      </View>
                      <Each of={group().rows} key={(ws) => ws.key}>
                        {(ws) => <SidebarWorkspaceRow ws={ws} mode={() => "activity"} />}
                      </Each>
                    </View>
                  )}
                </Each>
              </View>
            </If>
          }
        >
          <If
            when={filteredProjects().length > 0}
            else={
              <View class="items-center justify-center gap-2 px-3 py-10">
                <If
                  when={emptyStateMeta().spinning}
                  else={<Icon name={emptyStateMeta().icon} size={24} tintColor={token("icon")} />}
                >
                  <Spinner name={emptyStateMeta().icon} size={24} tintColor={token("icon")} />
                </If>
                <Text class={`${TYPE.workspace} text-muted-foreground text-center`} style={uiTypeStyle("workspace", { fontWeight: 500 })}>
                  {emptyStateMeta().heading}
                </Text>
                <If when={emptyStateMeta().hint.length > 0}>
                  <Text class={`${TYPE.secondary} text-muted-foreground text-center`} style={uiTypeStyle("secondary")}>
                    {emptyStateMeta().hint}
                  </Text>
                </If>
              </View>
            }
          >
            <View class="flex-col">
              <Each of={filteredProjects()} key={(project) => project.id}>
                {(project, idx) => <SidebarProjectGroup project={project} first={() => idx() === 0} />}
              </Each>
            </View>
          </If>
        </If>
          }
        >
          <View testID="sidebar-search-results" class="flex-col gap-2">
            <If when={flatSearch().length === 0}>
              <View class="items-center justify-center gap-2 px-3 py-10">
                <Icon name="search" size={24} tintColor={token("icon")} />
                <Text class={`${TYPE.workspace} text-muted-foreground text-center`} style={uiTypeStyle("workspace", { fontWeight: 500 })}>
                  {t("navigator-search-empty")}
                </Text>
                <Text class={`${TYPE.secondary} text-muted-foreground text-center`} style={uiTypeStyle("secondary")}>
                  {t("navigator-search-scope")}
                </Text>
              </View>
            </If>
            <If when={searchWorkspaceResults().length > 0}>
              <Text class={`px-2 pt-1 ${TYPE.workspaceMetadata} font-medium text-muted-foreground`} style={uiTypeStyle("workspaceMetadata", { fontWeight: 500 })}>
                {t("navigator-search-group-workspaces")}
              </Text>
              <Each of={searchWorkspaceResults()} key={(ws) => ws.key}>
                {(ws) => {
                  const index = () => flatSearch().findIndex((entry) => entry.kind === "workspace" && entry.id === ws().key);
                  const result = () => flatSearch()[index()];
                  return (
                    <BaseButton
                      testID={`sidebar-search-workspace-${ws().key}`}
                      selected={clampedSearchIndex() === index()}
                      onPress={() => { const item = result(); if (item) activateSearchResult(item); }}
                      class={`flex-col items-stretch gap-0.5 rounded-[10px] px-2 py-1.5 ${MOTION_CLASS.row} ${
                        clampedSearchIndex() === index() ? "bg-selected-row" : "hover:bg-hover/65"
                      }`}
                    >
                      <View class="flex-row items-center gap-1 min-w-0">
                        <Icon name="stack" size={12} tintColor={token("icon")} />
                        <Text class={`flex-1 min-w-0 ${TYPE.workspace} text-foreground`} style={uiTypeStyle("workspace", { numberOfLines: 1 })}>
                          {ws().title}
                        </Text>
                      </View>
                      <If when={searchWorkspaceSubtitle(ws()).length > 0}>
                        <Text class={`${TYPE.workspaceMetadata} text-muted-foreground`} style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1 })}>
                          {searchWorkspaceSubtitle(ws())}
                        </Text>
                      </If>
                    </BaseButton>
                  );
                }}
              </Each>
            </If>
            <If when={searchPanelResults().length > 0}>
              <Text class={`px-2 pt-1 ${TYPE.workspaceMetadata} font-medium text-muted-foreground`} style={uiTypeStyle("workspaceMetadata", { fontWeight: 500 })}>
                {t("navigator-search-group-sessions")}
              </Text>
              <Each of={searchPanelResults()} key={(panel) => panel.id}>
                {(panel) => {
                  const index = () => flatSearch().findIndex((entry) => entry.kind === "panel" && entry.id === panel().id);
                  return (
                    <BaseButton
                      testID={`sidebar-search-panel-${panel().id}`}
                      selected={clampedSearchIndex() === index()}
                      onPress={() => activateSearchResult(panel())}
                      class={`flex-col items-stretch gap-0.5 rounded-[10px] px-2 py-1.5 ${MOTION_CLASS.row} ${
                        clampedSearchIndex() === index() ? "bg-selected-row" : "hover:bg-hover/65"
                      }`}
                    >
                      <Text class={`${TYPE.workspace} text-foreground`} style={uiTypeStyle("workspace", { numberOfLines: 1 })}>
                        {panel().title}
                      </Text>
                      <Text class={`${TYPE.workspaceMetadata} text-muted-foreground`} style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1 })}>
                        {panel().subtitle}
                      </Text>
                    </BaseButton>
                  );
                }}
              </Each>
            </If>
          </View>
        </If>
      </Scroll>

      {/* Row 4: Current Workspace open tabs section, vertically resizable. */}
      <If when={!isSidebarFullscreen()}>
      <View
        testID="sidebar-sessions"
        ref={bindSidebarDragRoot}
        class="relative flex-col flex-none min-h-0"
        style={{ height: sessionsHeight() }}
      >
        <If when={!isCompactLayout()}>
          <ResizeGrip
            testID="sessions-resize-grip"
            label={t("shell-resize-sessions")}
            axis="y"
            invert={true}
            value={sessionsHeight}
            min={() => sessionsHeightRange().minHeight}
            max={() => sessionsHeightRange().maxHeight}
            step={getSessionsResizeStep()}
            disabled={isSurfaceBlocked()}
            onChange={setSessionsHeight}
            onReset={resetSessionsHeight}
            class="absolute left-0 right-0"
            style={{ position: "absolute", left: 0, right: 0, top: -5, height: 10 }}
          />
        </If>
        <View class="h-px bg-border/45" />
        <WorkspaceOpenPanels />
        <SidebarDragLayer />
      </View>
      </If>

      <UpdateBanner />

      <SidebarFooterDock />
      <If when={!isSidebarOverlay()}>
        <ResizeGrip
          testID="sidebar-resize-grip"
          label={t("shell-resize-navigation")}
          axis="x"
          value={sidebarWidth}
          min={() => getSidebarWidthRange().minWidth}
          max={() => getSidebarWidthRange().maxWidth}
          step={10}
          disabled={isSurfaceBlocked()}
          onChange={setSidebarWidth}
          onReset={resetSidebarWidth}
          class="absolute top-0 bottom-0 right-0"
          style={{ position: "absolute", top: 0, bottom: 0, right: 0, width: 9 }}
        />
      </If>
    </View>
  );
}
