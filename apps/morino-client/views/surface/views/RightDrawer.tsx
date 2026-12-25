import { TYPE } from "@morino/kit";
import { Badge, Card, Icon, LAYOUT, MOTION_CLASS, type IconName } from "@morino/kit";
import { computed, Scroll, Text, token, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { dispatch } from "@/host/actions";
import { getHostContext } from "@/host/context";
import {
  getDrawerSpecs,
  getPluginDiagnostics,
  getRegisteredPlugins,
  renderPluginDrawer,
} from "@/plugins/registry";
import {
  activeWorkspace,
  getDrawerGeometry,
  isCompactLayout,
  t,
  workspace,
} from "@/state";
import { getActiveDrawerId } from "@/surface/store";
import { animateTabIndicator } from "@/surface/motion";
import { ResizeGrip } from "@/surface/views/ResizeGrip";
import { isSurfaceBlocked } from "@/surface/guards/gates";

function connectionPhaseLabel(): string {
  const phase = workspace().linkPhase;
  if (workspace().connected) return t("terminal-agent-connected");
  if (phase === "connecting" || phase === "reconnecting") return t("shell-reconnecting");
  if (phase === "syncing") return t("shell-syncing");
  if (phase === "disconnected" || phase === "unsupported") return t("shell-not-connected");
  return phase;
}

function InspectorBody() {
  const plugins = computed(() => getRegisteredPlugins());
  const diagnostics = computed(() => getPluginDiagnostics());

  return (
    <Scroll testID="inspector-body" class="flex-1 min-w-0 min-h-0" scrollbar={false} contentClass="p-3 gap-3">
      <View class="flex-row items-center justify-between gap-2">
        <Text class={`${TYPE.secondary} font-medium text-muted-foreground`}>{t("shell-workspace-details")}</Text>
        <Badge
          dot
          tone={workspace().connected ? "done" : "running"}
          label={connectionPhaseLabel()}
        />
      </View>
      <Text class={`${TYPE.small} text-muted-foreground`}>
        {`${workspace().linkPhase} · ${workspace().status}`}
      </Text>

      <View class="h-px bg-border/45" />

      <View class="gap-2">
        <View class="flex-row items-center justify-between">
          <Text class={`${TYPE.workspaceMetadata} font-semibold text-foreground`}>{t("shell-show-inspector")}</Text>
          <View testID="inspector-plugin-count"><Badge tone="done" label={String(plugins().length)} /></View>
        </View>
        <Each of={plugins()} key={(m) => m.id}>
          {(m) => (
            <View class="rounded-[8px] bg-inset p-2.5 gap-1.5 border border-border/40">
              <View class="flex-row items-center justify-between">
                <Text class={`${TYPE.small} font-medium text-foreground`}>{m().name}</Text>
                <Badge
                  tone={m().rustBackendId ? "idle" : "done"}
                  label={m().rustBackendId ?? "tsx"}
                />
              </View>
              <If when={m().capabilities.length > 0}>
                <View class="flex-row flex-wrap gap-1">
                  <Each of={m().capabilities} key={(cap) => cap}>
                    {(cap) => (
                      <Text class={`${TYPE.caption} text-muted-foreground bg-pane px-2 py-0.5 rounded-full border border-border/30`}>
                        {cap()}
                      </Text>
                    )}
                  </Each>
                </View>
              </If>
            </View>
          )}
        </Each>
      </View>

      <If when={diagnostics().length > 0}>
        <View class="gap-1.5">
          <Text class={`${TYPE.secondary} font-semibold text-destructive`}>{t("navigator-status-error")}</Text>
          <Each of={diagnostics()} key={(d) => `${d.pluginId}:${d.message}`}>
            {(d) => (
              <Card surface="inset" class="p-2 border-destructive/40">
                <Text class={`${TYPE.secondary} text-destructive`}>{d().message}</Text>
              </Card>
            )}
          </Each>
        </View>
      </If>
    </Scroll>
  );
}

function DrawerResizeGrip() {
  return (
    <ResizeGrip
      testID="drawer-resize-grip"
      label={t("shell-resize-inspector")}
      axis="x"
      invert={true}
      value={() => getDrawerGeometry().width}
      min={() => getDrawerGeometry().minWidth}
      max={() => getDrawerGeometry().maxWidth}
      step={10}
      disabled={isSurfaceBlocked()}
      onChange={(width) => void dispatch({ type: "ResizeDrawer", width })}
      class="absolute top-0 bottom-0"
      style={{ left: -6, width: 9 }}
    />
  );
}

/** Right drawer rendering the host Inspector and ordered plugin-contributed drawers. */
export function RightDrawer() {
  const drawerSpecs = computed(() => getDrawerSpecs());
  const selectedId = computed(() => getActiveDrawerId());
  const activePluginDrawers = computed(() => {
    const id = selectedId();
    if (id === "inspector") return [];
    return drawerSpecs().filter((spec) => spec.id === id);
  });
  const geometry = () => getDrawerGeometry();

  return (
    <Card
      testID="right-drawer"
      surface="pane"
      class="h-full flex-col p-0 gap-0 overflow-hidden border-border/45 shadow-sm"
      style={{ width: geometry().width, position: "relative" }}
    >
      <If when={geometry().mode === "docked" && geometry().mounted}>
        <DrawerResizeGrip />
      </If>
      <View
        class="flex-col flex-none"
        style={{ height: LAYOUT.paneHeaderHeight }}
      >
        <View
          class="flex-row flex-1 min-h-0 items-center"
          style={{ paddingLeft: 10, paddingRight: 10, gap: 6 }}
        >
          <View
            class="flex-1 flex-row items-stretch min-w-0 rounded-full border border-border/40 bg-inset/75"
            style={{ padding: 2.5, gap: 2 }}
          >
            <Each of={drawerSpecs()} key={(spec) => spec.id}>
              {(spec) => (
                <BaseButton
                  testID={`drawer-tab-${spec().id}`}
                  selected={selectedId() === spec().id}
                  onPress={() => {
                    if (selectedId() !== spec().id) animateTabIndicator();
                    void dispatch({ type: "ShowDrawer", drawerId: spec().id });
                  }}
                  class={`flex-1 min-w-0 flex-row items-center justify-center rounded-full ${MOTION_CLASS.button} ${
                    selectedId() === spec().id ? "bg-selected-row shadow-sm" : "hover:bg-hover/60"
                  }`}
                  style={{ height: 26, paddingLeft: 8, paddingRight: 8, gap: 6 }}
                >
                  <Icon
                    name={(spec().icon ?? "stack") as IconName}
                    size={14}
                    tintColor={token(
                      selectedId() === spec().id ? "foreground" : "muted-foreground",
                    )}
                  />
                  <Text
                    class={`${TYPE.segmented} truncate ${
                      selectedId() === spec().id
                        ? "font-medium text-foreground"
                        : "text-muted-foreground"
                    }`}
                    style={{ lineHeight: 18, numberOfLines: 1 }}
                  >
                    {spec().title}
                  </Text>
                </BaseButton>
              )}
            </Each>
          </View>
          <BaseButton
            testID="drawer-tab-inspector"
            selected={selectedId() === "inspector"}
            accessibilityLabel={t("shell-show-inspector")}
            onPress={() => {
              if (selectedId() !== "inspector") animateTabIndicator();
              void dispatch({ type: "ShowDrawer", drawerId: "inspector" });
            }}
            class={`items-center justify-center rounded-full ${MOTION_CLASS.iconButton} ${
              selectedId() === "inspector" ? "bg-selected-row shadow-sm" : "hover:bg-hover/60"
            }`}
            style={{ width: 28, height: 28 }}
          >
            <Icon
              name="info-circle"
              size={14}
              tintColor={token(selectedId() === "inspector" ? "foreground" : "muted-foreground")}
            />
          </BaseButton>
          <If when={isCompactLayout()}>
            <BaseButton
              testID="drawer-sheet-close"
              accessibilityLabel={t("workspace-close-tab")}
              onPress={() => void dispatch({ type: "CloseDrawer" })}
              class={`items-center justify-center rounded-full hover:bg-hover/70 ${MOTION_CLASS.iconButton}`}
              style={{ width: 28, height: 28, marginRight: -2 }}
            >
              <Icon name="close" size={14} tintColor={token("muted-foreground")} />
            </BaseButton>
          </If>
        </View>
        <View class="w-full flex-none h-px" />
      </View>

      <If
        when={selectedId() === "inspector"}
        else={
          <View class="flex-1 flex-col min-w-0 min-h-0 overflow-hidden">
            <Each of={activePluginDrawers()} key={(spec) => spec.id}>
              {(spec) =>
                renderPluginDrawer(spec().id, {
                  host: getHostContext(),
                  workspace: () => activeWorkspace(),
                  openPanel: (kind: string) => {
                    void dispatch({ type: "OpenPanel", kind, placement: "reuseOrActive" });
                  },
                })
              }
            </Each>
          </View>
        }
      >
        <InspectorBody />
      </If>
    </Card>
  );
}
