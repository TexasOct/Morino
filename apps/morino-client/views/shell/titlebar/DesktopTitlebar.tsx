import {
  BrandLogo,
  GLASS_CLASS,
  glassOverlayStyle,
  glassPopupMacos,
  glassShadow,
  Icon,
  LAYOUT,
  MOTION,
  MOTION_CLASS,
  TYPE,
} from "@morino/kit";
import { computed, effect, platform, reduceMotion, signal, Text, token, View, type ViewRef } from "nsh";
import { Button as BaseButton, Menu } from "nsh/base";
import { dispatch } from "@/host/actions";
import { runCommand } from "@/host/commands";
import { usesCustomWindowControls } from "@/host/window";
import { getAddMenuEntries } from "@/plugins/registry";
import { sidebarTooltip } from "@/shell/sidebar/SidebarControls";
import { TopTabStrip } from "@/shell/TopTabStrip";
import {
  getSidebarSearch,
  isDrawerOpen,
  isSidebarDocked,
  isSidebarOpen,
  isSidebarSearchOpen,
  setSidebarSearchOpen,
  settingsNavState,
  t,
  toggleSettingsSearch,
  uiTypeStyle,
  workspace,
} from "@/state";
import { animateDisclosure } from "@/surface/motion";
import { getMainPageId, getMergedAddMenuEntries, getOpenPanels } from "@/surface/store";
import { ADD_MENU_POPUP_CLASS, AddMenuContent } from "@/surface/views/AddMenuContent";

export function DesktopTitlebar(props: { leftClearance: () => number; leftZoneMinWidth: () => number }) {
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
          class={`flex-none items-center justify-center transition-colors duration-[130ms] ease-out motion-reduce:transition-none ${GLASS_CLASS.iconQuiet}`}
          style={{
            width: LAYOUT.titlebarAction,
            height: LAYOUT.titlebarAction,
          }}
        >
          <BrandLogo size={21} tone="chrome" />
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
            accessibilityLabel={t(isSidebarOpen() ? "shell-hide-sidebar" : "shell-show-sidebar")}
            tooltip={sidebarTooltip(() => t(isSidebarOpen() ? "shell-hide-sidebar" : "shell-show-sidebar"))}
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
            class="flex-row items-center gap-2 pl-1 min-w-0"
          >
            <Text
              testID="titlebar-settings-breadcrumb-group"
              class={`${TYPE.breadcrumb} text-muted-foreground`}
              style={uiTypeStyle("breadcrumb", { fontWeight: 500 })}
            >
              {settingsNavState().activeGroup || t("settings-title")}
            </Text>
            <If when={settingsNavState().activeTitle.length > 0}>
              <Text
                class={`${TYPE.breadcrumb} text-muted-foreground/45`}
                style={uiTypeStyle("breadcrumb", { fontWeight: 400 })}
              >
                /
              </Text>
              <Text
                testID="titlebar-settings-breadcrumb-active"
                class={`${TYPE.breadcrumb} text-foreground truncate`}
                style={uiTypeStyle("breadcrumb", { fontWeight: 600, numberOfLines: 1 })}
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
            popupStyle={glassOverlayStyle("menu")}
            popupMacos={glassPopupMacos()}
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
