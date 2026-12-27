import {
  Badge,
  Card,
  GLASS_CLASS,
  glassLiftedShadow,
  glassShadow,
  Icon,
  ICON_SIZE,
  IconButton,
  LAYOUT,
  MOTION,
  MOTION_CLASS,
  TYPE,
  type IconName,
} from "@morino/kit";
import { cleanup, computed, effect, reduceMotion, safeArea, Scroll, signal, Text, token, View } from "nsh";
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
  isDrawerClosing,
  isDrawerOpen,
  t,
  workspace,
} from "@/state";
import { getActiveDrawerId } from "@/surface/store";
import { animateTabIndicator } from "@/surface/motion";
import { ResizeGrip } from "@/surface/views/ResizeGrip";
import { isSurfaceBlocked } from "@/surface/guards/gates";

function connectionPhaseLabel(): string {
  const phase = workspace().linkPhase;
  if (workspace().connected) return t("shell-status-live");
  if (phase === "connecting" || phase === "reconnecting") return t("shell-reconnecting");
  if (phase === "syncing") return t("shell-syncing");
  if (phase === "disconnected" || phase === "unsupported") return t("shell-not-connected");
  return phase;
}

function InspectorBody() {
  const plugins = computed(() => getRegisteredPlugins());
  const diagnostics = computed(() => getPluginDiagnostics());

  return (
    <Scroll
      testID="inspector-body"
      class="flex-1 min-w-0 min-h-0"
      scrollbar={false}
      contentClass="p-3 gap-3"
      contentStyle={isCompactLayout() ? { paddingBottom: Math.max(16, safeArea().bottom + 12) } : undefined}
    >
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
      class={`h-full flex-col p-0 gap-0 overflow-hidden ${
        isCompactLayout()
          ? "rounded-none border-0 shadow-none"
          : "shadow-sm border-border/45"
      }`}
      style={{
        width: isCompactLayout() ? "100%" : geometry().width,
        position: "relative",
        paddingTop: isCompactLayout() ? Math.max(12, safeArea().top + 6) : 0,
        paddingBottom: 0,
      }}
    >
      <If when={geometry().mode === "docked" && geometry().mounted}>
        <DrawerResizeGrip />
      </If>
      <View
        class="flex-col flex-none"
        style={{ height: isCompactLayout() ? 52 : LAYOUT.paneHeaderHeight }}
      >
        <View
          class="flex-row flex-1 min-h-0 items-center"
          style={{
            paddingLeft: isCompactLayout() ? 16 : 10,
            paddingRight: isCompactLayout() ? 16 : 10,
            gap: isCompactLayout() ? 8 : 6,
          }}
        >
          <View
            class={`flex-1 flex-row items-stretch min-w-0 ${GLASS_CLASS.track}`}
            style={{ padding: 2.5, gap: 2, boxShadow: glassShadow() }}
          >
            <Each of={drawerSpecs()} key={(spec) => spec.id}>
              {(spec) => {
                const active = () => selectedId() === spec().id;
                return (
                  <BaseButton
                    testID={`drawer-tab-${spec().id}`}
                    selected={active()}
                    onPress={() => {
                      if (!active()) animateTabIndicator();
                      void dispatch({ type: "ShowDrawer", drawerId: spec().id });
                    }}
                    class={`flex-1 min-w-0 flex-row items-center justify-center rounded-full ${MOTION_CLASS.button} ${
                      active() ? GLASS_CLASS.liftedPill : "hover:bg-glass-fill"
                    }`}
                    style={{
                      height: isCompactLayout() ? 38 : 26,
                      paddingLeft: 8,
                      paddingRight: 8,
                      gap: 6,
                      boxShadow: active() ? glassLiftedShadow() : undefined,
                    }}
                  >
                    <Icon
                      name={(spec().icon ?? "stack") as IconName}
                      size={ICON_SIZE.sm()}
                      tintColor={token(active() ? "foreground" : "muted-foreground")}
                    />
                    <If when={!isCompactLayout() || active()}>
                      <Text
                        class={`${TYPE.segmented} truncate ${
                          active()
                            ? "font-medium text-foreground"
                            : "text-muted-foreground"
                        }`}
                        style={{ lineHeight: 18, numberOfLines: 1 }}
                      >
                        {spec().title}
                      </Text>
                    </If>
                  </BaseButton>
                );
              }}
            </Each>
          </View>
          <If when={!isCompactLayout()}>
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
          </If>
          <If when={isCompactLayout()}>
            <IconButton
              testID="drawer-sheet-close"
              icon="close"
              size="lg"
              tone="muted"
              label={t("workspace-close-tab")}
              onPress={() => void dispatch({ type: "CloseDrawer" })}
            />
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

/** Sliding overlay or fullscreen right drawer layer for non-docked viewports. */
export function OverlayDrawerLayer(props: { fullscreen?: boolean }) {
  const slide = () => getDrawerGeometry().width + (props.fullscreen || isCompactLayout() ? 0 : LAYOUT.canvasInset);
  const offsetX = signal(slide());
  const scrimOpacity = signal(0);
  const animating = signal(false);
  const dragging = signal(false);
  let dragStartX = 0;
  let dragStartTime = 0;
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
  const content = (
    <>
      <View
        testID="drawer-overlay-scrim"
        class="absolute inset-0 bg-black/20"
        style={{
          zIndex: props.fullscreen ? 25 : 20,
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
        class={`flex-col ${props.fullscreen ? "" : "shadow-lg"}`}
        style={{
          position: "absolute",
          left: props.fullscreen ? 0 : undefined,
          right: props.fullscreen || isCompactLayout() ? 0 : LAYOUT.canvasInset,
          top: 0,
          bottom: props.fullscreen || isCompactLayout() ? 0 : LAYOUT.canvasInset,
          width: props.fullscreen ? "100%" : getDrawerGeometry().width,
          zIndex: props.fullscreen ? 30 : 25,
          pointerEvents: isDrawerClosing() ? "none" : "auto",
          transform: [{ translateX: offsetX() }],
          transitionProperty: animating() && !dragging() ? "transform" : "none",
          transitionDuration: `${duration()}ms`,
          transitionTimingFunction: "cubic-bezier(0.22, 1, 0.36, 1)",
        }}
        onStartShouldSetResponder={() => (Boolean(props.fullscreen) || isCompactLayout()) && !isDrawerClosing()}
        onResponderGrant={(e: { pageX: number }) => {
          dragStartX = e.pageX;
          dragStartTime = Date.now();
          dragging.set(true);
        }}
        onResponderMove={(e: { pageX: number }) => {
          if (!dragging()) return;
          const dx = Math.max(0, e.pageX - dragStartX);
          const width = Math.max(1, slide());
          offsetX.set(dx);
          scrimOpacity.set(Math.max(0, 1 - dx / width));
        }}
        onResponderRelease={() => {
          dragging.set(false);
          const dt = Math.max(1, Date.now() - dragStartTime);
          const velocity = (offsetX() / dt) * 1000;
          if (offsetX() > 55 || velocity > 600) {
            void dispatch({ type: "CloseDrawer" });
          } else {
            animating.set(true);
            offsetX.set(0);
            scrimOpacity.set(1);
          }
        }}
        onResponderTerminate={() => {
          dragging.set(false);
          animating.set(true);
          offsetX.set(0);
          scrimOpacity.set(1);
        }}
      >
        <RightDrawer />
      </View>
    </>
  );

  if (props.fullscreen) {
    return (
      <View
        class="absolute inset-0"
        style={{
          zIndex: 30,
          pointerEvents: isDrawerClosing() ? "none" : "auto",
        }}
      >
        {content}
      </View>
    );
  }
  return content;
}
