import {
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
import {
  cleanup,
  computed,
  createAnimatedValue,
  Easing,
  effect,
  reduceMotion,
  safeArea,
  Text,
  token,
  View,
} from "nsh";
import { Button as BaseButton } from "nsh/base";
import { dispatch } from "@/host/actions";
import { getHostContext } from "@/host/context";
import {
  getDrawerSpecs,
  renderPluginDrawer,
} from "@/plugins/registry";
import {
  activeWorkspace,
  getDrawerGeometry,
  isCompactLayout,
  isDrawerClosing,
  isDrawerOpen,
  t,
} from "@/state";
import { getActiveDrawerId } from "@/surface/store";
import { animateTabIndicator } from "@/surface/motion";
import { ResizeGrip } from "@/surface/views/ResizeGrip";
import { isSurfaceBlocked } from "@/surface/guards/gates";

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

/** Right drawer rendering ordered plugin-contributed drawers. */
export function RightDrawer(props?: { overlay?: boolean }) {
  const drawerSpecs = computed(() => getDrawerSpecs());
  const selectedId = computed(() => getActiveDrawerId());
  const activePluginDrawers = computed(() => {
    const specs = drawerSpecs();
    const id = selectedId();
    const matched = specs.filter((spec) => spec.id === id);
    if (matched.length > 0) return matched;
    return specs.length > 0 ? [specs[0]] : [];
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
        backdropFilter: props?.overlay && !isCompactLayout() ? "blur(24px)" : undefined,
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
                      tintColor={token("icon")}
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
    </Card>
  );
}

const DRAWER_SPRING = { stiffness: 360, damping: 36 };
const DISMISS_VELOCITY_THRESHOLD = 550;
const DISMISS_DISTANCE_RATIO = 0.25;

/** Sliding overlay or fullscreen right drawer layer driven natively by AnimatedValue. */
export function OverlayDrawerLayer(props: { fullscreen?: boolean }) {
  const slide = () =>
    Math.max(
      1,
      getDrawerGeometry().width
        + (props.fullscreen || isCompactLayout() ? 0 : LAYOUT.canvasInset),
    );
  const initialX = reduceMotion() ? 0 : slide();
  const initialScrim = reduceMotion() ? 1 : 0;
  const tx = createAnimatedValue(initialX);
  const scrim = createAnimatedValue(initialScrim);

  let currentTx = initialX;
  let dragging = false;
  let gestureClosing = false;
  let movedSinceGrant = false;
  let animSeq = 0;
  let grantPageX = 0;
  let dragOriginX = 0;
  let lastPageX = 0;
  let lastMoveTime = 0;
  let velocityX = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let first = true;

  const stopAnimations = () => {
    animSeq += 1;
    void tx.stop();
    void scrim.stop();
  };

  const animateTo = (
    targetX: number,
    targetScrim: number,
    opts: {
      spring?: { stiffness: number; damping: number; velocity?: number };
      duration?: number;
      onDone?: () => void;
    },
  ) => {
    animSeq += 1;
    const seq = animSeq;
    const width = slide();
    const ratio = Math.max(0.35, Math.min(1, Math.abs(targetX - currentTx) / width));
    const scrimDuration = opts.duration ?? Math.max(80, Math.min(260, Math.round(MOTION.drawerExitMs * ratio)));
    const txAnim = opts.spring
      ? tx.spring(targetX, opts.spring)
      : tx.timing(targetX, {
          duration: opts.duration ?? MOTION.drawerExitMs,
          easing: Easing.out(Easing.cubic),
        });
    const scrimAnim = scrim.timing(targetScrim, {
      duration: scrimDuration,
      easing: Easing.out(Easing.cubic),
    });
    void Promise.all([txAnim, scrimAnim]).then(() => {
      if (seq !== animSeq) return;
      currentTx = targetX;
      opts.onDone?.();
    });
  };

  cleanup(() => {
    animSeq += 1;
    if (timer !== null) clearTimeout(timer);
    void tx.stop();
    void scrim.stop();
  });

  effect(() => {
    const open = isDrawerOpen();
    const closing = isDrawerClosing();
    const width = slide();
    if (!open && !closing) return;
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    if (reduceMotion()) {
      stopAnimations();
      gestureClosing = false;
      currentTx = closing ? width : 0;
      tx.set(currentTx);
      scrim.set(closing ? 0 : 1);
      return;
    }
    if (first) {
      first = false;
      if (closing) return;
      timer = setTimeout(() => {
        timer = null;
        if (dragging || isDrawerClosing()) return;
        animateTo(0, 1, { spring: DRAWER_SPRING });
      }, 16);
      return;
    }
    if (closing) {
      if (gestureClosing) return;
      animateTo(width, 0, {
        duration: MOTION.drawerExitMs,
        onDone: () => {
          void dispatch({ type: "FinishCloseDrawer" });
        },
      });
    } else if (open && !dragging) {
      gestureClosing = false;
      animateTo(0, 1, { spring: DRAWER_SPRING });
    }
  });

  const content = (
    <>
      <View
        testID="drawer-overlay-scrim"
        class="absolute inset-0 bg-black/20"
        style={{
          zIndex: props.fullscreen ? 25 : 20,
          opacity: scrim,
          pointerEvents: isDrawerClosing() ? "none" : "auto",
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
          transform: [{ translateX: tx }],
        }}
        onMoveShouldSetResponderCapture={(_: unknown, g: { dx: number; dy: number }) =>
          (Boolean(props.fullscreen) || isCompactLayout())
          && !isDrawerClosing()
          && !gestureClosing
          && g.dx > 10
          && Math.abs(g.dx) > Math.abs(g.dy) * 1.25}
        onResponderGrant={(e: { pageX: number }) => {
          animSeq += 1;
          void scrim.stop();
          dragging = true;
          movedSinceGrant = false;
          grantPageX = e.pageX;
          dragOriginX = currentTx;
          lastPageX = e.pageX;
          lastMoveTime = Date.now();
          velocityX = 0;
          void tx.stop().then(({ value }) => {
            if (dragging && !movedSinceGrant && Number.isFinite(value)) {
              dragOriginX = value;
              currentTx = value;
            }
          });
        }}
        onResponderMove={(e: { pageX: number }) => {
          if (!dragging) return;
          movedSinceGrant = true;
          const now = Date.now();
          const dt = now - lastMoveTime;
          if (dt > 0 && dt < 200) {
            const instV = ((e.pageX - lastPageX) / dt) * 1000;
            velocityX = velocityX * 0.4 + instV * 0.6;
            lastPageX = e.pageX;
            lastMoveTime = now;
          }
          const width = slide();
          const next = Math.max(0, Math.min(width, dragOriginX + (e.pageX - grantPageX)));
          currentTx = next;
          tx.set(next);
          scrim.set(Math.max(0, Math.min(1, 1 - next / width)));
        }}
        onResponderRelease={() => {
          if (!dragging) return;
          dragging = false;
          const width = slide();
          const releaseVelocity = Date.now() - lastMoveTime > 90 ? 0 : velocityX;
          if (currentTx > width * DISMISS_DISTANCE_RATIO || releaseVelocity > DISMISS_VELOCITY_THRESHOLD) {
            gestureClosing = true;
            const v = Math.max(0, Math.min(2800, releaseVelocity));
            animateTo(width, 0, {
              spring: { ...DRAWER_SPRING, velocity: v },
              onDone: () => {
                void dispatch({ type: "FinishCloseDrawer" });
              },
            });
            void dispatch({ type: "CloseDrawer" });
          } else {
            const v = Math.max(-1800, Math.min(1800, releaseVelocity));
            animateTo(0, 1, { spring: { ...DRAWER_SPRING, velocity: v } });
          }
        }}
        onResponderTerminate={() => {
          if (!dragging) return;
          dragging = false;
          if (!gestureClosing && !isDrawerClosing()) {
            animateTo(0, 1, { spring: DRAWER_SPRING });
          }
        }}
      >
        <RightDrawer overlay />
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
