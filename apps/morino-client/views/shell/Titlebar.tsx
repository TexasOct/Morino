import {
  ActionSheet,
  BrandLogo,
  GLASS_CLASS,
  glassLiftedShadow,
  glassShadow,
  Icon,
  LAYOUT,
  MOTION,
  MOTION_CLASS,
  RESPONSIVE,
  StatusDot,
  TYPE,
  TYPO,
  type IconName,
  type StatusTone,
} from "@morino/kit";
import { colorScheme, computed, effect, platform, reduceMotion, Scroll, signal, Text, token, View, type ViewRef } from "nsh";
import { Button as BaseButton, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { titleBar as titleBarArea } from "nsh/desktop";
import { CorePanelLeading } from "morino-client/native";
import { getAddMenuEntries, getPanelSpec } from "@/plugins/registry";
import { asIconName } from "@morino/kit";
import { ADD_MENU_POPUP_CLASS, AddMenuContent, AddMenuSheetContent } from "@/surface/views/AddMenuContent";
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
  getSidebarSearch,
  isCompactLayout,
  isDrawerOpen,
  isSettingsOpen,
  isSidebarDocked,
  isSidebarOpen,
  isSidebarSearchOpen,
  setSidebarSearchOpen,
  settingsNavState,
  sidebarWidth,
  t,
  toggleSettingsSearch,
  uiTypeStyle,
  workspace,
} from "@/state";
import { animateDisclosure } from "@/surface/motion";
import {
  computeTitlebarLeftClearance,
  getWindowMode,
  isWindowForeground,
  isWindowMaximizedOrFullscreen,
  minimizeMainWindow,
  requestCloseMainWindow,
  titlebarHeight,
  toggleMaximizeMainWindow,
  usesCustomWindowControls,
} from "@/host/window";
import { resolveHostDotColor, hostMenuPhaseLabelKey, selectedHostPhase } from "@/hosts/model";
import { workspaceHostLabel } from "@/shell/sidebar/model";
import { sidebarTooltip } from "@/shell/sidebar/SidebarControls";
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
  const hostSheetOpen = signal(false);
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
  const selectedHost = computed(() => {
    const filter = getHostFilter();
    if (!filter) return null;
    const list = hosts();
    const index = list.findIndex((h) => h.key === filter);
    if (index < 0) return null;
    const host = list[index]!;
    const extra = host as typeof host & { hostIndex?: number };
    return {
      host,
      idx: typeof extra.hostIndex === "number" ? extra.hostIndex : index,
    };
  });
  const pillContent = (
    <>
      <If
        when={selectedHost() !== null}
        else={<StatusDot tone={anyConnected() ? "done" : "error"} size={6} />}
      >
        <View
          class="flex-none rounded-full"
          style={{
            width: 6,
            height: 6,
            backgroundColor: resolveHostDotColor(
              selectedHost()?.host.color,
              selectedHost()?.idx ?? 0,
              colorScheme() === "dark",
            ),
            opacity: selectedHost()?.host.connected ? 1 : 0.45,
          }}
        />
      </If>
      <View class="flex-none">
        <Icon
          name="server"
          size={13}
          tintColor={token("icon")}
        />
      </View>
      <Text
        class={`min-w-0 shrink truncate ${TYPE.small} text-foreground`}
        style={uiTypeStyle("small", { fontWeight: 500, numberOfLines: 1, textOverflow: "ellipsis" })}
      >
        {currentLabel()}
      </Text>
      <View class="flex-none" style={{ transform: [{ rotate: "180deg" }] }}>
        <Icon name="chevron-down" size={12} tintColor={token("icon")} />
      </View>
    </>
  );
  if (isCompactLayout()) {
    return (
      <>
        <BaseButton
          testID="host-pill"
          accessibilityLabel={t("navigator-host-menu-title")}
          onPress={() => {
            if (!blocked()) hostSheetOpen.set(true);
          }}
          class={`max-w-full min-w-0 overflow-hidden flex-row items-center gap-[5px] h-[40px] px-[12px] ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
          style={{ opacity: 1, boxShadow: glassShadow() }}
        >
          {pillContent}
        </BaseButton>
        <ActionSheet
          testID="host-menu-sheet"
          open={hostSheetOpen()}
          onClose={() => hostSheetOpen.set(false)}
          title={t("navigator-host-menu-title")}
          closeLabel={t("workspace-close-tab")}
          footer={
            <BaseButton
              testID="host-manage-open"
              disabled={blocked()}
              onPress={() => {
                if (isSurfaceBlocked()) return;
                hostSheetOpen.set(false);
                void dispatch({ type: "RequestManageHosts" });
              }}
              class={`min-h-[50px] w-full flex-row items-center gap-3 rounded-[12px] px-3.5 hover:bg-foreground/6 active:bg-foreground/10 ${MOTION_CLASS.row}`}
            >
              <View class="w-[20px] h-[20px] items-center justify-center flex-none">
                <Icon name="settings-2" size={17} tintColor={token("icon")} />
              </View>
              <Text class={`flex-1 min-w-0 ${TYPE.ui} font-medium text-popover-foreground`}>
                {t("navigator-host-manage")}
              </Text>
              <Icon name="chevron-right" size={16} tintColor={token("icon")} />
            </BaseButton>
          }
        >
          <BaseButton
            testID="host-menu-all"
            selected={allSelected()}
            onPress={() => {
              if (isSurfaceBlocked()) return;
              hostSheetOpen.set(false);
              void dispatch({ type: "SetHostFilter", hostKey: null });
            }}
            class={`min-h-[54px] w-full flex-row items-center gap-3 rounded-[12px] px-3.5 py-2.5 ${MOTION_CLASS.row} ${
              allSelected()
                ? "bg-selected-row border-[0.5px] border-glass-edge"
                : "hover:bg-foreground/6 active:bg-foreground/10"
            }`}
            style={{ boxShadow: allSelected() ? glassShadow() : undefined }}
          >
            <View class="w-[20px] h-[20px] items-center justify-center flex-none">
              <Icon
                name="server"
                size={17}
                tintColor={token(allSelected() ? "icon-active" : "icon")}
              />
            </View>
            <View class="flex-1 min-w-0 flex-col gap-0.5">
              <Text
                class={`${TYPE.ui} ${allSelected() ? "font-semibold text-foreground" : "text-popover-foreground"}`}
                style={{ numberOfLines: 1 }}
              >
                {t("navigator-host-all")}
              </Text>
              <Text class={`${TYPE.secondary} text-muted-foreground`} style={{ numberOfLines: 1 }}>
                {t("navigator-host-all-summary", { count: hosts().length })}
              </Text>
            </View>
            <If when={allSelected()}>
              <Icon name="check" size={16} tintColor={token("icon-active")} />
            </If>
          </BaseButton>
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
                <BaseButton
                  testID={`host-menu-item-${host().key}`}
                  selected={isSelected()}
                  onPress={() => {
                    if (isSurfaceBlocked()) return;
                    hostSheetOpen.set(false);
                    void dispatch({ type: "SetHostFilter", hostKey: host().key });
                  }}
                  class={`min-h-[54px] w-full flex-row items-center gap-3 rounded-[12px] px-3.5 py-2.5 ${MOTION_CLASS.row} ${
                    isSelected()
                      ? "bg-selected-row border-[0.5px] border-glass-edge"
                      : "hover:bg-foreground/6 active:bg-foreground/10"
                  }`}
                  style={{ boxShadow: isSelected() ? glassShadow() : undefined }}
                >
                  <View class="w-[20px] h-[20px] items-center justify-center flex-none">
                    <View
                      class="rounded-full"
                      style={{
                        width: 8,
                        height: 8,
                        backgroundColor: resolveHostDotColor(host().color, idx(), colorScheme() === "dark"),
                        opacity: host().connected ? 1 : 0.45,
                      }}
                    />
                  </View>
                  <View class="flex-1 min-w-0 flex-col gap-0.5">
                    <Text
                      class={`${TYPE.ui} ${isSelected() ? "font-semibold text-foreground" : "text-popover-foreground"}`}
                      style={{ numberOfLines: 1 }}
                    >
                      {host().hostname || host().label}
                    </Text>
                    <Text class={`${TYPE.secondary} text-muted-foreground`} style={{ numberOfLines: 1 }}>
                      {subtitle()}
                    </Text>
                  </View>
                  <If when={isSelected()}>
                    <Icon name="check" size={16} tintColor={token("icon-active")} />
                  </If>
                </BaseButton>
              );
            }}
          </Each>
        </ActionSheet>
      </>
    );
  }
  return (
    <Menu
      open={blocked() ? false : null}
      placement="top"
      align="end"
      offset={6}
      class="max-w-full min-w-0"
      trigger={
        <View
          testID="host-pill"
          desktop={{ windowDrag: false }}
          accessibilityLabel={t("navigator-host-menu-title")}
          class={`max-w-full min-w-0 overflow-hidden flex-row items-center gap-[5px] h-[30px] px-[9px] ${GLASS_CLASS.pill} ${MOTION_CLASS.button}`}
          style={{ opacity: 1, boxShadow: glassShadow() }}
        >
          {pillContent}
        </View>
      }
      popupClass={`min-w-[236px] max-w-[300px] rounded-[12px] border border-border/70 bg-popover p-[5px] gap-[2px] shadow-lg ${MOTION_CLASS.menuPopup}`}
      popupStartingClass={MOTION_CLASS.menuStartingUp}
      popupEndingClass={MOTION_CLASS.menuEndingUp}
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
        class={`flex-row items-center gap-2.5 rounded-[7px] px-2.5 py-[6px] ${MOTION_CLASS.row} ${
          allSelected()
            ? "bg-selected-row shadow-sm"
            : "hover:bg-foreground/6 focus:bg-foreground/6"
        }`}
      >
        <View class="w-[16px] h-[16px] items-center justify-center flex-none">
          <Icon
            name="server"
            size={14}
            tintColor={token(allSelected() ? "icon-active" : "icon")}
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
              class={`flex-row items-center gap-2.5 rounded-[7px] px-2.5 py-[6px] ${MOTION_CLASS.row} ${
                isSelected()
                  ? "bg-selected-row shadow-sm"
                  : "hover:bg-foreground/6 focus:bg-foreground/6"
              }`}
            >
              <View class="w-[16px] h-[16px] items-center justify-center flex-none">
                <View
                  class="rounded-full"
                  style={{
                    width: 7,
                    height: 7,
                    backgroundColor: resolveHostDotColor(host().color, idx(), colorScheme() === "dark"),
                    opacity: host().connected ? 1 : 0.45,
                  }}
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
      <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
      <MenuItem
        testID="host-manage-open"
        disabled={blocked()}
        onSelect={() => {
          if (!isSurfaceBlocked()) void dispatch({ type: "RequestManageHosts" });
        }}
        class={`flex-row items-center gap-2.5 rounded-[7px] px-2.5 py-[6px] ${MOTION_CLASS.row} hover:bg-foreground/8 focus:bg-foreground/8`}
      >
        <View class="w-[16px] h-[16px] items-center justify-center flex-none">
          <Icon name="settings-2" size={14} tintColor={token("icon")} />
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
  const toggleHovered = signal<"sidebar" | "search" | "drawer" | null>(null);

  const addMenuItems = computed(() => getMergedAddMenuEntries(getAddMenuEntries()));
  let rowRef: ViewRef | null = null;
  let prevClearance: number | null = null;
  effect(() => {
    const next = props.leftClearance();
    if (prevClearance !== null && prevClearance !== next && !reduceMotion()) {
      rowRef?.animateLayout({ type: "easeOut", duration: MOTION.fastMs });
    }
    prevClearance = next;
  });

  return (
    <View
      ref={(node) => { rowRef = node; }}
      class="flex-1 flex-row items-center min-w-0"
      style={{
        paddingLeft: props.leftClearance(),
        paddingRight: usesCustomWindowControls() ? 8 : LAYOUT.canvasInset,
      }}
    >
      <View
        class={`flex-row items-center gap-2 flex-none ${
          isSidebarDocked() ? "justify-between pr-[10px]" : "pr-2"
        }`}
        style={isSidebarDocked() ? { width: props.leftZoneMinWidth() } : { minWidth: 0 }}
      >
        <View
          testID="titlebar-brand-logo"
          desktop={{ windowDrag: true }}
          class="flex-none items-center justify-center pr-0.5"
        >
          <BrandLogo size={24} />
        </View>

        <View class="flex-row items-center gap-0.5 flex-none">
          <If when={isSidebarOpen()}>
            <BaseButton
              testID="toggle-sidebar-search"
              desktop={{ windowDrag: false }}
              selected={settings() ? settingsNavState().searchOpen : isSidebarSearchOpen() || getSidebarSearch().length > 0}
              accessibilityLabel={settings() ? t("settings-title") : t("navigator-search-placeholder")}
              tooltip={sidebarTooltip(() => t("navigator-search-placeholder"))}
              onPress={() => {
                animateDisclosure();
                if (settings()) {
                  toggleSettingsSearch();
                  return;
                }
                if (isSidebarSearchOpen() || getSidebarSearch().length > 0) {
                  setSidebarSearchOpen(false);
                  if (getSidebarSearch().length > 0) {
                    void dispatch({ type: "SetSidebarSearch", query: "" });
                  }
                } else {
                  setSidebarSearchOpen(true);
                }
              }}
              onMouseEnter={() => toggleHovered.set("search")}
              onMouseLeave={() => toggleHovered.set(null)}
              class={`items-center justify-center ${MOTION_CLASS.iconButton} ${
                (settings() ? settingsNavState().searchOpen : isSidebarSearchOpen() || getSidebarSearch().length > 0)
                  ? "rounded-full bg-glass-fill-hover"
                  : GLASS_CLASS.iconQuiet
              } focus-visible:outline-2 focus-visible:outline-ring`}
              style={{
                width: LAYOUT.titlebarAction,
                height: LAYOUT.titlebarAction,
              }}
            >
              <Icon
                name="search"
                size={14}
                tintColor={token(
                  (settings() ? settingsNavState().searchOpen : isSidebarSearchOpen() || getSidebarSearch().length > 0)
                    || toggleHovered() === "search"
                    ? "icon-active"
                    : "icon",
                )}
              />
            </BaseButton>
          </If>

          <BaseButton
            testID="toggle-sidebar"
            desktop={{ windowDrag: false }}
            selected={isSidebarOpen()}
            accessibilityLabel={t(isSidebarOpen() ? "shell-hide-sidebar" : "shell.showSidebar")}
            tooltip={sidebarTooltip(() => t(isSidebarOpen() ? "shell-hide-sidebar" : "shell.showSidebar"))}
            onPress={() => void runCommand("shell.sidebar")}
            onMouseEnter={() => toggleHovered.set("sidebar")}
            onMouseLeave={() => toggleHovered.set(null)}
            class={`items-center justify-center ${MOTION_CLASS.iconButton} ${GLASS_CLASS.iconQuiet} focus-visible:outline-2 focus-visible:outline-ring`}
            style={{
              width: LAYOUT.titlebarAction,
              height: LAYOUT.titlebarAction,
            }}
          >
            <Icon
              name="panel-left"
              size={15}
              tintColor={token(toggleHovered() === "sidebar" ? "icon-active" : "icon")}
            />
          </BaseButton>

          <If when={settings() && !isSidebarOpen()}>
            <View class="flex-row items-center gap-1">
              <BaseButton
                testID="titlebar-settings-back"
                desktop={{ windowDrag: false }}
                onPress={() => void runCommand("shell.close")}
                class="flex-row items-center gap-1 h-6 rounded-full px-2.5 hover:bg-foreground/6"
              >
                <Icon name="chevron-left" size={12} tintColor={token("icon")} />
                <Text class={`${TYPE.secondary} text-muted-foreground`} style={{ lineHeight: 16 }}>
                  {t("shell-back")}
                </Text>
              </BaseButton>
              <Text
                class={`${TYPE.secondary} font-[550] text-muted-foreground px-1`}
                style={{ lineHeight: 18.7 }}
              >
                {t("settings-title")}
              </Text>
            </View>
          </If>
        </View>
      </View>

      <View class="flex-1 flex-row items-center min-w-0 h-full">
        <If when={!showingPage() && hasWorkspace()}>
          <TopTabStrip />
        </If>
        <If when={settings()}>
          <View
            testID="titlebar-settings-breadcrumb"
            desktop={{ windowDrag: true }}
            class="flex-row items-center gap-1.5 pl-0.5 min-w-0"
          >
            <Text
              class={`${TYPE.secondary} text-muted-foreground`}
              style={uiTypeStyle("secondary", { fontWeight: 500 })}
            >
              {t("settings-title")}
            </Text>
            <If when={settingsNavState().activeTitle.length > 0}>
              <Text class={`${TYPE.secondary} text-muted-foreground/45`}>/</Text>
              <Text
                class={`${TYPE.secondary} text-foreground truncate`}
                style={uiTypeStyle("secondary", { fontWeight: 560, numberOfLines: 1 })}
              >
                {settingsNavState().activeTitle}
              </Text>
            </If>
          </View>
        </If>
      </View>

      <View class="flex-row items-center gap-2 pl-2 flex-none">
        <If when={settings()}>
          <BaseButton
            testID="titlebar-settings-shortcut-hint"
            desktop={{ windowDrag: false }}
            accessibilityLabel={t("shell-back")}
            onPress={() => void runCommand("shell.close")}
            class={`h-[26px] flex-row items-center rounded-full px-2 hover:bg-hover/70 ${MOTION_CLASS.button}`}
          >
            <Text
              class={`${TYPE.caption} text-muted-foreground/80`}
              style={uiTypeStyle("caption")}
            >
              {`${platform.os === "macos" ? "⌘," : "Ctrl+,"} ${t("shell-back")}`}
            </Text>
          </BaseButton>
        </If>
        <If when={showingPage() && !settings()}>
          <BaseButton
            testID="titlebar-page-back"
            desktop={{ windowDrag: false }}
            accessibilityLabel={t("shell-back")}
            onPress={() => void runCommand("shell.close")}
            class={`h-[28px] w-[28px] items-center justify-center rounded-full hover:bg-hover/80 ${MOTION_CLASS.iconButton}`}
          >
            <Icon name="chevron-left" size={15} tintColor={token("icon")} />
          </BaseButton>
        </If>
        <If when={!showingPage() && hasWorkspace()}>
          <Menu
            placement="bottom"
            align="end"
            offset={6}
            trigger={
              <View
                testID="add-tab-trigger"
                desktop={{ windowDrag: false }}
                class={`h-[30px] flex-row items-center gap-1.5 px-[12px] ${GLASS_CLASS.pill} active:opacity-80 ${MOTION_CLASS.button}`}
                style={{ boxShadow: glassShadow() }}
              >
                <Icon name="plus" size={13} tintColor={token("icon")} />
                <Text class={`${TYPE.secondary} font-medium text-foreground`} style={{ lineHeight: 16 }}>
                  {t("workspace-add-title")}
                </Text>
              </View>
            }
            popupClass={ADD_MENU_POPUP_CLASS}
            popupStartingClass={MOTION_CLASS.menuStartingDown}
            popupEndingClass={MOTION_CLASS.menuEndingDown}
          >
            <AddMenuContent
              entries={addMenuItems}
              placement="appendToStage"
              testIdPrefix="add-tab"
            />
          </Menu>
        </If>

        <If when={!showingPage()}>
          <BaseButton
            testID="toggle-drawer"
            desktop={{ windowDrag: false }}
            selected={isDrawerOpen()}
            accessibilityLabel={t(isDrawerOpen() ? "shell-hide-inspector" : "shell-show-inspector")}
            tooltip={sidebarTooltip(() => t(isDrawerOpen() ? "shell-hide-inspector" : "shell-show-inspector"))}
            onPress={() => void runCommand("shell.inspector")}
            onMouseEnter={() => toggleHovered.set("drawer")}
            onMouseLeave={() => toggleHovered.set(null)}
            class={`items-center justify-center ${MOTION_CLASS.iconButton} ${GLASS_CLASS.iconQuiet} focus-visible:outline-2 focus-visible:outline-ring`}
            style={{
              width: LAYOUT.titlebarAction,
              height: LAYOUT.titlebarAction,
            }}
          >
            <Icon
              name={isDrawerOpen() ? "panel-right-fill" : "panel-right"}
              size={16}
              tintColor={token(toggleHovered() === "drawer" ? "icon-active" : "icon")}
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
  const tabSheetOpen = signal(false);
  const addSheetOpen = signal(false);
  const addSheetFromTabs = signal(false);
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
    const parts = [row?.projectTitle, row ? workspaceHostLabel(snap, row) : ""].filter((part): part is string => Boolean(part));
    if (parts.length > 0) return parts.join(" · ");
    const host = (snap.hosts ?? []).find((h) => h.connected);
    return snap.serverHostname ?? host?.hostname ?? host?.label ?? "";
  };
  const isSettings = () => page() === "settings";
  const openTabs = computed(() => getOpenPanels());
  const addMenuEntries = computed(() => getMergedAddMenuEntries(getAddMenuEntries()));
  const currentActiveId = () => activePanel()?.id ?? null;
  const tabIconName = (kind: string, fallback?: string): IconName => {
    const spec = getPanelSpec(kind);
    return asIconName(fallback || spec?.icon || "stack");
  };
  return (
    <View
      testID="shell-titlebar-mobile"
      class={`flex-1 flex-row items-center gap-1 min-w-0 ${usesCustomWindowControls() ? "pl-4 pr-1" : "pl-4 pr-2"}`}
    >
      <BaseButton
        testID="mobile-workspace-trigger"
        accessibilityLabel={t("navigator-current-workspace-sessions")}
        onPress={() => void runCommand(isSettings() ? "shell.close" : "shell.sidebar")}
        class={`flex-1 flex-row items-center gap-2 min-w-0 min-h-[44px] rounded-[12px] ${usesCustomWindowControls() ? "px-2" : "pl-0 pr-2"} py-1 hover:bg-glass-fill-hover ${MOTION_CLASS.button}`}
      >
        <If
          when={isSettings()}
          else={
            <If
              when={hasWorkspace()}
              else={<BrandLogo size={RESPONSIVE.mobileBrandHeaderLogo} />}
            >
              <StatusDot tone={phaseTone(workspace().linkPhase)} size={7} />
            </If>
          }
        >
          <View class="h-8 w-8 items-center justify-center rounded-full">
            <Icon name="chevron-left" size={18} tintColor={token("icon-active")} />
          </View>
        </If>
        <View class="flex-col min-w-0 flex-1">
          <Text
            testID="mobile-titlebar-title"
            class="text-foreground"
            style={{
              numberOfLines: 1,
              fontSize: TYPO.mobileBarTitle.size,
              lineHeight: TYPO.mobileBarTitle.lineHeight,
              fontWeight: 600,
            }}
          >
            {title()}
          </Text>
          <If when={!isSettings() && subtitle().length > 0}>
            <Text
              testID="mobile-titlebar-subtitle"
              class={`${TYPE.mobileMeta} text-muted-foreground`}
              style={{ numberOfLines: 1 }}
            >
              {subtitle()}
            </Text>
          </If>
        </View>
      </BaseButton>
      <If when={!showingPage() && !hasWorkspace()}>
        <View class="flex-row items-center flex-none">
          <BaseButton
            testID="mobile-titlebar-hosts"
            accessibilityLabel={t("navigator-host-manage")}
            onPress={() => void dispatch({ type: "RequestManageHosts" })}
            class={`h-[44px] w-[44px] items-center justify-center rounded-full hover:bg-glass-fill-hover ${MOTION_CLASS.iconButton}`}
          >
            <Icon name="server" size={19} tintColor={token("icon")} />
          </BaseButton>
        </View>
      </If>
      <If when={!showingPage() && hasWorkspace()}>
        <View class="flex-row items-center flex-none">
          <BaseButton
            testID="mobile-tab-count-trigger"
            accessibilityLabel={t("navigator-current-workspace-sessions")}
            onPress={() => {
              if (!isSurfaceBlocked()) tabSheetOpen.set(true);
            }}
            class={`h-[44px] w-[44px] items-center justify-center rounded-full hover:bg-glass-fill-hover ${MOTION_CLASS.iconButton}`}
          >
            <View class="min-w-[17px] h-[17px] px-1 items-center justify-center rounded-[4.5px] border-[1.5px] border-muted-foreground">
              <Text
                class="text-[11.5px] leading-[13px] font-semibold text-foreground"
                style={{ fontVariant: ["tabular-nums"] }}
              >
                {String(openTabs().length)}
              </Text>
            </View>
          </BaseButton>
          <ActionSheet
            testID="mobile-tabs-sheet"
            open={tabSheetOpen()}
            onClose={() => tabSheetOpen.set(false)}
            title={t("navigator-current-workspace-sessions")}
            closeLabel={t("workspace-close-tab")}
            footer={
              <BaseButton
                testID="mobile-tabs-sheet-new-tab"
                disabled={isSurfaceBlocked()}
                onPress={() => {
                  if (isSurfaceBlocked()) return;
                  tabSheetOpen.set(false);
                  addSheetFromTabs.set(true);
                  addSheetOpen.set(true);
                }}
                class={`min-h-[50px] w-full flex-row items-center gap-3 rounded-[12px] px-3.5 hover:bg-foreground/6 active:bg-foreground/10 ${MOTION_CLASS.row}`}
              >
                <View class="w-[20px] h-[20px] items-center justify-center flex-none">
                  <Icon name="plus" size={17} tintColor={token("icon")} />
                </View>
                <Text class={`flex-1 min-w-0 ${TYPE.ui} font-medium text-popover-foreground`}>
                  {t("workspace-new-pane")}
                </Text>
                <Icon name="chevron-right" size={16} tintColor={token("icon")} />
              </BaseButton>
            }
          >
            <If
              when={openTabs().length > 0}
              else={
                <View class="px-3 py-8 items-center">
                  <Text class={`${TYPE.secondary} text-muted-foreground`}>
                    {t("shell-no-sessions-detail")}
                  </Text>
                </View>
              }
            >
              <Each of={openTabs()} key={(tab) => tab.id}>
                {(tab) => {
                  const selected = () => currentActiveId() === tab().id;
                  const statusTone = (): StatusTone =>
                    tab().status === "error" ? "error" : tab().status === "done" ? "done" : "running";
                  return (
                    <View
                      class={`flex-row items-center gap-1 min-h-[54px] rounded-[12px] pl-3.5 pr-2 ${
                        selected() ? "border-[0.5px] border-glass-edge bg-selected-row" : "hover:bg-glass-fill"
                      }`}
                      style={{ boxShadow: selected() ? glassLiftedShadow() : undefined }}
                    >
                      <BaseButton
                        testID={`mobile-tab-item-${tab().id}`}
                        onPress={() => {
                          tabSheetOpen.set(false);
                          void dispatch({ type: "FocusPanel", resource: tab().id });
                        }}
                        class="flex-1 min-w-0 flex-row items-center gap-2.5 py-2.5 pr-1"
                      >
                        <If
                          when={tab().nativeChrome}
                          else={
                            <View class="flex-row items-center gap-1.5 flex-none">
                              <Icon
                                name={tabIconName(tab().kind, tab().icon ?? undefined)}
                                size={17}
                                tintColor={token(selected() ? "icon-active" : "icon")}
                              />
                              <If when={tab().status !== "idle"}>
                                <StatusDot tone={statusTone()} size={7} />
                              </If>
                            </View>
                          }
                        >
                          <View
                            class={`flex-row items-center flex-none ${
                              selected() ? "text-icon-active" : "text-icon"
                            }`}
                          >
                            <CorePanelLeading panelId={tab().id} />
                          </View>
                        </If>
                        <Text
                          class={`flex-1 min-w-0 truncate ${TYPE.ui} ${selected() ? "font-semibold text-foreground" : "text-popover-foreground"}`}
                          style={{ numberOfLines: 1 }}
                        >
                          {tab().title}
                        </Text>
                      </BaseButton>
                      <BaseButton
                        testID={`mobile-tab-close-${tab().id}`}
                        accessibilityLabel={t("workspace-close-tab")}
                        onPress={() => {
                          const closingLast = openTabs().length <= 1;
                          void dispatch({ type: "ClosePanel", resource: tab().id });
                          if (closingLast) tabSheetOpen.set(false);
                        }}
                        class={`h-10 w-10 items-center justify-center rounded-full hover:bg-glass-fill-hover flex-none ${MOTION_CLASS.iconButton}`}
                      >
                        <Icon name="close" size={16} tintColor={token("icon")} />
                      </BaseButton>
                    </View>
                  );
                }}
              </Each>
            </If>
          </ActionSheet>
          <BaseButton
            testID="mobile-add-tab-trigger"
            accessibilityLabel={t("workspace-new-pane")}
            onPress={() => {
              if (!isSurfaceBlocked()) {
                addSheetFromTabs.set(false);
                addSheetOpen.set(true);
              }
            }}
            class={`h-[44px] w-[44px] items-center justify-center rounded-full hover:bg-glass-fill-hover ${MOTION_CLASS.iconButton}`}
          >
            <Icon name="plus" size={20} tintColor={token("icon")} />
          </BaseButton>
          <ActionSheet
            testID="mobile-add-sheet"
            open={addSheetOpen()}
            showBack={addSheetFromTabs()}
            backLabel={t("navigator-host-back")}
            onBack={() => {
              addSheetOpen.set(false);
              addSheetFromTabs.set(false);
              tabSheetOpen.set(true);
            }}
            onClose={() => {
              addSheetOpen.set(false);
              addSheetFromTabs.set(false);
            }}
            title={t("workspace-new-pane")}
            closeLabel={t("workspace-close-tab")}
          >
            <AddMenuSheetContent
              entries={addMenuEntries}
              placement="newStage"
              testIdPrefix="mobile-add"
              onSelect={() => {
                addSheetOpen.set(false);
                addSheetFromTabs.set(false);
              }}
            />
          </ActionSheet>
          <BaseButton
            testID="mobile-titlebar-tools"
            accessibilityLabel={t("shell-show-inspector")}
            onPress={() => void runCommand("shell.inspector")}
            class={`h-[44px] w-[44px] items-center justify-center rounded-full hover:bg-glass-fill-hover ${MOTION_CLASS.iconButton}`}
          >
            <Icon
              name={isDrawerOpen() ? "panel-right-fill" : "panel-right"}
              size={20}
              tintColor={token("icon")}
            />
          </BaseButton>
        </View>
      </If>
    </View>
  );
}

type WindowControlId = "minimize" | "maximize" | "close";

function WindowControls() {
  const hovered = signal<WindowControlId | null>(null);
  const isWindows = platform.os === "windows";
  const maximized = () => isWindowMaximizedOrFullscreen();
  const foreground = () => isWindowForeground();
  const iconTint = (id: WindowControlId) => {
    if (id === "close" && hovered() === "close") return token("destructive-foreground");
    return token(hovered() === id || foreground() ? "icon-active" : "icon");
  };
  const iconSize = isWindows ? 14 : 13;
  const standardButtonClass = isWindows
    ? "w-[46px] h-full items-center justify-center rounded-none hover:bg-glass-fill-hover active:bg-foreground/15 transition-colors duration-[130ms] ease-out motion-reduce:transition-none"
    : `w-[28px] h-[28px] items-center justify-center rounded-full bg-glass-fill hover:bg-glass-fill-hover ${MOTION_CLASS.iconButton}`;
  const closeButtonClass = isWindows
    ? "w-[46px] h-full items-center justify-center rounded-none hover:bg-destructive active:bg-destructive/90 transition-colors duration-[130ms] ease-out motion-reduce:transition-none"
    : `w-[28px] h-[28px] items-center justify-center rounded-full bg-glass-fill hover:bg-destructive active:bg-destructive/90 ${MOTION_CLASS.iconButton}`;

  return (
    <View
      testID="window-controls"
      desktop={{ windowDrag: false }}
      class={isWindows
        ? "flex-row items-center flex-none h-full"
        : "flex-row items-center gap-1.5 flex-none h-full"}
      style={isWindows ? undefined : { paddingRight: LAYOUT.canvasInset }}
    >
      <View class="w-px h-4 bg-border/60 flex-none mr-1" />
      <BaseButton
        testID="window-control-minimize"
        desktop={{ windowDrag: false }}
        accessibilityLabel={t("window-control-minimize")}
        tooltip={sidebarTooltip(() => t("window-control-minimize"))}
        onPress={() => minimizeMainWindow()}
        onMouseEnter={() => hovered.set("minimize")}
        onMouseLeave={() => { if (hovered() === "minimize") hovered.set(null); }}
        class={standardButtonClass}
      >
        <Icon name="window-minimize" size={iconSize} tintColor={iconTint("minimize")} />
      </BaseButton>
      <BaseButton
        testID="window-control-maximize"
        desktop={{ windowDrag: false }}
        accessibilityLabel={t(maximized() ? "window-control-restore" : "window-control-maximize")}
        tooltip={sidebarTooltip(() => t(maximized() ? "window-control-restore" : "window-control-maximize"))}
        onPress={() => toggleMaximizeMainWindow()}
        onMouseEnter={() => hovered.set("maximize")}
        onMouseLeave={() => { if (hovered() === "maximize") hovered.set(null); }}
        class={standardButtonClass}
      >
        <Icon
          name={maximized() ? "window-restore" : "window-maximize"}
          size={iconSize}
          tintColor={iconTint("maximize")}
        />
      </BaseButton>
      <BaseButton
        testID="window-control-close"
        desktop={{ windowDrag: false }}
        accessibilityLabel={t("window-control-close")}
        tooltip={sidebarTooltip(() => t("window-control-close"))}
        onPress={() => requestCloseMainWindow()}
        onMouseEnter={() => hovered.set("close")}
        onMouseLeave={() => { if (hovered() === "close") hovered.set(null); }}
        class={closeButtonClass}
      >
        <Icon name="window-close" size={iconSize} tintColor={iconTint("close")} />
      </BaseButton>
    </View>
  );
}

/** Plugin-agnostic Dia titlebar with desktop and mobile-compact rows. */
export function Titlebar() {
  const leftClearance = () => {
    const area = titleBarArea();
    return computeTitlebarLeftClearance(
      platform.os,
      getWindowMode(),
      area?.left ?? 0,
      LAYOUT.canvasInset,
    );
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
      <If when={usesCustomWindowControls()}>
        <WindowControls />
      </If>
    </View>
  );
}
