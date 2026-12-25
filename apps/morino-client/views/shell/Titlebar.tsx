import { TYPE } from "@morino/kit";
import {
  Icon,
  LAYOUT,
  MOTION_CLASS,
  StatusDot,
  type IconName,
  type StatusTone,
} from "@morino/kit";
import { computed, platform, Scroll, Text, token, View } from "nsh";
import { Button as BaseButton, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { titleBar as titleBarArea } from "nsh/desktop";
import { getAddMenuEntries, getPanelSpec } from "@/plugins/registry";
import { asIconName } from "@morino/kit";
import { AddMenuItemIcon } from "@/surface/views/AddMenuItemIcon";
import { TopTabStrip } from "@/shell/TopTabStrip";
import { collectLeaves } from "@/surface/model";
import { tabGesture } from "@/surface/drag/tabGesture";
import { dispatch } from "@/host/actions";
import { runCommand } from "@/host/commands";
import {
  activePanel,
  getMainPageId,
  getMergedAddMenuEntries,
  getOpenPanels,
  getStages,
} from "@/surface/store";
import {
  getHostFilter,
  isCompactLayout,
  isDrawerOpen,
  isSettingsOpen,
  isSidebarDocked,
  isSidebarOpen,
  sidebarWidth,
  t,
  uiTypeStyle,
  workspace,
} from "@/state";
import { titlebarHeight } from "@/host/window";
import { hostDotClass, hostMenuPhaseLabelKey, selectedHostPhase } from "@/hosts/model";
import { isSurfaceBlocked } from "@/surface/guards/gates";

function phaseTone(phase: string): StatusTone {
  switch (phase) {
    case "connected":
      return "done";
    case "syncing":
    case "connecting":
    case "reconnecting":
      return "running";
    case "disconnected":
    case "unsupported":
      return "error";
    default:
      return "idle";
  }
}

export function HostPill() {
  const hosts = () => workspace().hosts ?? [];
  const currentLabel = computed(() => {
    const filter = getHostFilter();
    const list = hosts();
    if (filter) {
      const found = list.find((h) => h.key === filter);
      if (found) return found.hostname || found.label;
    }
    if (list.length > 1) return t("navigator-host-all");
    if (list.length === 1) return list[0]!.hostname || list[0]!.label;
    return workspace().serverHostname || t("navigator-host-remote");
  });
  const anyConnected = () => workspace().connected || hosts().some((h) => h.connected);
  const blocked = () => isSurfaceBlocked();
  const allSelected = () => getHostFilter() === null;
  return (
    <Menu
      open={blocked() ? false : null}
      placement="bottom"
      align="start"
      offset={4}
      trigger={
        <View
          testID="host-pill"
          desktop={{ windowDrag: false }}
          accessibilityLabel={t("navigator-host-menu-title")}
          class={`h-[30px] max-w-[180px] flex-row items-center gap-[3px] rounded-[8px] px-[5px] hover:bg-hover/80 ${MOTION_CLASS.button}`}
          style={{ opacity: 1 }}
        >
          <If when={isCompactLayout()}>
            <StatusDot tone={anyConnected() ? "done" : "error"} size={6} />
          </If>
          <Text
            class={`${TYPE.workspace} font-semibold text-primary`}
            style={uiTypeStyle("workspace", { fontWeight: 600, numberOfLines: 1 })}
          >
            {currentLabel()}
          </Text>
          <Icon name="chevron-down" size={13} tintColor={token("primary")} />
        </View>
      }
      popupClass={`min-w-[228px] max-w-[300px] rounded-[12px] border border-border bg-popover p-[6px] shadow-md ${MOTION_CLASS.menuPopup}`}
      popupStartingClass={MOTION_CLASS.menuStartingDown}
      popupEndingClass={MOTION_CLASS.menuEndingDown}
    >
      <View class="px-[10px] pt-[5px] pb-[6px]">
        <Text
          class={`${TYPE.secondary} font-medium text-muted-foreground`}
          style={uiTypeStyle("secondary", { fontWeight: 500 })}
        >
          {t("navigator-host-menu-title")}
        </Text>
      </View>
      <MenuItem
        testID="host-menu-all"
        checked={allSelected()}
        onSelect={() => {
          if (isSurfaceBlocked()) return;
          void dispatch({ type: "SetHostFilter", hostKey: null });
        }}
        class={`flex-row items-center gap-[10px] rounded-[8px] px-[10px] py-[7px] ${MOTION_CLASS.row} ${
          allSelected()
            ? "bg-selected-row shadow-sm"
            : "hover:bg-foreground/6 focus:bg-foreground/6"
        }`}
      >
        <View class="w-[16px] h-[16px] items-center justify-center flex-none">
          <Icon
            name="server"
            size={14}
            tintColor={token(allSelected() ? "foreground" : "muted-foreground")}
          />
        </View>
        <View class="flex-1 min-w-0 flex-col gap-[1.5px]">
          <Text
            class={`${TYPE.menu} ${allSelected() ? "text-foreground" : "text-popover-foreground/90"}`}
            style={uiTypeStyle("menu", {
              fontWeight: allSelected() ? 550 : undefined,
              numberOfLines: 1,
            })}
          >
            {t("navigator-host-all")}
          </Text>
          <Text
            class={`${TYPE.workspaceMetadata} font-normal text-muted-foreground`}
            style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1 })}
          >
            {t("navigator-host-all-summary", { count: hosts().length })}
          </Text>
        </View>
      </MenuItem>
      <Each of={hosts()} key={(host) => host.key}>
        {(host) => {
          const isSelected = () => getHostFilter() === host().key;
          const idx = () => {
            const extra = host() as typeof host extends () => infer T ? T & { hostIndex?: number } : never;
            if (typeof extra.hostIndex === "number") return extra.hostIndex;
            const found = hosts().findIndex((h) => h.key === host().key);
            return found >= 0 ? found : 0;
          };
          const isLocal = () => {
            const extra = host() as typeof host extends () => infer T ? T & { isLocal?: boolean } : never;
            return extra.isLocal === true || host().endpointKind === "local";
          };
          const subtitle = () => {
            const roleText = t(isLocal() ? "navigator-host-local" : "navigator-host-remote");
            const statusText = t(hostMenuPhaseLabelKey(host().phase));
            const extra = host() as typeof host extends () => infer T ? T & { activityStale?: boolean | null } : never;
            if (host().phase === "connected" && extra.activityStale === true) {
              return `${roleText} · ${statusText} · ${t("navigator-host-activity-stale")}`;
            }
            return `${roleText} · ${statusText}`;
          };
          return (
            <MenuItem
              testID={`host-menu-item-${host().key}`}
              checked={isSelected()}
              onSelect={() => {
                if (isSurfaceBlocked()) return;
                void dispatch({ type: "SetHostFilter", hostKey: host().key });
              }}
              class={`flex-row items-center gap-[10px] rounded-[8px] px-[10px] py-[7px] ${MOTION_CLASS.row} ${
                isSelected()
                  ? "bg-selected-row shadow-sm"
                  : "hover:bg-foreground/6 focus:bg-foreground/6"
              }`}
            >
              <View class="w-[16px] h-[16px] items-center justify-center flex-none">
                <View
                  class={`rounded-full ${hostDotClass(idx())}`}
                  style={{ width: 7, height: 7, opacity: host().connected ? 1 : 0.45 }}
                />
              </View>
              <View class="flex-1 min-w-0 flex-col gap-[1.5px]">
                <Text
                  class={`${TYPE.menu} ${isSelected() ? "text-foreground" : "text-popover-foreground/90"}`}
                  style={uiTypeStyle("menu", {
                    fontWeight: isSelected() ? 550 : undefined,
                    numberOfLines: 1,
                  })}
                >
                  {host().hostname || host().label}
                </Text>
                <Text
                  class={`${TYPE.workspaceMetadata} font-normal text-muted-foreground`}
                  style={uiTypeStyle("workspaceMetadata", { numberOfLines: 1 })}
                >
                  {subtitle()}
                </Text>
              </View>
            </MenuItem>
          );
        }}
      </Each>
      <MenuSeparator class="my-[5px] h-px bg-border/60" />
      <MenuItem
        testID="host-manage-open"
        disabled={blocked()}
        onSelect={() => {
          if (!isSurfaceBlocked()) void dispatch({ type: "RequestManageHosts" });
        }}
        class={`flex-row items-center gap-[10px] rounded-[8px] px-[10px] py-[7px] ${MOTION_CLASS.row} hover:bg-foreground/6 focus:bg-foreground/6`}
      >
        <View class="w-[16px] h-[16px] items-center justify-center flex-none">
          <Icon name="settings-2" size={14} tintColor={token("muted-foreground")} />
        </View>
        <Text
          class={`${TYPE.menu} text-popover-foreground`}
          style={uiTypeStyle("menu")}
        >
          {t("navigator-host-manage")}
        </Text>
      </MenuItem>
    </Menu>
  );
}

