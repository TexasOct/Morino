import { effect, View } from "nsh";
import { MorinoOcclusion } from "morino-client/native";
import { getPanelContribution, renderPluginPanel } from "@/plugins/registry";
import { FocusBoundary } from "@/surface/views/FocusBoundary";
import { isOcclusionActive } from "@/surface/guards/occlusion";
import { getTabDragState } from "@/surface/drag/coordinator";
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
const PANE_HEADER_HEIGHT = 42;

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
      style={{ pointerEvents: "box-none" }}
    >
      <Each of={retainedPanels()} key={(panel) => `${panel.workspaceKey ?? ""}|${panel.resourceKey}`}>
        {(panel) => {
          const ctx = createPanelRenderContext(panel);
          const ownerLeaf = () => findLeafContainingPanel(getVisibleRoot(), panel().id);
          const rect = () => {
            if (isSinglePaneLayout()) return { left: 0, top: 0, width: 1, height: 1 };
            const leaf = ownerLeaf();
            if (!leaf) return { left: 0, top: 0, width: 1, height: 1 };
            const drag = getTabDragState();
            const preview = drag?.preview;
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
            const drag = getTabDragState();
            const preview = drag?.preview;
            if (preview?.leafRects && !preview.leafRects[leaf.id]) return false;
            return leaf.activeTabId === panel().id && getMainPageId() === null &&
              !(preview?.hideSourceLeaf && drag?.sourceLeafId === leaf.id);
          };
          const headerVisible = () => {
            if (!isCompactLayout()) return true;
            const hide = getPanelContribution(panel().kind)?.hideCompactHeader?.(ctx);
            return hide !== true;
          };
          const headerOffset = () => headerVisible() ? PANE_HEADER_HEIGHT + 1 : 0;

          return (
            <View
              class="flex-col min-w-0 min-h-0"
              style={{
                position: "absolute",
                left: `${rect().left * 100}%`,
                top: `${rect().top * 100}%`,
                width: `${rect().width * 100}%`,
                height: `${rect().height * 100}%`,
                display: visible() ? "flex" : "none",
                pointerEvents: "box-none",
              }}
            >
              <View style={{ height: headerOffset(), flexShrink: 0, pointerEvents: "none" }} />
              <View
                testID={`retained-panel-${panel().id}`}
                class="flex-1 flex-col min-w-0 min-h-0 overflow-hidden rounded-b-[11px]"
                style={{ marginLeft: 1, marginRight: 1, marginBottom: 1 }}
              >
                <FocusBoundary resource={panel().id} class="flex-1 flex-col min-w-0 min-h-0">
                  {renderPluginPanel(panel().kind, ctx)}
                </FocusBoundary>
              </View>
            </View>
          );
        }}
      </Each>
    </View>
  );
}
