import { asIconName, BrandLogo, Card, glassLiftedShadow, glassOverlayStyle, glassPopupMacos, Icon, LAYOUT, menuPopupClass, MOTION_CLASS, Spinner, StatusDot, TYPE, type StatusTone } from "@morino/kit";
import { computed, platform, signal, Text, token, type PressEvent, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import {
  activeWorkspace,
  getDrawerGeometry,
  getHostFilter,
  getProjectOrder,
  t,
  isCompactLayout,
  isSinglePaneLayout,
  isDrawerClosing,
  isDrawerMounted,
  isDrawerOpen,
  isDrawerOverlay,
  isHostConnected,
  isSidebarDocked,
  workspace,
} from "@/state";
import { dispatch } from "@/host/actions";
import { openProjectActionDialog } from "@/state/dialogs";
import { CorePrimaryEmpty } from "morino-client/native";
import { ContextMenu, MenuItem, MenuSeparator } from "nsh/base";
import { CloseDialog } from "@/surface/close/CloseDialog";
import { type TilingNode, clampSplitRatio, collectLeaves, countSplits, findLeaf, projectSplit } from "@/surface/model";
import { PaneCard } from "@/surface/views/PaneCard";
import { RetainedLayer } from "@/surface/views/RetainedLayer";
import { OverlayDrawerLayer, RightDrawer } from "@/surface/views/RightDrawer";
import { getFocusedLeafId, getMainPageId, getOpenPanels, getTilingRoot, getVisibleRoot, leafMinSize, setFrameLaneSize } from "@/surface/store";
import { bindLaneNode } from "@/surface/drag/geometry";
import { getPanelContribution, getPanelSpec, hasPluginEmptyRenderer, renderPluginEmpty } from "@/plugins/registry";
import { getHostContext } from "@/host/context";
import { DragGhostLayer, DropPreviewLayer } from "@/surface/drag/DragLayer";
import { MainPage } from "@/surface/views/MainPage";
import { getActivePreview } from "@/surface/drag/coordinator";
import { isSurfaceBlocked } from "@/surface/guards/gates";
import { ConnectionRefreshPill } from "@/surface/views/ConnectionRefreshPill";

function TilingTreeView(props: { node: () => TilingNode; index?: number }) {
  const leafNodes = computed(() => {
    const n = props.node();
    return n.type === "leaf" ? [n] : [];
  });
  const splitNodes = computed(() => {
    const n = props.node();
    return n.type === "split" ? [n] : [];
  });

  return (
    <View class="flex-1 min-w-0 min-h-0">
      <Each of={leafNodes()} key={(n) => `leaf:${n.id}`}>
        {(n) => <PaneCard leafId={n().id} />}
      </Each>
      <Each of={splitNodes()} key={(n) => `split:${n.id}`}>
        {(n) => {
          const extent = signal(0);
          const projection = () => {
            const measured = extent();
            if (measured > 0) return projectSplit(n(), measured, leafMinSize);
            return {
              available: 0,
              ratio: clampSplitRatio(n().ratio),
              minRatio: 0.05,
              maxRatio: 0.95,
            };
          };
          const ratio = () => projection().ratio;
          const isHorizontal = () => n().axis === "horizontal";
          const splitIndex = props.index ?? 0;
          let dragStart = 0;
          let dragOriginRatio = 0;
          let dragAvailable = 0;
          let dragMinRatio = 0.1;
          let dragMaxRatio = 0.9;
          const measureAvailable = (e: { bounds: { size: { width: number; height: number } } }) => {
            const next = n().axis === "horizontal" ? e.bounds.size.width : e.bounds.size.height;
            if (Math.abs(next - extent()) > 0.01) extent.set(next);
          };
          const position = (e: { pageX: number; pageY: number }) =>
            n().axis === "horizontal" ? e.pageX : e.pageY;
          const clampToLimits = (value: number) => {
            const low = Math.max(0.1, dragMinRatio);
            const high = Math.min(0.9, dragMaxRatio);
            return Math.max(low, Math.min(Math.max(low, high), value));
          };
          const dragHandlers = {
            onStartShouldSetResponder: () => true,
            onResponderGrant: (e: { pageX: number; pageY: number }) => {
              if (isSurfaceBlocked()) return;
              const current = projection();
              dragStart = position(e);
              dragOriginRatio = current.ratio;
              dragAvailable = current.available;
              dragMinRatio = current.minRatio;
              dragMaxRatio = current.maxRatio;
            },
            onResponderMove: (e: { pageX: number; pageY: number }) => {
              if (isSurfaceBlocked() || dragAvailable <= 0) {
                dragStart = 0;
                dragAvailable = 0;
                return;
              }
              const next = dragOriginRatio + (position(e) - dragStart) / dragAvailable;
              void dispatch({ type: "ResizeSplit", index: splitIndex, ratio: clampToLimits(next) });
            },
            onResponderRelease: () => { dragStart = 0; dragAvailable = 0; },
            onResponderTerminate: () => { dragStart = 0; dragAvailable = 0; },
            onPress: (e: PressEvent) => {
              if (e.clickCount === 2 && !isSurfaceBlocked()) void dispatch({ type: "ResetSplit", index: splitIndex });
            },
            onKeyDown: (e: { key: string }) => {
              if (isSurfaceBlocked()) return;
              const delta = isHorizontal()
                ? e.key === "ArrowLeft" ? -0.05 : e.key === "ArrowRight" ? 0.05 : 0
                : e.key === "ArrowUp" ? -0.05 : e.key === "ArrowDown" ? 0.05 : 0;
              if (delta === 0) return;
              const current = projection();
              const next = Math.max(current.minRatio, Math.min(current.maxRatio, current.ratio + delta));
              void dispatch({ type: "ResizeSplit", index: splitIndex, ratio: next });
            },
            onAccessibilityAction: (e: { actionName: string }) => {
              if (isSurfaceBlocked()) return;
              const delta = e.actionName === "increment" ? 0.05 : e.actionName === "decrement" ? -0.05 : 0;
              if (delta === 0) return;
              const current = projection();
              const next = Math.max(current.minRatio, Math.min(current.maxRatio, current.ratio + delta));
              void dispatch({ type: "ResizeSplit", index: splitIndex, ratio: next });
            },
          };

          return (
            <View
              testID={`split-node-${n().id}`}
              onLayout={measureAvailable}
              class={`flex-1 min-w-0 min-h-0 ${isHorizontal() ? "flex-row" : "flex-col"}`}
            >
              <View
                class="min-w-0 min-h-0"
                style={{ flexGrow: ratio(), flexShrink: 1, flexBasis: 0 }}
              >
                <TilingTreeView node={() => n().first} index={splitIndex + 1} />
              </View>
              <ContextMenu
                disabled={isSurfaceBlocked()}
                trigger={
                  <View
                    testID={`split-handle-${n().id}`}
                    accessibilityLabel={t("workspace-resize-pane")}
                    accessibilityValue={{
                      min: projection().minRatio * 100,
                      max: projection().maxRatio * 100,
                      now: projection().ratio * 100,
                    }}
                    accessibilityActions={[
                      { name: "increment", label: t("workspace-resize-pane") },
                      { name: "decrement", label: t("workspace-resize-pane") },
                    ]}
                    role="adjustable"
                    focusable={!isSurfaceBlocked()}
                    accessibilityState={{ disabled: isSurfaceBlocked() }}
                    {...dragHandlers}
                    class={isHorizontal() ? "w-[6px] h-full" : "h-[6px] w-full"}
                    style={{
                      flexShrink: 0,
                      cursor: isHorizontal() ? "col-resize" : "row-resize",
                    }}
                  />
                }
                popupClass={menuPopupClass("min-w-[176px]")}
                popupStyle={glassOverlayStyle("menu")}
                popupMacos={glassPopupMacos()}
                popupStartingClass={MOTION_CLASS.menuStartingDown}
                popupEndingClass={MOTION_CLASS.menuEndingDown}
              >
                <MenuItem
                  testID="splitter-menu-flip"
                  disabled={isSurfaceBlocked()}
                  onSelect={() => void dispatch({ type: "FlipSplitAxis", index: splitIndex })}
                  class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
                >
                  <Icon name="refresh" size={13} tintColor={token("icon")} />
                  <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-flip-split")}</Text>
                </MenuItem>
                <MenuItem
                  testID="splitter-menu-swap"
                  disabled={isSurfaceBlocked()}
                  onSelect={() => void dispatch({ type: "SwapSplitChildren", index: splitIndex })}
                  class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
                >
                  <Icon name="replace" size={13} tintColor={token("icon")} />
                  <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-swap-panes")}</Text>
                </MenuItem>
                <MenuSeparator class="my-[5px] mx-[6px] h-px bg-border/55" />
                <MenuItem
                  testID="splitter-menu-equalize"
                  disabled={isSurfaceBlocked()}
                  onSelect={() => {
                    void (async () => {
                      await dispatch({ type: "ResetSplit", index: splitIndex });
                      await dispatch({ type: "EqualizeSplits" });
                    })();
                  }}
                  class="flex-row items-center gap-2 rounded-[8px] px-2.5 py-[6.5px] hover:bg-foreground/8 focus:bg-foreground/8"
                >
                  <Icon name="layout-dashboard" size={13} tintColor={token("icon")} />
                  <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-equalize-splits")}</Text>
                </MenuItem>
              </ContextMenu>
              <View
                class="min-w-0 min-h-0"
                style={{ flexGrow: 1 - ratio(), flexShrink: 1, flexBasis: 0 }}
              >
                <TilingTreeView
                  node={() => n().second}
                  index={splitIndex + 1 + countSplits(n().first)}
                />
              </View>
            </View>
          );
        }}
      </Each>
    </View>
  );
}

function PreviewTilingLayer() {
  const statusTone = (status: string | undefined): StatusTone => {
    switch (status) {
      case "running": return "running";
      case "done": return "done";
      case "error": return "error";
      default: return "idle";
    }
  };
  const entries = computed(() => {
    const preview = getActivePreview();
    if (!preview?.laneSize || isSinglePaneLayout()) return [];
    return Object.entries(preview.leafRects)
      .filter(([leafId]) => findLeaf(getTilingRoot(), leafId) !== null)
      .map(([leafId, rect]) => {
        const panel = getOpenPanels().find(
          (item) => item.id === findLeaf(getTilingRoot(), leafId)?.activeTabId,
        ) ?? null;
        const spec = panel ? getPanelSpec(panel.kind) : null;
        return {
          leafId,
          rect,
          title: panel?.title ?? "",
          icon: asIconName(panel?.icon || spec?.icon || "stack"),
          status: panel?.status,
          quietDivider: spec?.headerDivider === "none",
          identityHidden: panel
            ? getPanelContribution(panel.kind)?.hideHeaderIdentity === true
            : false,
        };
      });
  });
  return (
    <View class="absolute inset-0" style={{ pointerEvents: "none", zIndex: 2 }}>
      <Each of={entries()} key={(entry) => entry.leafId}>
        {(entry) => (
          <Card
            testID={`pane-leaf-${entry().leafId}`}
            surface="pane"
            class="absolute flex-col overflow-hidden border border-border/45"
            style={{
              left: entry().rect.x,
              top: entry().rect.y,
              width: entry().rect.width,
              height: entry().rect.height,
              borderRadius: LAYOUT.paneRadius,
              borderCurve: "continuous",
            }}
          >
            <View
              class="relative flex-row items-center justify-between gap-1 pl-2.5 pr-2"
              style={{ height: LAYOUT.paneHeaderHeight }}
            >
              <If when={!entry().quietDivider}>
                <View class="absolute left-0 right-0 bottom-0 h-px bg-border/50" />
              </If>
              <View class="flex-row items-center gap-1 min-w-0 flex-1 h-full">
                <View class="flex-none" style={{ opacity: 0.45 }}>
                  <Icon name={asIconName("grip-vertical")} size={12} tintColor={token("icon")} />
                </View>
                <If when={!entry().identityHidden}>
                  <Icon name={entry().icon} size={14} tintColor={token("icon-active")} />
                  <If when={entry().status !== undefined && entry().status !== "idle"}>
                    <StatusDot tone={statusTone(entry().status)} size={6} />
                  </If>
                  <Text
                    class={`${TYPE.secondary} min-w-0 flex-1 truncate font-medium text-foreground/90`}
                    style={{ numberOfLines: 1, lineHeight: 16 }}
                  >
                    {entry().title}
                  </Text>
                </If>
              </View>
              <View class="flex-row items-center gap-1 flex-none" style={{ opacity: 0.45 }}>
                <View class="h-[28px] w-[28px] items-center justify-center">
                  <Icon name="columns-2" size={14} tintColor={token("icon")} />
                </View>
                <View class="h-[28px] w-[28px] items-center justify-center">
                  <Icon name="close" size={14} tintColor={token("icon")} />
                </View>
              </View>
            </View>
          </Card>
        )}
      </Each>
    </View>
  );
}

/**
 * Plugin-agnostic Surface Frame Engine stage rendering the recursive tiling
 * tree, root-mounted `RetainedLayer`, ordered `RightDrawer`, and unified
 * dual-end close confirmation dialog.
 */
export function SurfaceCanvas() {
  const selectedProjectId = signal<string | null>(null);
  const activeProjects = () =>
    workspace().projects.filter((project) => !project.archived);
  const candidateProjects = () => {
    const active = activeProjects();
    const filter = getHostFilter();
    const scoped = filter ? active.filter((project) => project.hostKey === filter) : active;
    const list = (scoped.length > 0 ? scoped : active).slice();
    const order = getProjectOrder();
    if (order.length > 0) {
      const rank = new Map(order.map((id, index) => [id, index]));
      list.sort((a, b) => {
        const ra = rank.get(a.id) ?? Number.MAX_SAFE_INTEGER;
        const rb = rank.get(b.id) ?? Number.MAX_SAFE_INTEGER;
        return ra - rb;
      });
    }
    return list;
  };
  const isProjectHostOnline = (project: { hostKey: string }) =>
    isHostConnected(workspace(), project.hostKey);
  const selectedProject = () => {
    const list = candidateProjects();
    const chosen = selectedProjectId();
    if (chosen) {
      const match = list.find((project) => project.id === chosen);
      if (match) return match;
    }
    return list.find((project) => isProjectHostOnline(project)) ?? list[0] ?? null;
  };
  const selectedProjectOnline = () => {
    const target = selectedProject();
    return target ? isProjectHostOnline(target) : false;
  };
  const noHostsEmpty = () =>
    !platform.desktop &&
    !workspace().connected &&
    !activeWorkspace() &&
    getOpenPanels().length === 0 &&
    (workspace().hosts?.length ?? 0) === 0 &&
    workspace().status !== "connecting";
  const neutralWaitingEmpty = () =>
    !noHostsEmpty() &&
    !workspace().connected &&
    !activeWorkspace() &&
    getOpenPanels().length === 0;
  const noProjectsEmpty = () =>
    workspace().connected &&
    !activeWorkspace() &&
    activeProjects().length === 0;
  const noWorkspaceEmpty = () =>
    workspace().connected &&
    !activeWorkspace() &&
    activeProjects().length > 0;

  return (
    <View
      class="relative flex-1 flex-row min-w-0 min-h-0"
      style={{
        paddingRight: isCompactLayout() ? 0 : LAYOUT.canvasInset,
        paddingBottom: isCompactLayout() ? 0 : LAYOUT.canvasInset,
        paddingLeft: isCompactLayout() || isSidebarDocked() ? 0 : LAYOUT.canvasInset,
      }}
    >
      <View
        ref={bindLaneNode}
        onLayout={(e) => setFrameLaneSize(e.bounds.size.width, e.bounds.size.height)}
        class="relative flex-1 flex-col min-w-0 min-h-0"
      >
        <If
          when={getMainPageId() !== null}
          else={
            <>
              <If
                when={getOpenPanels().length > 0}
                else={
                  <Card
                    testID="surface-primary-empty"
                    surface="pane"
                    class={`relative flex-1 flex-col min-w-0 min-h-0 overflow-hidden border-border/45 ${
                      isCompactLayout() ? "rounded-t-[20px] rounded-b-none border-x-0 border-b-0" : ""
                    }`}
                  >
                    <If
                      when={noHostsEmpty()}
                      else={
                        <If
                          when={neutralWaitingEmpty()}
                          else={
                            <If
                              when={noProjectsEmpty()}
                              else={
                                <If
                                  when={noWorkspaceEmpty()}
                                  else={
                                    hasPluginEmptyRenderer()
                                      ? renderPluginEmpty(getHostContext())
                                      : <CorePrimaryEmpty />
                                  }
                                >
                                  <View
                                    testID="surface-no-workspaces-empty"
                                    class="flex-1 w-full h-full flex-col items-center justify-center px-6"
                                  >
                                    <View class="w-full flex-col items-center gap-5" style={{ maxWidth: 420 }}>
                                      <View class="flex-col items-center gap-2">
                                        <BrandLogo size={isCompactLayout() ? 44 : 34} />
                                        <Text
                                          class={`${isCompactLayout() ? TYPE.display : TYPE.heading} font-semibold text-foreground text-center`}
                                        >
                                          {t("shell-no-workspace-title")}
                                        </Text>
                                        <Text
                                          class={`${TYPE.bodySmall} text-muted-foreground text-center`}
                                          style={{ maxWidth: 340 }}
                                        >
                                          {t("shell-no-workspace-detail")}
                                        </Text>
                                      </View>

                                      <If when={candidateProjects().length > 1}>
                                        <View
                                          testID="empty-workspace-project-picker"
                                          class="flex-row flex-wrap items-center justify-center gap-1.5"
                                        >
                                          <Each of={candidateProjects()} key={(project) => project.id}>
                                            {(project) => {
                                              const active = () => selectedProject()?.id === project().id;
                                              return (
                                                <BaseButton
                                                  testID={`empty-workspace-project-${project().id}`}
                                                  accessibilityLabel={project().title}
                                                  onPress={() => selectedProjectId.set(project().id)}
                                                  class={`flex-row items-center gap-1.5 rounded-full border px-3 ${
                                                    isCompactLayout() ? "h-[36px]" : "h-[28px]"
                                                  } ${
                                                    active()
                                                      ? "border-primary/40 bg-primary/10"
                                                      : "border-border/60 bg-secondary/45 active:opacity-80"
                                                  } ${MOTION_CLASS.button}`}
                                                >
                                                  <Icon
                                                    name="folder"
                                                    size={13}
                                                    tintColor={token(active() ? "primary" : "icon")}
                                                  />
                                                  <Text
                                                    class={`${TYPE.caption} font-medium ${
                                                      active() ? "text-primary" : "text-foreground"
                                                    }`}
                                                  >
                                                    {project().title}
                                                  </Text>
                                                </BaseButton>
                                              );
                                            }}
                                          </Each>
                                        </View>
                                      </If>

                                      <BaseButton
                                        testID="empty-create-workspace"
                                        accessibilityLabel={t("navigator-new-workspace")}
                                        disabled={!selectedProjectOnline()}
                                        onPress={() => {
                                          const target = selectedProject();
                                          if (!target || !selectedProjectOnline()) return;
                                          openProjectActionDialog({
                                            kind: "create-workspace",
                                            projectId: target.id,
                                            title: "",
                                          });
                                        }}
                                        class={`flex-row items-center justify-center gap-2 rounded-full bg-primary active:opacity-85 ${
                                          selectedProjectOnline() ? "" : "opacity-45"
                                        } ${
                                          isCompactLayout() ? "h-[44px] px-6" : "h-[34px] px-5"
                                        } ${MOTION_CLASS.button}`}
                                        style={{ boxShadow: glassLiftedShadow() }}
                                      >
                                        <Icon
                                          name="plus"
                                          size={isCompactLayout() ? 16 : 15}
                                          tintColor={token("primary-foreground")}
                                        />
                                        <Text
                                          class={`${isCompactLayout() ? TYPE.mobileUi : TYPE.workspace} font-medium text-primary-foreground`}
                                        >
                                          {t("navigator-new-workspace")}
                                        </Text>
                                      </BaseButton>
                                    </View>
                                  </View>
                                </If>
                              }
                            >
                              <View
                                testID="surface-no-projects-empty"
                                class="flex-1 w-full h-full flex-col items-center justify-center px-6"
                              >
                                <View class="w-full flex-col items-center gap-5" style={{ maxWidth: 420 }}>
                                  <View class="flex-col items-center gap-2">
                                    <BrandLogo size={isCompactLayout() ? 44 : 34} />
                                    <Text
                                      class={`${isCompactLayout() ? TYPE.display : TYPE.heading} font-semibold text-foreground text-center`}
                                    >
                                      {t("shell-no-projects-title")}
                                    </Text>
                                    <Text
                                      class={`${TYPE.bodySmall} text-muted-foreground text-center`}
                                      style={{ maxWidth: 340 }}
                                    >
                                      {t("shell-no-projects-detail")}
                                    </Text>
                                  </View>

                                  <BaseButton
                                    testID="empty-add-project"
                                    accessibilityLabel={t("navigator-add-project")}
                                    onPress={() => void dispatch({ type: "RequestAddProject" })}
                                    class={`flex-row items-center justify-center gap-2 rounded-full bg-primary active:opacity-85 ${
                                      isCompactLayout() ? "h-[44px] px-6" : "h-[34px] px-5"
                                    } ${MOTION_CLASS.button}`}
                                    style={{ boxShadow: glassLiftedShadow() }}
                                  >
                                    <Icon
                                      name="folder-plus"
                                      size={isCompactLayout() ? 16 : 15}
                                      tintColor={token("primary-foreground")}
                                    />
                                    <Text
                                      class={`${isCompactLayout() ? TYPE.mobileUi : TYPE.workspace} font-medium text-primary-foreground`}
                                    >
                                      {t("navigator-add-project")}
                                    </Text>
                                  </BaseButton>
                                </View>
                              </View>
                            </If>
                          }
                        >
                          <View
                            testID="surface-neutral-empty"
                            class="flex-1 flex-col items-center justify-center gap-2 px-8"
                          >
                            <If
                              when={workspace().linkPhase === "disconnected"}
                              else={
                                <>
                                  <Spinner size={isCompactLayout() ? 20 : 16} tintColor={token("icon")} />
                                  <Text class={`${TYPE.bodySmall} text-muted-foreground text-center`}>
                                    {t("workspace-loading")}
                                  </Text>
                                </>
                              }
                            >
                              <>
                                <Icon name="server" size={isCompactLayout() ? 20 : 16} tintColor={token("muted-foreground")} />
                                <Text class={`${TYPE.bodySmall} text-muted-foreground text-center`}>
                                  {t("shell-not-connected")}
                                </Text>
                              </>
                            </If>
                          </View>
                        </If>
                      }
                    >
                      <View
                        testID="surface-no-hosts-empty"
                        class="flex-1 w-full h-full flex-col items-center justify-center px-6"
                      >
                        <View class="w-full flex-col items-center gap-5" style={{ maxWidth: 420 }}>
                          <View class="flex-col items-center gap-2">
                            <BrandLogo size={44} />
                            <Text
                              class={`${TYPE.display} font-semibold text-foreground text-center`}
                            >
                              {t("navigator-pair-with-host")}
                            </Text>
                            <Text
                              class={`${TYPE.bodySmall} text-muted-foreground text-center`}
                              style={{ maxWidth: 340 }}
                            >
                              {t("shell-no-hosts-detail")}
                            </Text>
                          </View>

                          <BaseButton
                            testID="empty-manage-hosts"
                            accessibilityLabel={t("navigator-host-manage")}
                            onPress={() => void dispatch({ type: "RequestManageHosts" })}
                            class={`flex-row items-center justify-center gap-2 rounded-full bg-primary active:opacity-85 h-[44px] px-6 ${MOTION_CLASS.button}`}
                            style={{ boxShadow: glassLiftedShadow() }}
                          >
                            <Icon
                              name="server"
                              size={16}
                              tintColor={token("primary-foreground")}
                            />
                            <Text
                              class={`${TYPE.mobileUi} font-medium text-primary-foreground`}
                            >
                              {t("navigator-host-manage")}
                            </Text>
                          </BaseButton>
                        </View>
                      </View>
                    </If>
                    <If when={!noHostsEmpty()}>
                      <ConnectionRefreshPill scope={{ kind: "empty-canvas" }} />
                    </If>
                  </Card>
                }
              >
                <If
                  when={isSinglePaneLayout()}
                  else={<TilingTreeView node={getVisibleRoot} />}
                >
                  <View testID="compact-single-pane" class="flex-1 flex-col min-w-0 min-h-0">
                    <PaneCard leafId={getFocusedLeafId()} />
                  </View>
                </If>
              </If>
              <DropPreviewLayer />
            </>
          }
        >
          <MainPage />
        </If>
        <PreviewTilingLayer />
        <RetainedLayer />
        <If when={getMainPageId() === null}>
          <DragGhostLayer />
        </If>
      </View>

      <View
        class="relative flex-none h-full"
        style={{
          width: getMainPageId() !== null
            ? 0
            : isDrawerOverlay()
              ? 0
              : isDrawerOpen()
                ? getDrawerGeometry().width + LAYOUT.cardGap
                : 0,
        }}
      >
        <If when={getMainPageId() === null && isDrawerMounted() && !isDrawerOverlay()}>
          <View
            class="absolute top-0 bottom-0 flex-col"
            style={{
              left: LAYOUT.cardGap,
              width: getDrawerGeometry().width,
              pointerEvents: isDrawerClosing() ? "none" : "auto",
            }}
          >
            <RightDrawer />
          </View>
        </If>
      </View>

      <If when={getMainPageId() === null && (isDrawerOpen() || isDrawerClosing()) && isDrawerOverlay() && !isCompactLayout()}>
        <OverlayDrawerLayer />
      </If>

      <CloseDialog />
    </View>
  );
}
