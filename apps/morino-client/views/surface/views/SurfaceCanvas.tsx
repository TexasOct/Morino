import { asIconName, Card, Icon, LAYOUT, MOTION, MOTION_CLASS, StatusDot, TYPE, type StatusTone } from "@morino/kit";
import { cleanup, computed, effect, reduceMotion, signal, Text, token, type PressEvent, View } from "nsh";
import {
  getDrawerGeometry,
  t,
  isCompactLayout,
  isSinglePaneLayout,
  isDrawerClosing,
  isDrawerMounted,
  isDrawerOpen,
  isDrawerOverlay,
  isSidebarDocked,
} from "@/state";
import { dispatch } from "@/host/actions";
import { CorePrimaryEmpty } from "morino-client/native";
import { ContextMenu, MenuItem, MenuSeparator } from "nsh/base";
import { CloseDialog } from "@/surface/close/CloseDialog";
import { type TilingNode, clampSplitRatio, collectLeaves, countSplits, findLeaf, projectSplit } from "@/surface/model";
import { PaneCard } from "@/surface/views/PaneCard";
import { RetainedLayer } from "@/surface/views/RetainedLayer";
import { RightDrawer } from "@/surface/views/RightDrawer";
import { getFocusedLeafId, getMainPageId, getOpenPanels, getTilingRoot, getVisibleRoot, leafMinSize, setFrameLaneSize } from "@/surface/store";
import { bindLaneNode } from "@/surface/drag/geometry";
import { getPanelSpec } from "@/plugins/registry";
import { DragGhostLayer, DropPreviewLayer } from "@/surface/drag/DragLayer";
import { MainPage } from "@/surface/views/MainPage";
import { getTabDragState } from "@/surface/drag/coordinator";
import { isSurfaceBlocked } from "@/surface/guards/gates";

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
                popupClass={`min-w-[176px] rounded-[12px] bg-popover p-[5.25px] shadow-md ${MOTION_CLASS.menuPopup}`}
                popupStartingClass={MOTION_CLASS.menuStartingDown}
                popupEndingClass={MOTION_CLASS.menuEndingDown}
              >
                <MenuItem
                  testID="splitter-menu-flip"
                  disabled={isSurfaceBlocked()}
                  onSelect={() => void dispatch({ type: "FlipSplitAxis", index: splitIndex })}
                  class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
                >
                  <Icon name="refresh" size={13} tintColor={token("muted-foreground")} />
                  <Text class={`${TYPE.menu} text-popover-foreground`}>{t("workspace-flip-split")}</Text>
                </MenuItem>
                <MenuItem
                  testID="splitter-menu-swap"
                  disabled={isSurfaceBlocked()}
                  onSelect={() => void dispatch({ type: "SwapSplitChildren", index: splitIndex })}
                  class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
                >
                  <Icon name="replace" size={13} tintColor={token("muted-foreground")} />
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
                  class="flex-row items-center gap-[8.25px] rounded-[8px] px-[9.75px] py-[8.25px] hover:bg-foreground/6 focus:bg-foreground/6"
                >
                  <Icon name="layout-dashboard" size={13} tintColor={token("muted-foreground")} />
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
    const preview = getTabDragState()?.preview;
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
        };
      });
  });
  return (
    <View class="absolute inset-0" style={{ pointerEvents: "none", zIndex: 2 }}>
      <Each of={entries()} key={(entry) => entry.leafId}>
        {(entry) => (
          <View
            testID={`pane-leaf-${entry().leafId}`}
            class="absolute flex-col overflow-hidden bg-pane border border-border/45 shadow-sm"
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
                  <Icon name={asIconName("grip-vertical")} size={12} tintColor={token("muted-foreground")} />
                </View>
                <Icon name={entry().icon} size={14} tintColor={token("foreground")} />
                <If when={entry().status !== undefined && entry().status !== "idle"}>
                  <StatusDot tone={statusTone(entry().status)} size={6} />
                </If>
                <Text
                  class={`${TYPE.secondary} min-w-0 flex-1 truncate font-medium text-foreground/90`}
                  style={{ numberOfLines: 1, lineHeight: 16 }}
                >
                  {entry().title}
                </Text>
              </View>
              <View class="flex-row items-center gap-1 flex-none" style={{ opacity: 0.45 }}>
                <View class="h-[28px] w-[28px] items-center justify-center">
                  <Icon name="columns-2" size={14} tintColor={token("muted-foreground")} />
                </View>
                <View class="h-[28px] w-[28px] items-center justify-center">
                  <Icon name="close" size={14} tintColor={token("muted-foreground")} />
                </View>
              </View>
            </View>
          </View>
        )}
      </Each>
    </View>
  );
}

