import { LAYOUT, MOTION } from "@morino/kit";
import { computed, createAnimatedValue, effect, platform, reduceMotion, token, View } from "nsh";
import { MorinoOcclusion } from "morino-client/native";
import { getPanelContribution, renderPluginPanel } from "@/plugins/registry";
import { FocusBoundary } from "@/surface/views/FocusBoundary";
import { isOcclusionActive } from "@/surface/guards/occlusion";
import { finishTabDragSettle, getActivePreview, getTabDragSettleState, getTabDragState } from "@/surface/drag/coordinator";
import { LiftedCardHeader, isPanelLiftedInRetainedLayer } from "@/surface/drag/DragLayer";
import { ConnectionRefreshPill } from "@/surface/views/ConnectionRefreshPill";
import { panelRequiresBackend } from "@/surface/connectionPillModel";
import {
  isCompactLayout,
  isSinglePaneLayout,
  isDrawerOpen,
  isDrawerOverlay,
  isSidebarOpen,
  isSidebarOverlay,
} from "@/state";
import { findLeafContainingPanel } from "@/surface/model";
import {
  createPanelRenderContext,
  getFocusedLeafId,
  getMainPageId,
  getVisibleRoot,
  isSurfaceOccluded,
  leafRects,
  retainedPanels,
} from "@/surface/store";

/** Shared pane header height matching `LAYOUT.paneHeaderHeight`. */
const PANE_HEADER_HEIGHT = LAYOUT.paneHeaderHeight;

let lastOccludedState: boolean | null = null;
let occlusionObserver: ((occluded: boolean) => void) | null = null;

/** Returns the last occlusion flag synced to `MorinoOcclusion`. */
export function getLastOcclusionState(): boolean | null {
  return lastOccludedState;
}

/** Registers an optional test observer notified on every occlusion sync transition. */
export function setOcclusionObserver(observer: ((occluded: boolean) => void) | null) {
  occlusionObserver = observer;
}

/** Resets tracked occlusion cache (for unit tests). */
export function resetOcclusionStateForTest() {
  lastOccludedState = null;
}

function syncOcclusion(occluded: boolean) {
  if (lastOccludedState === occluded) return;
  lastOccludedState = occluded;
  try {
    MorinoOcclusion.setModalActive(occluded);
  } catch {
    // Ignore outside linked Rust host.
  }
  occlusionObserver?.(occluded);
}

/**
 * Mounted once at the `SurfaceCanvas` root so `mountMode: "retained"` panels
 * never unmount on tab switches, tiling split reflows, or `mainPage` overlays.
 */
