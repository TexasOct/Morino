import {
  ActionSheet,
  asIconName,
  BrandLogo,
  createSheetTransition,
  glassLiftedShadow,
  Icon,
  MOTION_CLASS,
  RESPONSIVE,
  StatusDot,
  TYPE,
  TYPO,
  type IconName,
  type StatusTone,
} from "@morino/kit";
import { CorePanelLeading } from "morino-client/native";
import { computed, signal, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { dispatch } from "@/host/actions";
import { runCommand } from "@/host/commands";
import { usesCustomWindowControls } from "@/host/window";
import { getAddMenuEntries, getPanelSpec } from "@/plugins/registry";
import { workspaceHostLabel, workspaceMetadata } from "@/shell/sidebar/model";
import { getHostFilter, isDrawerOpen, isSidebarOpen, t, workspace } from "@/state";
import { isSurfaceBlocked } from "@/surface/guards/gates";
import { resolvePanelHostState } from "@/surface/connectionPillModel";
import {
  activePanel,
  getActiveWorkspaceKey,
  getMainPageId,
  getMergedAddMenuEntries,
  getOpenPanels,
} from "@/surface/store";
import { AddMenuSheetContent } from "@/surface/views/AddMenuContent";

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

export function MobileTitlebar() {
  const page = () => getMainPageId();
  const showingPage = () => page() !== null;
  const hasWorkspace = () =>
    workspace().selectedWorkspaceKey !== null ||
    getOpenPanels().length > 0 ||
    getActiveWorkspaceKey() !== null;
  const tabSheetOpen = signal(false);
  const addSheetOpen = signal(false);
  const addSheetFromTabs = signal(false);
  const tabSheet = createSheetTransition(tabSheetOpen);
  const addSheet = createSheetTransition(addSheetOpen);
  const activeWsRow = () => {
    const snap = workspace();
    const key = snap.selectedWorkspaceKey ?? getActiveWorkspaceKey();
    return key ? (snap.workspaces ?? []).find((entry) => entry.key === key) ?? null : null;
  };
  const currentPanel = () => activePanel();
  const title = () => {
    if (page() === "settings") return t("settings-title");
    if (!hasWorkspace()) return "Morino";
    const panel = currentPanel();
    if (panel?.title) return panel.title;
    const key = workspace().selectedWorkspaceKey ?? getActiveWorkspaceKey();
    if (!key) return "Morino";
    return activeWsRow()?.title ?? key;
  };
  const subtitle = () => {
    const snap = workspace();
    const row = activeWsRow();
    if (row) {
      const meta = workspaceMetadata(row);
      const hostLabel = workspaceHostLabel(snap, row);
      const multiHost = (snap.hosts ?? []).length > 1;
      const parts = currentPanel()
        ? [row.projectTitle, row.title, meta.branch, multiHost ? hostLabel : ""]
        : [row.projectTitle, meta.branch, hostLabel];
      return parts.filter((part): part is string => Boolean(part)).join(" · ");
    }
    const host = (snap.hosts ?? []).find((h) => h.connected) ?? (snap.hosts ?? [])[0];
    return snap.serverHostname ?? host?.hostname ?? host?.label ?? "";
  };
  const dotTone = (): StatusTone => {
    const phase = titlebarPhase();
    if (phase !== "connected") return phaseTone(phase);
    const status = currentPanel()?.status;
    if (status === "error") return "error";
    if (status === "running") return "running";
    return "done";
  };
  const isSettings = () => page() === "settings";
  const titlebarPhase = () =>
    resolvePanelHostState(
      { kind: "empty-canvas" },
      workspace(),
      getActiveWorkspaceKey(),
      getHostFilter(),
    ).phase ?? "connected";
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
      class={`flex-1 flex-row items-center gap-0.5 min-w-0 ${usesCustomWindowControls() ? "pl-1.5 pr-1" : "pl-1.5 pr-1.5"}`}
    >
      <If
        when={isSettings()}
        else={
          <BaseButton
            testID="mobile-sidebar-trigger"
            selected={isSidebarOpen()}
            accessibilityLabel={t(isSidebarOpen() ? "shell-hide-sidebar" : "shell-show-sidebar")}
            onPress={() => void runCommand("shell.sidebar")}
            class={`h-[44px] w-[44px] items-center justify-center rounded-full hover:bg-glass-fill-hover flex-none ${MOTION_CLASS.iconButton}`}
          >
            <Icon
              name={isSidebarOpen() ? "panel-left-fill" : "panel-left"}
              size={20}
              tintColor={token("icon")}
            />
          </BaseButton>
        }
      >
        <BaseButton
          testID="mobile-settings-back"
          accessibilityLabel={t("shell-back")}
          onPress={() => void runCommand("shell.close")}
          class={`h-[44px] w-[44px] items-center justify-center rounded-full hover:bg-glass-fill-hover flex-none ${MOTION_CLASS.iconButton}`}
        >
          <Icon name="chevron-left" size={20} tintColor={token("icon-active")} />
        </BaseButton>
      </If>
      <View class="flex-1 flex-row items-center gap-2 min-w-0 pr-1">
        <If when={!isSettings() && !hasWorkspace()}>
          <BrandLogo size={RESPONSIVE.mobileBrandHeaderLogo} />
        </If>
        <View class="flex-col min-w-0 flex-1 gap-[1px]">
          <Text
            testID="mobile-titlebar-title"
            class="text-foreground"
            style={{
              numberOfLines: 1,
              fontSize: isSettings() || !hasWorkspace() ? TYPO.mobileBarTitle.size : 16,
              lineHeight: isSettings() || !hasWorkspace() ? TYPO.mobileBarTitle.lineHeight : 20,
              fontWeight: 600,
            }}
          >
            {title()}
          </Text>
          <If when={!isSettings() && subtitle().length > 0}>
            <If
              when={hasWorkspace()}
              else={
                <Text
                  testID="mobile-titlebar-subtitle"
                  class={`${TYPE.mobileMeta} text-muted-foreground`}
                  style={{ numberOfLines: 1 }}
                >
                  {subtitle()}
                </Text>
              }
            >
              <View class="flex-row items-center gap-1.5 min-w-0">
                <StatusDot tone={dotTone()} size={6} />
                <Text
                  testID="mobile-titlebar-subtitle"
                  class="min-w-0 shrink truncate text-[12.5px] leading-[16px] text-muted-foreground"
                  style={{ numberOfLines: 1 }}
                >
                  {subtitle()}
                </Text>
              </View>
            </If>
          </If>
        </View>
      </View>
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
            onClose={tabSheet.close}
            onDismissed={tabSheet.onDismissed}
            title={t("navigator-current-workspace-sessions")}
            closeLabel={t("workspace-close-tab")}
            footer={
              <BaseButton
                testID="mobile-tabs-sheet-new-tab"
                disabled={isSurfaceBlocked()}
                onPress={() => {
                  if (isSurfaceBlocked()) return;
                  tabSheet.closeThen(() => {
                    addSheetFromTabs.set(true);
                    addSheetOpen.set(true);
                  });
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
                          tabSheet.close();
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
                          if (closingLast) {
                            tabSheet.closeThen(() => {
                              void dispatch({ type: "ClosePanel", resource: tab().id });
                            });
                          } else {
                            void dispatch({ type: "ClosePanel", resource: tab().id });
                          }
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
              addSheet.closeThen(() => {
                addSheetFromTabs.set(false);
                tabSheetOpen.set(true);
              });
            }}
            onClose={() => {
              addSheet.close();
              addSheetFromTabs.set(false);
            }}
            onDismissed={addSheet.onDismissed}
            title={t("workspace-new-pane")}
            closeLabel={t("workspace-close-tab")}
          >
            <AddMenuSheetContent
              entries={addMenuEntries}
              placement="newStage"
              testIdPrefix="mobile-add"
              onSelect={() => {
                addSheet.close();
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