function OverlayDrawerLayer() {
  const slide = () => getDrawerGeometry().width + LAYOUT.canvasInset;
  const offsetX = signal(slide());
  const scrimOpacity = signal(0);
  const animating = signal(false);
  let timer: ReturnType<typeof setTimeout> | null = null;
  let first = true;
  cleanup(() => {
    if (timer !== null) clearTimeout(timer);
  });

  effect(() => {
    const open = isDrawerOpen();
    const closing = isDrawerClosing();
    const width = slide();
    if (!open && !closing) return;
    if (reduceMotion()) {
      queueMicrotask(() => {
        offsetX.set(closing ? width : 0);
        scrimOpacity.set(closing ? 0 : 1);
        animating.set(false);
      });
      return;
    }
    if (first) {
      first = false;
      if (closing) return;
      if (timer !== null) clearTimeout(timer);
      timer = setTimeout(() => {
        timer = null;
        animating.set(true);
        offsetX.set(0);
        scrimOpacity.set(1);
      }, 16);
      return;
    }
    queueMicrotask(() => {
      animating.set(true);
      if (closing) {
        offsetX.set(width);
        scrimOpacity.set(0);
      } else if (open) {
        offsetX.set(0);
        scrimOpacity.set(1);
      }
    });
  });

  const duration = () => isDrawerClosing() ? MOTION.drawerExitMs : MOTION.overlayDrawerEnterMs;
  return (
    <>
      <View
        testID="drawer-overlay-scrim"
        class="absolute inset-0 bg-black/20"
        style={{
          zIndex: 20,
          opacity: scrimOpacity(),
          pointerEvents: isDrawerClosing() ? "none" : "auto",
          transitionProperty: animating() ? "opacity" : "none",
          transitionDuration: `${duration()}ms`,
          transitionTimingFunction: "ease-out",
        }}
        onPress={() => {
          void dispatch({ type: "CloseDrawer" });
        }}
      />
      <View
        testID={isDrawerClosing() ? "drawer-overlay-closing-panel" : "drawer-overlay-panel"}
        class="flex-col shadow-lg"
        style={{
          position: "absolute",
          right: LAYOUT.canvasInset,
          top: 0,
          bottom: LAYOUT.canvasInset,
          width: getDrawerGeometry().width,
          zIndex: 25,
          pointerEvents: isDrawerClosing() ? "none" : "auto",
          transform: [{ translateX: offsetX() }],
          transitionProperty: animating() ? "transform" : "none",
          transitionDuration: `${duration()}ms`,
          transitionTimingFunction: "cubic-bezier(0.22, 1, 0.36, 1)",
        }}
      >
        <RightDrawer />
      </View>
    </>
  );
}

/**
 * Plugin-agnostic Surface Frame Engine stage rendering the recursive tiling
 * tree, root-mounted `RetainedLayer`, ordered `RightDrawer`, and unified
 * dual-end close confirmation dialog.
 */
export function SurfaceCanvas() {
  return (
    <View
      class="relative flex-1 flex-row min-w-0 min-h-0"
      style={{
        paddingRight: LAYOUT.canvasInset,
        paddingBottom: LAYOUT.canvasInset,
        paddingLeft: isSidebarDocked() ? 0 : LAYOUT.canvasInset,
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
                    class={`relative flex-1 flex-col min-w-0 min-h-0 overflow-hidden shadow-sm border-border/45 ${
                      isCompactLayout() ? "rounded-none border-0" : ""
                    }`}
                  >
                    <CorePrimaryEmpty />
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

      <If when={getMainPageId() === null && (isDrawerOpen() || isDrawerClosing())}>
        <If when={isDrawerOverlay()}>
          <OverlayDrawerLayer />
        </If>
      </If>

      <CloseDialog />
    </View>
  );
}
