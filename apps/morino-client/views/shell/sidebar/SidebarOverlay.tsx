import { BrandLogo, Icon, LAYOUT, MOTION, RESPONSIVE, TYPE } from "@morino/kit";
import {
  cleanup,
  createAnimatedValue,
  Easing,
  effect,
  reduceMotion,
  safeArea,
  Text,
  token,
  View,
  windowSize,
} from "nsh";
import { SettingsSidebar, Sidebar } from "@/shell/sidebar/Sidebar";
import {
  dismissSidebarOverlay,
  finishSidebarOverlayCloseImmediately,
  isSidebarOverlayClosing,
  isSidebarOpen,
  isSettingsOpen,
  sidebarDisplayWidth,
  t,
} from "@/state";

const DRAWER_SPRING = { stiffness: 360, damping: 36 };
const DISMISS_VELOCITY_THRESHOLD = -550;
const DISMISS_DISTANCE_RATIO = 0.25;

/** Sliding overlay/fullscreen sidebar layer driven natively by AnimatedValue. */
export function SidebarOverlay(props: { fullscreen?: boolean }) {
  const slide = () =>
    props.fullscreen
      ? Math.max(1, windowSize().width)
      : Math.max(1, sidebarDisplayWidth() + LAYOUT.canvasInset);
  const initialX = reduceMotion() ? 0 : -slide();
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
    const width = Math.max(1, slide());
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
    const open = isSidebarOpen();
    const closing = isSidebarOverlayClosing();
    const width = slide();
    if (!open && !closing) return;
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    if (reduceMotion()) {
      stopAnimations();
      gestureClosing = false;
      currentTx = closing ? -width : 0;
      tx.set(currentTx);
      scrim.set(closing ? 0 : 1);
      return;
    }
    if (first) {
      first = false;
      if (closing) return;
      timer = setTimeout(() => {
        timer = null;
        if (dragging || isSidebarOverlayClosing()) return;
        animateTo(0, 1, { spring: DRAWER_SPRING });
      }, 16);
      return;
    }
    if (closing) {
      if (gestureClosing) return;
      animateTo(-width, 0, {
        duration: MOTION.drawerExitMs,
        onDone: () => finishSidebarOverlayCloseImmediately(),
      });
    } else if (open && !dragging) {
      gestureClosing = false;
      animateTo(0, 1, { spring: DRAWER_SPRING });
    }
  });

  const panelId = () => props.fullscreen ? "sidebar-fullscreen-panel" : "sidebar-overlay-panel";

  return (
    <View
      class="absolute inset-0 flex-row"
      style={{ pointerEvents: isSidebarOverlayClosing() ? "none" : "auto" }}
    >
      <View
        testID={props.fullscreen ? "sidebar-fullscreen-scrim" : "sidebar-overlay-scrim"}
        class="absolute inset-0 bg-black/25"
        style={{
          zIndex: 25,
          opacity: scrim,
          pointerEvents: isSidebarOverlayClosing() ? "none" : "auto",
        }}
        onPress={() => dismissSidebarOverlay()}
      />
      <View
        testID={panelId()}
        class={`absolute left-0 top-0 bottom-0 bg-shell border-r border-border/50 shadow-lg ${props.fullscreen ? "flex-col" : "flex-row"}`}
        style={{
          zIndex: 30,
          width: props.fullscreen ? "100%" : sidebarDisplayWidth(),
          pointerEvents: isSidebarOverlayClosing() ? "none" : "auto",
          transform: [{ translateX: tx }],
        }}
        onMoveShouldSetResponderCapture={(_: unknown, g: { dx: number; dy: number }) =>
          !isSidebarOverlayClosing()
          && !gestureClosing
          && g.dx < -10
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
          const next = Math.max(-width, Math.min(0, dragOriginX + (e.pageX - grantPageX)));
          currentTx = next;
          tx.set(next);
          scrim.set(Math.max(0, Math.min(1, 1 + next / width)));
        }}
        onResponderRelease={() => {
          if (!dragging) return;
          dragging = false;
          const width = slide();
          const releaseVelocity = Date.now() - lastMoveTime > 90 ? 0 : velocityX;
          if (-currentTx > width * DISMISS_DISTANCE_RATIO || releaseVelocity < DISMISS_VELOCITY_THRESHOLD) {
            gestureClosing = true;
            const v = Math.max(-2800, Math.min(0, releaseVelocity));
            animateTo(-width, 0, {
              spring: { ...DRAWER_SPRING, velocity: v },
              onDone: () => finishSidebarOverlayCloseImmediately(),
            });
            dismissSidebarOverlay();
          } else {
            const v = Math.max(-1800, Math.min(1800, releaseVelocity));
            animateTo(0, 1, { spring: { ...DRAWER_SPRING, velocity: v } });
          }
        }}
        onResponderTerminate={() => {
          if (!dragging) return;
          dragging = false;
          if (!gestureClosing && !isSidebarOverlayClosing()) {
            animateTo(0, 1, { spring: DRAWER_SPRING });
          }
        }}
      >
        {props.fullscreen ? (
          <>
            <View
              class="flex-row items-center justify-between pl-4 pr-2.5 pb-3 flex-none"
              style={{ paddingTop: Math.max(16, safeArea().top + 10) }}
            >
              <View class="flex-row items-center gap-2.5">
                <BrandLogo size={RESPONSIVE.mobileBrandHeaderLogo} />
                <Text class={`${TYPE.display} font-semibold text-foreground`}>Morino</Text>
              </View>
              <View
                testID="mobile-sidebar-close"
                accessibilityLabel={t("shell-hide-sidebar")}
                class="h-11 w-11 items-center justify-center rounded-full hover:bg-glass-fill-hover"
                onPress={() => dismissSidebarOverlay()}
              >
                <Icon name="close" size={17} tintColor={token("icon")} />
              </View>
            </View>
            <Sidebar />
          </>
        ) : (
          <If when={isSettingsOpen()} else={<Sidebar />}>
            <SettingsSidebar />
          </If>
        )}
      </View>
    </View>
  );
}
