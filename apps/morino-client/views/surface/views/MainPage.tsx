import { Card } from "@morino/kit";
import type { PanelInstance } from "@morino/sdk";
import { CorePanelHost } from "morino-client/native";
import { View } from "nsh";
import { getMainPageKinds, getPanelOwner, getPanelSpec, renderPluginPanel } from "@/plugins/registry";
import { isCompactLayout, workspace } from "@/state";
import { getMainPageId, createPanelRenderContext } from "@/surface/store";

/**
 * Mounts the core Settings page and any plugin-provided MainPage inside the
 * surface lane, matching Rust `SurfaceSlot::MainPage`.
 */
export function MainPage() {
  const activeKind = () => getMainPageId();
  const surfaceClass = () =>
    `flex-1 flex-col min-w-0 min-h-0 overflow-hidden ${
      isCompactLayout() ? "rounded-t-[20px] rounded-b-none" : "shadow-sm border-border/45"
    }`;
  return (
    <>
      <View
        testID="main-page-settings"
        class="flex-1 flex-row min-w-0 min-h-0"
        style={{ display: activeKind() === "settings" ? "flex" : "none", pointerEvents: "box-none" }}
      >
        <Card
          testID="main-page-surface-settings"
          surface="pane"
          class={surfaceClass()}
        >
          <CorePanelHost kind="morino.settings" resourceKey="main" />
        </Card>
      </View>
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
              <Card
                testID={`main-page-surface-${panelKind}`}
                surface="pane"
                class={surfaceClass()}
              >
                {panelContent}
              </Card>
            </View>
          );
        }}
      </Each>
    </>
  );
}
