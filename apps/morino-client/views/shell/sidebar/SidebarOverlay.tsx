import { BrandLogo, Icon, LAYOUT, MOTION, RESPONSIVE, TYPE } from "@morino/kit";
import { cleanup, effect, reduceMotion, safeArea, signal, Text, token, View } from "nsh";
import { SettingsSidebar, Sidebar } from "@/shell/sidebar/Sidebar";
import {
  dismissSidebarOverlay,
  t,
  isSidebarOverlayClosing,
  isSidebarOpen,
  isSettingsOpen,
  sidebarDisplayWidth,
} from "@/state";

/** Sliding overlay/fullscreen sidebar layer matching Rust drawer enter/exit motion. */
export function SidebarOverlay(props: { fullscreen?: boolean }) {
  const slide = () => sidebarDisplayWidth() + LAYOUT.canvasInset;
  const offsetX = signal(-slide());
  const scrimOpacity = signal(0);
  const animating = signal(false);
  const dragging = signal(false);
  let timer: ReturnType<typeof setTimeout> | null = null;
  let first = true;
  let startX = 0;
  cleanup(() => {
    if (timer !== null) clearTimeout(timer);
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
      queueMicrotask(() => {
        offsetX.set(closing ? -width : 0);
        scrimOpacity.set(closing ? 0 : 1);
        animating.set(false);
      });
      return;
    }
    if (first) {
      first = false;
      if (closing) return;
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
        offsetX.set(-width);
        scrimOpacity.set(0);
      } else if (open) {
        offsetX.set(0);
        scrimOpacity.set(1);
      }
    });
  });

  const duration = () => isSidebarOverlayClosing() ? MOTION.drawerExitMs : MOTION.drawerEnterMs;
  const transition = () =>
    `${animating() && !dragging() ? "transform" : "none"} ${duration()}ms cubic-bezier(0.22, 1, 0.36, 1), opacity ${duration()}ms ease-out`;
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
          opacity: scrimOpacity(),
          pointerEvents: isSidebarOverlayClosing() ? "none" : "auto",
          transitionProperty: "opacity",
          transitionDuration: `${duration()}ms`,
          transitionTimingFunction: "ease-out",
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
          transform: [{ translateX: offsetX() }],
          transitionProperty: dragging() ? "none" : "transform, opacity",
          transitionDuration: `${duration()}ms`,
          transitionTimingFunction: "cubic-bezier(0.22, 1, 0.36, 1)",
        }}
        onStartShouldSetResponder={() => !isSidebarOverlayClosing()}
        onResponderGrant={(e: { pageX: number }) => {
          startX = e.pageX;
          dragging.set(true);
        }}
        onResponderMove={(e: { pageX: number }) => {
          if (!dragging()) return;
          const width = Math.max(1, slide());
          offsetX.set(Math.max(-width, Math.min(0, e.pageX - startX)));
          scrimOpacity.set(Math.max(0, 1 - Math.abs(offsetX()) / width));
        }}
        onResponderRelease={() => {
          dragging.set(false);
          if (-offsetX() > slide() * 0.25) {
            dismissSidebarOverlay();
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
        {props.fullscreen ? (
          <>
            <View
              class="flex-row items-center justify-between pl-4 pr-2 pb-1 flex-none"
              style={{ paddingTop: Math.max(12, safeArea().top + 6) }}
            >
              <View class="flex-row items-center gap-2.5">
                <BrandLogo size={RESPONSIVE.mobileBrandHeaderLogo} />
                <Text class={`${TYPE.display} font-semibold text-foreground`}>Morino</Text>
              </View>
              <View
                testID="mobile-sidebar-close"
                accessibilityLabel={t("shell-hide-sidebar")}
                class="h-10 w-10 items-center justify-center rounded-full hover:bg-glass-fill-hover"
                onPress={() => dismissSidebarOverlay()}
              >
                <Icon name="close" size={16} tintColor={token("muted-foreground")} />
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
