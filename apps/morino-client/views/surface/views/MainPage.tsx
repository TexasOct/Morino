import type { PanelInstance } from "@morino/sdk";
import { View } from "nsh";
import { getMainPageKinds, getPanelOwner, getPanelSpec, renderPluginPanel } from "@/plugins/registry";
import { isCompactLayout, workspace } from "@/state";
import { createPanelRenderContext, getMainPageId } from "@/surface/store";

/**
 * Mounts the active MainPage provider (Settings or any other plugin main page)
 * inside the surface lane, using the same panel context as Rust `SurfaceSlot::MainPage`.
 */
export function MainPage() {
  const activeKind = () => getMainPageId();
  return (
    <Each of={getMainPageKinds()} key={(kind) => kind}>
      {(kind) => {
        const panelKind = kind();
        const instance = (): PanelInstance => ({
          id: `main:${kind()}`,
          resourceKey: `main:${kind()}`,
          kind: kind(),
          pluginId: getPanelOwner(kind()) ?? kind(),
          title: getPanelSpec(kind())?.title ?? kind(),
          workspaceKey: workspace().selectedWorkspaceKey ?? null,
          mountMode: "inline",
          dirty: false,
          status: "idle",
        });
        const panelContent = renderPluginPanel(panelKind, createPanelRenderContext(instance));
        const active = () => activeKind() === kind();
        return (
          <View
            testID={`main-page-${kind()}`}
            class="flex-1 flex-row min-w-0 min-h-0"
            style={{ display: active() ? "flex" : "none", pointerEvents: "box-none" }}
          >
            <View
              testID={`main-page-surface-${panelKind}`}
              class={`flex-1 flex-col min-w-0 min-h-0 overflow-hidden bg-pane ${
                isCompactLayout() ? "rounded-t-[20px]" : "rounded-[12px] shadow-sm"
              }`}
            >
              {panelContent}
            </View>
          </View>
        );
      }}
    </Each>
  );
}