export function RetainedLayer() {
  effect(() => {
    const overlayOpen =
      (isSidebarOverlay() && isSidebarOpen()) ||
      (isDrawerOverlay() && isDrawerOpen());
    const occluded = isSurfaceOccluded() || overlayOpen || isOcclusionActive();
    syncOcclusion(occluded);
  });

  return (
    <View
      class="absolute inset-0"
      style={{ pointerEvents: "box-none", zIndex: 4 }}
    >
      <Each of={retainedPanels()} key={(panel) => `${panel.workspaceKey ?? ""}|${panel.resourceKey}`}>
        {(panel) => {
          const ctx = createPanelRenderContext(panel);
          const x = createAnimatedValue(0);
          const y = createAnimatedValue(0);
          const scaleX = createAnimatedValue(1);
          const scaleY = createAnimatedValue(1);
          const rotateZ = createAnimatedValue(0);
          let activeDragId: number | null = null;
          let activeSettleId: number | null = null;

          const dragStateForSelf = computed(() => {
            const s = getTabDragState();
            if (!s || s.panelId !== panel().id || !s.geometry || !s.pointer) return null;
            return isPanelLiftedInRetainedLayer(panel().id) ? s : null;
          });

          const settleStateForSelf = computed(() => {
            const s = getTabDragSettleState();
            if (!s || s.panelId !== panel().id) return null;
            return isPanelLiftedInRetainedLayer(panel().id) ? s : null;
          });

          const lifted = () => dragStateForSelf() !== null || settleStateForSelf() !== null;

          effect(() => {
            const s = dragStateForSelf();
            const settle = settleStateForSelf();
            if (s) {
              activeSettleId = null;
              const anchor = s.geometry!.anchor;
              const laneOrigin = s.geometry!.laneOrigin;
              const targetX = s.pointer!.x - laneOrigin.x - anchor.anchorX;
              const targetY = s.pointer!.y - laneOrigin.y - anchor.anchorY;
              const tilt = s.tilt;
              const dragId = s.id;
              if (activeDragId !== dragId) {
                activeDragId = dragId;
                const startX = anchor.fromCard ? anchor.cardRect.x : targetX;
                const startY = anchor.fromCard ? anchor.cardRect.y : targetY;
                x.set(startX);
                y.set(startY);
                const startScale = reduceMotion() ? anchor.liftScale : 1;
                scaleX.set(startScale);
                scaleY.set(startScale);
                rotateZ.set(0);
              }
              queueMicrotask(() => {
                if (activeDragId !== dragId) return;
                if (reduceMotion()) {
                  x.set(targetX);
                  y.set(targetY);
                  scaleX.set(anchor.liftScale);
                  scaleY.set(anchor.liftScale);
                  rotateZ.set(0);
                  return;
                }
                void x.spring(targetX, { stiffness: MOTION.dragFollowStiffness, damping: MOTION.dragFollowDamping });
                void y.spring(targetY, { stiffness: MOTION.dragFollowStiffness, damping: MOTION.dragFollowDamping });
                void scaleX.spring(anchor.liftScale, { stiffness: MOTION.dragScaleStiffness, damping: MOTION.dragScaleDamping });
                void scaleY.spring(anchor.liftScale, { stiffness: MOTION.dragScaleStiffness, damping: MOTION.dragScaleDamping });
                void rotateZ.spring(tilt.rotateZ, { stiffness: MOTION.dragTiltStiffness, damping: MOTION.dragTiltDamping });
              });
              return;
            }
            if (settle) {
              activeDragId = null;
              const settleId = settle.id;
              if (activeSettleId === settleId) return;
              activeSettleId = settleId;
              const dx = settle.fromRect.x - settle.toRect.x;
              const dy = settle.fromRect.y - settle.toRect.y;
              const sx = settle.fromRect.width / Math.max(1, settle.toRect.width);
              const sy = settle.fromRect.height / Math.max(1, settle.toRect.height);
              x.set(dx);
              y.set(dy);
              scaleX.set(sx);
              scaleY.set(sy);
              rotateZ.set(settle.fromRotateZ);
              queueMicrotask(() => {
                if (activeSettleId !== settleId) return;
                if (reduceMotion()) {
                  x.set(0);
                  y.set(0);
                  scaleX.set(1);
                  scaleY.set(1);
                  rotateZ.set(0);
                  finishTabDragSettle(settleId);
                  return;
                }
                const springOpts = { stiffness: 440, damping: 38 };
                void Promise.all([
                  x.spring(0, springOpts),
                  y.spring(0, springOpts),
                  scaleX.spring(1, springOpts),
                  scaleY.spring(1, springOpts),
                  rotateZ.spring(0, springOpts),
                ]).then(() => {
                  if (activeSettleId === settleId) {
                    finishTabDragSettle(settleId);
                  }
                });
              });
              return;
            }
            if (activeDragId !== null || activeSettleId !== null) {
              activeDragId = null;
              activeSettleId = null;
              x.set(0);
              y.set(0);
              scaleX.set(1);
              scaleY.set(1);
              rotateZ.set(0);
            }
          });

          const panelId = panel().id;
          const panelKind = panel().kind;
          const panelContent = renderPluginPanel(panelKind, ctx);
          const ownerLeaf = () => findLeafContainingPanel(getVisibleRoot(), panel().id);
          const rect = () => {
            if (isSinglePaneLayout()) return { left: 0, top: 0, width: 1, height: 1 };
            const leaf = ownerLeaf();
            if (!leaf) return { left: 0, top: 0, width: 1, height: 1 };
            const preview = getActivePreview();
            if (preview?.laneSize) {
              const projected = preview.leafRects[leaf.id];
              if (projected) {
                return {
                  left: projected.x / Math.max(1, preview.laneSize.width),
                  top: projected.y / Math.max(1, preview.laneSize.height),
                  width: projected.width / Math.max(1, preview.laneSize.width),
                  height: projected.height / Math.max(1, preview.laneSize.height),
                };
              }
              return { left: 0, top: 0, width: 1, height: 1 };
            }
            return leafRects().get(leaf.id) ?? { left: 0, top: 0, width: 1, height: 1 };
          };
          const visible = () => {
            const leaf = ownerLeaf();
            if (!leaf) return false;
            if (isSinglePaneLayout()) {
              return (
                leaf.id === getFocusedLeafId() &&
                leaf.activeTabId === panel().id &&
                getMainPageId() === null
              );
            }
            const preview = getActivePreview();
            if (preview?.leafRects && !preview.leafRects[leaf.id]) return false;
            return leaf.activeTabId === panel().id && getMainPageId() === null &&
              !(preview?.hideSourceLeaf && preview.sourceLeafId === leaf.id);
          };
          const headerVisible = () => {
            if (!isCompactLayout()) return true;
            const hide = getPanelContribution(panel().kind)?.hideCompactHeader?.(ctx);
            return hide !== true;
          };
          const headerHeight = () => (isCompactLayout() ? 42 : PANE_HEADER_HEIGHT);
          const headerOffset = () => (headerVisible() ? headerHeight() + 1 : 0);

          return (
            <View
              testID={
                dragStateForSelf()
                  ? "dock-drag-ghost"
                  : settleStateForSelf()
                    ? "dock-drag-settle"
                    : undefined
              }
              class={dragStateForSelf()
                ? "flex-col min-w-0 min-h-0 overflow-hidden bg-pane border border-foreground/14 shadow-2xl"
                : settleStateForSelf()
                  ? "flex-col min-w-0 min-h-0 overflow-hidden bg-pane border border-border/45 shadow-lg"
                  : "flex-col min-w-0 min-h-0"}
              style={dragStateForSelf()
                ? {
                    position: "absolute",
                    left: 0,
                    top: 0,
                    width: dragStateForSelf()!.geometry!.anchor.width,
                    height: dragStateForSelf()!.geometry!.anchor.height,
                    display: "flex",
                    zIndex: 100,
                    opacity: 1,
                    backgroundColor: token("pane"),
                    borderRadius: 14,
                    borderCurve: "continuous",
                    pointerEvents: "none",
                    transformOrigin: [
                      dragStateForSelf()!.geometry!.anchor.anchorX,
                      dragStateForSelf()!.geometry!.anchor.anchorY,
                    ],
                    transform: [
                      { translateX: x },
                      { translateY: y },
                      { scaleX },
                      { scaleY },
                      { rotate: rotateZ },
                    ],
                  }
                : settleStateForSelf()
                  ? {
                      position: "absolute",
                      left: settleStateForSelf()!.toRect.x,
                      top: settleStateForSelf()!.toRect.y,
                      width: settleStateForSelf()!.toRect.width,
                      height: settleStateForSelf()!.toRect.height,
                      display: "flex",
                      zIndex: 100,
                      opacity: 1,
                      backgroundColor: token("pane"),
                      borderRadius: LAYOUT.paneRadius,
                      borderCurve: "continuous",
                      pointerEvents: "none",
                      transformOrigin: [0, 0],
                      transform: [
                        { translateX: x },
                        { translateY: y },
                        { scaleX },
                        { scaleY },
                        { rotate: rotateZ },
                      ],
                    }
                  : {
                      position: "absolute",
                      left: `${rect().left * 100}%`,
                      top: `${rect().top * 100}%`,
                      width: `${rect().width * 100}%`,
                      height: `${rect().height * 100}%`,
                      display: visible() ? "flex" : "none",
                      zIndex: 0,
                      opacity: 1,
                      backgroundColor: undefined,
                      borderRadius: 0,
                      transform: "none",
                      pointerEvents: "box-none",
                    }}
            >
              <View
                style={{
                  height: lifted() ? LAYOUT.paneHeaderHeight : headerOffset(),
                  flexShrink: 0,
                  pointerEvents: "none",
                }}
              >
                <If when={lifted()}>
                  <LiftedCardHeader panel={panel()} />
                </If>
              </View>
              <View
                testID={`retained-panel-${panel().id}`}
                class={dragStateForSelf()
                  ? "relative flex-1 flex-col min-w-0 min-h-0 overflow-hidden rounded-b-[13px] bg-pane"
                  : settleStateForSelf()
                    ? "relative flex-1 flex-col min-w-0 min-h-0 overflow-hidden rounded-b-[11px] bg-pane"
                    : isCompactLayout()
                      ? !headerVisible()
                        ? "relative flex-1 flex-col min-w-0 min-h-0 overflow-hidden rounded-t-[20px] rounded-b-none"
                        : "relative flex-1 flex-col min-w-0 min-h-0 overflow-hidden rounded-none"
                      : "relative flex-1 flex-col min-w-0 min-h-0 overflow-hidden rounded-b-[11px]"}
                style={{
                  marginTop: !dragStateForSelf() && !settleStateForSelf() && isCompactLayout() && !headerVisible() ? 1 : 0,
                  marginLeft: !dragStateForSelf() && !settleStateForSelf() && isCompactLayout() ? 0 : 1,
                  marginRight: !dragStateForSelf() && !settleStateForSelf() && isCompactLayout() ? 0 : 1,
                  marginBottom: !dragStateForSelf() && !settleStateForSelf() && isCompactLayout() ? 0 : 1,
                  borderCurve:
                    !dragStateForSelf() && !settleStateForSelf() && isCompactLayout() && !headerVisible()
                      ? platform.os === "android" ? "circular" : "continuous"
                      : undefined,
                  pointerEvents: lifted() ? "none" : "auto",
                }}
              >
                <FocusBoundary resource={panelId} class="flex-1 flex-col min-w-0 min-h-0">
                  {panelContent}
                </FocusBoundary>
                <If when={!lifted() && panelRequiresBackend(panel().kind)}>
                  <ConnectionRefreshPill scope={{ kind: "panel", panel }} />
                </If>
              </View>
            </View>
          );
        }}
      </Each>
    </View>
  );
}