function DesktopTitlebar(props: { leftClearance: () => number; leftZoneMinWidth: () => number }) {
  const page = () => getMainPageId();
  const showingPage = () => page() !== null;
  const settings = () => page() === "settings";
  const hasWorkspace = () => workspace().selectedWorkspaceKey !== null || getOpenPanels().length > 0;

  const addMenuItems = computed(() => getMergedAddMenuEntries(getAddMenuEntries()));
  const primaryMenuItems = computed(() =>
    addMenuItems().filter((entry) => entry.section === "primary"),
  );
  const profileMenuItems = computed(() =>
    addMenuItems().filter((entry) => entry.section === "profile"),
  );
  const agentMenuItems = computed(() =>
    addMenuItems().filter((entry) => entry.section === "agent"),
  );

  return (
    <View
      class="flex-1 flex-row items-center min-w-0 pr-4"
      style={{ paddingLeft: props.leftClearance() }}
    >
      <View
        class="flex-row items-center gap-2 pr-2 flex-none"
        style={{ minWidth: props.leftZoneMinWidth() }}
      >
        <BaseButton
          testID="toggle-sidebar"
          desktop={{ windowDrag: false }}
          selected={isSidebarOpen()}
          accessibilityLabel={t(isSidebarOpen() ? "shell-hide-sidebar" : "shell.showSidebar")}
          onPress={() => void runCommand("shell.sidebar")}
          class={`items-center justify-center rounded-[8px] hover:bg-hover/80 ${MOTION_CLASS.iconButton}`}
          style={{ width: LAYOUT.controlHeight, height: LAYOUT.controlHeight }}
        >
          <Icon
            name="panel-left"
            size={16}
            tintColor={token(isSidebarOpen() ? "foreground" : "muted-foreground")}
          />
        </BaseButton>

        <If when={settings()}>
          <View class="flex-row items-center gap-1">
            <If when={!isSidebarOpen()}>
              <BaseButton
                testID="titlebar-settings-back"
                desktop={{ windowDrag: false }}
                onPress={() => void runCommand("shell.close")}
                class="flex-row items-center gap-1 h-6 rounded-[8px] px-2 hover:bg-foreground/6"
              >
                <Icon name="chevron-left" size={12} tintColor={token("muted-foreground")} />
                <Text class={`${TYPE.secondary} text-muted-foreground`} style={{ lineHeight: 16 }}>
                  {t("shell-back")}
                </Text>
              </BaseButton>
            </If>
            <Text
              class={`${TYPE.secondary} font-[550] text-muted-foreground px-1`}
              style={{ lineHeight: 18.7, display: isSidebarOpen() ? "none" : "flex" }}
            >
              {t("settings-title")}
            </Text>
          </View>
        </If>
        <If when={!showingPage()}>
          <HostPill />
        </If>
      </View>

      <View class="flex-1 flex-row items-center min-w-0 h-full">
        <If when={!showingPage() && hasWorkspace()}>
          <TopTabStrip />
        </If>
      </View>

      <View class="flex-row items-center gap-2 pl-2 flex-none">
        <If when={showingPage() && !settings()}>
          <BaseButton
            testID="titlebar-page-back"
            desktop={{ windowDrag: false }}
            accessibilityLabel={t("shell-back")}
            onPress={() => void runCommand("shell.close")}
            class={`h-[28px] w-[28px] items-center justify-center rounded-[8px] hover:bg-hover/80 ${MOTION_CLASS.iconButton}`}
          >
            <Icon name="chevron-left" size={15} tintColor={token("muted-foreground")} />
          </BaseButton>
        </If>
        <If when={!showingPage() && hasWorkspace()}>
          <Menu
            trigger={
              <View
                testID="add-tab-trigger"
                desktop={{ windowDrag: false }}
                class={`h-[29px] flex-row items-center gap-1 rounded-[8px] bg-primary px-[10px] hover:opacity-90 active:opacity-80 ${MOTION_CLASS.button}`}
              >
                <Icon name="plus" size={14} tintColor={token("primary-foreground")} />
                <Text class={`${TYPE.secondary} font-medium text-primary-foreground`} style={{ lineHeight: 16 }}>
                  {t("workspace-add-title")}
                </Text>
              </View>
            }
            popupClass={`min-w-[176px] rounded-[12px] bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
            popupStartingClass={MOTION_CLASS.menuStartingDown}
            popupEndingClass={MOTION_CLASS.menuEndingDown}
          >
            <Each of={primaryMenuItems()} key={(item) => item.id}>
              {(item) => (
                <MenuItem
                  testID={`add-tab-${item().id}`}
                  disabled={item().disabled}
                  onSelect={() => void dispatch({ type: "InvokeAddMenu", kind: item().panelKind, id: item().id, placement: "appendToStage" })}
                  class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
                >
                  <AddMenuItemIcon entry={item()} size={14} />
                  <Text class={`${TYPE.menu} text-popover-foreground`}>{item().label}</Text>
                </MenuItem>
              )}
            </Each>
            <If when={profileMenuItems().length > 0}>
              <MenuSeparator class="my-1 h-px bg-border/60" />
              <Each of={profileMenuItems()} key={(item) => item.id}>
                {(item) => (
                  <MenuItem
                    testID={`add-tab-${item().id}`}
                    disabled={item().disabled}
                    onSelect={() => void dispatch({ type: "InvokeAddMenu", kind: item().panelKind, id: item().id, placement: "appendToStage" })}
                    class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
                  >
                    <AddMenuItemIcon entry={item()} size={14} />
                    <Text class={`${TYPE.menu} text-popover-foreground`}>{item().label}</Text>
                  </MenuItem>
                )}
              </Each>
            </If>
            <If when={agentMenuItems().length > 0}>
              <MenuSeparator class="my-1 h-px bg-border/60" />
              <Each of={agentMenuItems()} key={(item) => item.id}>
                {(item) => (
                  <MenuItem
                    testID={`add-tab-${item().id}`}
                    disabled={item().disabled}
                    onSelect={() => void dispatch({ type: "InvokeAddMenu", kind: item().panelKind, id: item().id, placement: "appendToStage" })}
                    class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
                  >
                    <AddMenuItemIcon entry={item()} size={14} />
                    <Text class={`${TYPE.menu} text-popover-foreground`}>{item().label}</Text>
                  </MenuItem>
                )}
              </Each>
            </If>
          </Menu>
        </If>

        <If when={!showingPage()}>
          <BaseButton
            testID="toggle-drawer"
            desktop={{ windowDrag: false }}
            selected={isDrawerOpen()}
            accessibilityLabel={t(isDrawerOpen() ? "shell-hide-inspector" : "shell-show-inspector")}
            onPress={() => void runCommand("shell.inspector")}
            class={`items-center justify-center rounded-[8px] ${MOTION_CLASS.iconButton} ${
              isDrawerOpen() ? "bg-selected-row/80" : "hover:bg-hover/80"
            }`}
            style={{ width: LAYOUT.titlebarAction, height: LAYOUT.titlebarAction }}
          >
            <Icon
              name="panel-right"
              size={16}
              tintColor={token(isDrawerOpen() ? "foreground" : "muted-foreground")}
            />
          </BaseButton>
        </If>
      </View>
    </View>
  );
}

function MobileTitlebar() {
  const page = () => getMainPageId();
  const showingPage = () => page() !== null;
  const hasWorkspace = () => workspace().selectedWorkspaceKey !== null;
  const title = () => {
    if (page() === "settings") return t("settings-title");
    const key = workspace().selectedWorkspaceKey;
    if (!key) return "Morino";
    const row = (workspace().workspaces ?? []).find((entry) => entry.key === key);
    return row?.title ?? key;
  };
  const subtitle = () => {
    const snap = workspace();
    if (!snap.connected) {
      if (snap.linkPhase === "connecting" || snap.linkPhase === "reconnecting") return t("shell-reconnecting");
      return t("shell-not-connected");
    }
    const key = snap.selectedWorkspaceKey;
    const row = (snap.workspaces ?? []).find((entry) => entry.key === key);
    const parts = [row?.projectTitle, row?.hostLabel].filter((part): part is string => Boolean(part));
    if (parts.length > 0) return parts.join(" · ");
    const host = (snap.hosts ?? []).find((h) => h.connected);
    return snap.serverHostname ?? host?.hostname ?? host?.label ?? "";
  };
  const isSettings = () => page() === "settings";
  return (
    <View testID="shell-titlebar-mobile" class="flex-1 flex-row items-center gap-2 px-3 min-w-0">
      <BaseButton
        testID="mobile-workspace-trigger"
        accessibilityLabel={t("navigator-current-workspace-sessions")}
        onPress={() => void runCommand(isSettings() ? "shell.close" : "shell.sidebar")}
        class={`flex-1 flex-row items-center gap-2 min-w-0 rounded-[10px] px-1 py-1 hover:bg-foreground/6 ${MOTION_CLASS.button}`}
      >
        <If when={isSettings()} else={<StatusDot tone={phaseTone(workspace().linkPhase)} size={7} />}>
          <View class="h-9 w-9 items-center justify-center rounded-[8px]">
            <Icon name="chevron-left" size={18} tintColor={token("foreground")} />
          </View>
        </If>
        <View class="flex-col min-w-0 flex-1">
          <Text testID="mobile-titlebar-title" class="text-foreground" style={{ numberOfLines: 1, fontSize: isSettings() ? 16 : 14, lineHeight: isSettings() ? 21 : undefined, fontWeight: isSettings() ? 600 : undefined }}>
            {title()}
          </Text>
          <If when={!isSettings()}>
            <Text testID="mobile-titlebar-subtitle" class={`${TYPE.secondary} text-muted-foreground`} style={{ numberOfLines: 1 }}>
              {subtitle()}
            </Text>
          </If>
        </View>
      </BaseButton>
      <If when={!showingPage() && hasWorkspace()}>
        <BaseButton
          testID="mobile-titlebar-tools"
          accessibilityLabel={t("shell-show-inspector")}
          onPress={() => void runCommand("shell.inspector")}
          class={`h-[32px] w-[32px] items-center justify-center rounded-[9px] hover:bg-hover/80 ${MOTION_CLASS.iconButton}`}
        >
          <Icon name="panel-right" size={17} tintColor={token("muted-foreground")} />
        </BaseButton>
      </If>
    </View>
  );
}

/** Plugin-agnostic Dia titlebar with desktop and mobile-compact rows. */
export function Titlebar() {
  const leftClearance = () => {
    const area = titleBarArea();
    if (area && area.left > 0) return area.left;
    return platform.os === "macos" ? 76 : 10;
  };
  const leftZoneMinWidth = () => {
    if (!isSidebarDocked()) return 0;
    return Math.max(0, sidebarWidth() - leftClearance());
  };

  return (
    <View
      testID="shell-titlebar"
      desktop={{ windowDrag: true }}
      class="flex-row items-center min-w-0"
      style={{ height: titlebarHeight() }}
    >
      <If
        when={isCompactLayout()}
        else={<DesktopTitlebar leftClearance={leftClearance} leftZoneMinWidth={leftZoneMinWidth} />}
      >
        <MobileTitlebar />
      </If>
    </View>
  );
}
