import {
  glassOverlayShadow,
  Icon,
  isTouchCompact,
  LAYOUT,
  MOTION,
  MOTION_CLASS,
  Spinner,
  TYPE,
} from "@morino/kit";
import {
  cleanup,
  colorScheme,
  createAnimatedValue,
  Easing,
  effect,
  reduceMotion,
  safeArea,
  Scroll,
  signal,
  Text,
  token,
  View,
  windowSize,
} from "nsh";
import { Button as BaseButton } from "nsh/base";
import {
  MorinoPreferences,
  type NotificationItemView,
} from "morino-client/native";
import { dispatch } from "@/host/actions";
import { titlebarHeight, usesCustomWindowControls } from "@/host/window";
import { sidebarTooltip } from "@/shell/sidebar/SidebarControls";
import {
  clearRecentNotifications,
  getNotificationCenter,
  isCompactLayout,
  markAllNotificationsRead,
  markNotificationRead,
  openNotificationItem,
  openNotificationSystemSettings,
  requestNotificationPermission,
  t,
  uiTypeStyle,
} from "@/state";
import {
  closeNotificationCenter,
  finishNotificationCenterClose,
  notificationCenterClosing,
  notificationCenterOpen,
} from "@/state/dialogs";
import { isSurfaceBlocked } from "@/surface/guards/gates";
import { acquireOcclusion, releaseOcclusion } from "@/surface/guards/occlusion";

const DRAWER_SPRING = { stiffness: 360, damping: 36 };
const DISMISS_VELOCITY_THRESHOLD = 550;
const DISMISS_DISTANCE_RATIO = 0.25;

function severityIcon(severity: string) {
  if (severity === "error") return "circle-x" as const;
  if (severity === "warning") return "triangle-alert" as const;
  if (severity === "success") return "circle-check" as const;
  return "info" as const;
}

function severityToken(severity: string) {
  if (severity === "error") return "status-error";
  if (severity === "warning") return "status-warning";
  if (severity === "success") return "status-done";
  return "icon";
}

function relativeTime(updatedAtMs: number): string {
  const diffSec = Math.max(0, Math.floor((Date.now() - updatedAtMs) / 1000));
  if (diffSec < 60) return t("time-just-now");
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return `${diffMin}m`;
  const diffHr = Math.floor(diffMin / 60);
  if (diffHr < 24) return `${diffHr}h`;
  return `${Math.floor(diffHr / 24)}d`;
}

function NotificationRow(props: { item: () => NotificationItemView }) {
  const item = props.item;
  const blocked = () => isSurfaceBlocked();
  const isTouch = () => isTouchCompact();
  const hovered = signal(false);
  const actionFocused = signal(false);
  const isPending = () => item().pending;
  const isUnread = () => !item().read && !item().resolved;
  const isResolved = () => item().resolved;
  const showDesktopToggle = () =>
    !isTouch() && !isResolved() && item().hostOnline && (hovered() || actionFocused());
  const contextLine = () => {
    const row = item();
    const parts = [row.hostLabel];
    if (row.workspaceLabel) parts.push(row.workspaceLabel);
    return parts.join(" · ");
  };

  return (
    <View
      testID={`notification-row-${item().key}`}
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={() => hovered.set(false)}
      class={`relative rounded-[10px] border-[0.5px] ${
        item().highlighted
          ? "bg-selected-row border-primary/50"
          : isPending()
            ? "bg-selected-row/75 border-border/70 hover:bg-selected-row"
            : isUnread()
              ? "bg-selected-row/45 border-border/50 hover:bg-selected-row/80"
              : "bg-transparent border-transparent hover:bg-glass-fill-hover"
      } ${isPending() || isUnread() ? "px-3 py-2.5" : "px-3 py-2"} ${MOTION_CLASS.row}`}
      style={{ borderCurve: "continuous" }}
    >
      <BaseButton
        accessibilityLabel={`${item().title} ${item().body}`}
        disabled={blocked()}
        disabledStyle={{ opacity: 1 }}
        onPress={() => {
          const row = item();
          if (row.hostOnline) closeNotificationCenter();
          openNotificationItem(row.backend, row.id);
        }}
        class="w-full flex-row items-start gap-2.5 p-0 bg-transparent text-left justify-start"
      >
        <View
          class="pt-[2px] flex-none"
          style={{ opacity: isResolved() ? 0.72 : item().read ? 0.78 : 1 }}
        >
          <Icon
            name={severityIcon(item().severity)}
            size={isTouch() ? 17 : 15}
            tintColor={token(isResolved() ? "muted-foreground" : severityToken(item().severity))}
          />
        </View>
        <View class="flex-1 min-w-0 flex-col gap-1">
          <View
            class="flex-row items-center gap-1.5 min-w-0"
            style={{ paddingRight: isTouch() && !isResolved() ? 36 : 0 }}
          >
            <If when={isUnread()}>
              <View
                accessibilityLabel={t("notifications-unread-dot")}
                class="w-1.5 h-1.5 rounded-full bg-primary flex-none"
              />
            </If>
            <Text
              class={`flex-1 min-w-0 truncate ${TYPE.workspace} ${
                isResolved() ? "text-foreground/75" : "text-foreground"
              }`}
              style={uiTypeStyle("workspace", {
                fontWeight: isUnread() || isPending() ? 600 : 500,
                numberOfLines: 1,
              })}
            >
              {item().title}
            </Text>
            <Text
              class={`flex-none ${TYPE.micro} text-muted-foreground transition-opacity duration-[130ms] ease-out motion-reduce:transition-none ${
                showDesktopToggle() ? "opacity-0" : "opacity-100"
              }`}
              style={{ fontVariant: ["tabular-nums"] }}
            >
              {relativeTime(item().updatedAtMs)}
            </Text>
          </View>
          <If when={item().body.length > 0}>
            <Text
              class={`${TYPE.small} text-muted-foreground`}
              style={uiTypeStyle("small", {
                numberOfLines: 2,
                opacity: isResolved() ? 0.85 : 1,
              })}
            >
              {item().body}
            </Text>
          </If>
          <View class="flex-row items-center justify-between gap-2 pt-0.5 min-w-0">
            <Text
              class={`flex-1 min-w-0 ${TYPE.micro} text-muted-foreground/80`}
              style={{ numberOfLines: 1 }}
            >
              {contextLine()}
            </Text>
            <If when={!item().hostOnline}>
              <View class="px-1.5 py-0.5 rounded-full bg-muted flex-none">
                <Text class={`${TYPE.micro} text-muted-foreground`}>
                  {t("notifications-host-offline")}
                </Text>
              </View>
            </If>
            <If when={item().hostOnline && isPending()}>
              <View class="px-2 py-0.5 rounded-full bg-primary/12 flex-none">
                <Text class={`${TYPE.micro} font-medium text-primary`}>
                  {t("notifications-action-review")}
                </Text>
              </View>
            </If>
          </View>
        </View>
      </BaseButton>
      <If when={!isResolved()}>
        <BaseButton
          testID={`notification-toggle-read-${item().key}`}
          accessibilityLabel={
            item().read ? t("notifications-mark-unread") : t("notifications-mark-read")
          }
          tooltip={sidebarTooltip(() =>
            item().read ? t("notifications-mark-unread") : t("notifications-mark-read"),
          )}
          disabled={blocked() || !item().hostOnline}
          disabledStyle={{ opacity: !item().hostOnline ? 0.45 : 1 }}
          onFocusIn={() => actionFocused.set(true)}
          onFocusOut={() => actionFocused.set(false)}
          onPress={() => {
            const row = item();
            markNotificationRead(row.backend, row.id, !row.read);
          }}
          class={`absolute flex-row items-center justify-center rounded-full hover:bg-glass-fill-hover ${MOTION_CLASS.iconButton} ${MOTION_CLASS.hoverActions} ${
            isTouch()
              ? "top-2 right-2 w-9 h-9 bg-transparent"
              : "top-1.5 right-2 w-6 h-6 bg-popover border-[0.5px] border-border/60"
          }`}
          style={{
            opacity: isTouch() || hovered() || actionFocused() ? 1 : 0,
          }}
        >
          <Icon
            name={item().read ? "circle-check" : "check"}
            size={isTouch() ? 15 : 13}
            tintColor={token(item().read ? "muted-foreground" : "icon")}
          />
        </BaseButton>
      </If>
    </View>
  );
}

/** Shell-owned right overlay Notification Center drawer (never persisted in layout). */
export function NotificationCenterDrawer(props?: { fullscreen?: boolean }) {
  const isFullscreen = () => Boolean(props?.fullscreen) || isCompactLayout();

  const drawerWidth = () =>
    isFullscreen()
      ? Math.max(1, windowSize().width)
      : Math.min(372, Math.max(320, windowSize().width - 32));
  const slide = () =>
    Math.max(1, drawerWidth() + (isFullscreen() ? 0 : LAYOUT.canvasInset));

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
    const scrimDuration =
      opts.duration ?? Math.max(80, Math.min(260, Math.round(MOTION.drawerExitMs * ratio)));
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
    if (!notificationCenterOpen()) return;
    acquireOcclusion("overlay:notifications");
    return () => {
      releaseOcclusion("overlay:notifications");
    };
  });

  effect(() => {
    const open = notificationCenterOpen();
    const closing = notificationCenterClosing();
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
      if (closing) {
        queueMicrotask(() => {
          if (!notificationCenterOpen()) finishNotificationCenterClose();
        });
      }
      return;
    }
    if (first) {
      first = false;
      if (closing) return;
      timer = setTimeout(() => {
        timer = null;
        if (dragging || !notificationCenterOpen() || notificationCenterClosing()) return;
        animateTo(0, 1, { spring: DRAWER_SPRING });
      }, 16);
      return;
    }
    if (closing) {
      if (gestureClosing) return;
      animateTo(width, 0, {
        duration: MOTION.drawerExitMs,
        onDone: () => {
          if (!notificationCenterOpen()) finishNotificationCenterClose();
        },
      });
    } else if (open && !dragging) {
      gestureClosing = false;
      animateTo(0, 1, { spring: DRAWER_SPRING });
    }
  });

  const center = () => getNotificationCenter();
  const pendingItems = () => center().items.filter((item) => item.pending);
  const recentItems = () => center().items.filter((item) => !item.pending);
  const hasClearableRecent = () =>
    recentItems().some((item) => item.hostOnline || item.id.startsWith("legacy-"));
  const iconButtonSize = () => (isFullscreen() ? "w-11 h-11" : "w-7 h-7");

  return (
    <View
      testID="notification-center-backdrop"
      class="absolute inset-0 z-40"
      style={{ pointerEvents: notificationCenterClosing() ? "none" : "auto" }}
    >
      <View
        class={`absolute inset-0 ${colorScheme() === "dark" ? "bg-black/32" : "bg-black/14"}`}
        style={{
          opacity: scrim,
          pointerEvents: notificationCenterClosing() ? "none" : "auto",
        }}
        onPress={closeNotificationCenter}
      />
      <View
        testID="notification-center-drawer"
        class={`flex-col min-h-0 overflow-hidden bg-popover ${
          isFullscreen()
            ? "rounded-none"
            : "rounded-[12px] border-[0.5px] border-border/70"
        }`}
        style={{
          position: "absolute",
          left: isFullscreen() ? 0 : undefined,
          right: isFullscreen() ? 0 : LAYOUT.canvasInset,
          top: isFullscreen()
            ? 0
            : usesCustomWindowControls()
              ? titlebarHeight()
              : LAYOUT.canvasInset,
          bottom: isFullscreen() ? 0 : LAYOUT.canvasInset,
          width: isFullscreen() ? "100%" : drawerWidth(),
          zIndex: 45,
          borderCurve: "continuous",
          backdropFilter: isFullscreen() ? undefined : "blur(24px)",
          boxShadow: isFullscreen() ? undefined : glassOverlayShadow("sheet"),
          paddingTop: isFullscreen() ? safeArea().top : 0,
          paddingBottom: isFullscreen() ? safeArea().bottom : 0,
          pointerEvents: notificationCenterClosing() ? "none" : "auto",
          transform: [{ translateX: tx }],
        }}
        onMoveShouldSetResponderCapture={(_: unknown, g: { dx: number; dy: number }) =>
          isFullscreen()
          && !notificationCenterClosing()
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
            if (
              currentTx > width * DISMISS_DISTANCE_RATIO
              || releaseVelocity > DISMISS_VELOCITY_THRESHOLD
            ) {
              gestureClosing = true;
              const v = Math.max(0, Math.min(2800, releaseVelocity));
              animateTo(width, 0, {
                spring: { ...DRAWER_SPRING, velocity: v },
                onDone: () => {
                  if (!notificationCenterOpen()) finishNotificationCenterClose();
                },
              });
              closeNotificationCenter();
            } else {
              const v = Math.max(-1800, Math.min(1800, releaseVelocity));
              animateTo(0, 1, { spring: { ...DRAWER_SPRING, velocity: v } });
            }
          }}
          onResponderTerminate={() => {
            if (!dragging) return;
            dragging = false;
            if (!gestureClosing && !notificationCenterClosing()) {
              animateTo(0, 1, { spring: DRAWER_SPRING });
            }
          }}
        >
          {/* Header */}
          <View
            class="flex-none flex-row items-center justify-between gap-2 px-3.5 border-b-[0.5px] border-border/60"
            style={{ height: isFullscreen() ? 52 : LAYOUT.paneHeaderHeight }}
          >
            <View class="flex-row items-center gap-2 min-w-0">
              <Icon
                name="bell"
                size={isFullscreen() ? 18 : 15}
                tintColor={token("icon")}
              />
              <Text
                class={`${TYPE.heading} font-semibold text-foreground`}
                style={uiTypeStyle("heading", { fontWeight: 600, numberOfLines: 1 })}
              >
                {t("notifications-title")}
              </Text>
              <If when={center().unreadCount > 0}>
                <View class="min-w-[18px] h-[18px] px-1.5 rounded-full bg-primary items-center justify-center">
                  <Text
                    class={`${TYPE.micro} font-semibold text-primary-foreground`}
                    style={{ fontVariant: ["tabular-nums"] }}
                  >
                    {center().unreadCount > 99 ? "99+" : String(center().unreadCount)}
                  </Text>
                </View>
              </If>
            </View>
            <View class="flex-row items-center gap-1 flex-none">
              <If when={center().unreadCount > 0}>
                <BaseButton
                  testID="notifications-mark-all-read"
                  accessibilityLabel={t("notifications-mark-all-read")}
                  disabled={isSurfaceBlocked()}
                  disabledStyle={{ opacity: 1 }}
                  onPress={() => markAllNotificationsRead()}
                  class={`flex-row items-center justify-center h-7 px-2.5 rounded-full bg-transparent hover:bg-glass-fill-hover ${MOTION_CLASS.button}`}
                >
                  <Text class={`${TYPE.small} font-medium text-muted-foreground`}>
                    {t("notifications-mark-all-read")}
                  </Text>
                </BaseButton>
              </If>
              <BaseButton
                testID="notifications-open-settings"
                accessibilityLabel={t("notifications-open-settings")}
                tooltip={sidebarTooltip(() => t("notifications-open-settings"))}
                disabled={isSurfaceBlocked()}
                disabledStyle={{ opacity: 1 }}
                onPress={() => {
                  closeNotificationCenter();
                  void dispatch({ type: "OpenPanel", kind: "settings" });
                  queueMicrotask(() => {
                    try {
                      MorinoPreferences.openNotificationsSettings();
                    } catch {
                      /* isolated tests */
                    }
                  });
                }}
                class={`flex-row items-center justify-center rounded-full hover:bg-glass-fill-hover ${MOTION_CLASS.iconButton} ${iconButtonSize()}`}
              >
                <Icon name="settings" size={isFullscreen() ? 17 : 14} tintColor={token("icon")} />
              </BaseButton>
              <BaseButton
                testID="notifications-close"
                accessibilityLabel={t("notifications-close")}
                tooltip={sidebarTooltip(() => t("notifications-close"))}
                onPress={closeNotificationCenter}
                class={`flex-row items-center justify-center rounded-full hover:bg-glass-fill-hover ${MOTION_CLASS.iconButton} ${iconButtonSize()}`}
              >
                <Icon name="close" size={isFullscreen() ? 18 : 15} tintColor={token("icon")} />
              </BaseButton>
            </View>
          </View>

          {/* Status & Permission Banners */}
          <If when={center().notice !== null}>
            <View class="flex-none mx-3 mt-2.5 px-3 py-2 rounded-[10px] bg-selected-row border-[0.5px] border-border flex-row items-center gap-2">
              <Icon name="info" size={14} tintColor={token("status-warning")} />
              <Text class={`flex-1 ${TYPE.small} text-foreground`}>
                {center().notice === "host_offline"
                  ? t("notifications-notice-host-offline")
                  : t("notifications-notice-target-unavailable")}
              </Text>
            </View>
          </If>
          <If when={center().anyHostOffline}>
            <View class="flex-none mx-3 mt-2.5 px-3 py-2 rounded-[10px] bg-muted/60 border-[0.5px] border-border flex-row items-center gap-2">
              <Icon name="server" size={14} tintColor={token("muted-foreground")} />
              <Text class={`flex-1 ${TYPE.small} text-muted-foreground`}>
                {t("notifications-host-offline")}
              </Text>
            </View>
          </If>
          <If when={center().availability === "denied"}>
            <View class="flex-none mx-3 mt-2.5 px-3 py-2 rounded-[10px] bg-selected-row/80 border-[0.5px] border-border flex-row items-center gap-2">
              <Icon name="triangle-alert" size={14} tintColor={token("status-warning")} />
              <Text class={`flex-1 ${TYPE.small} text-foreground`}>
                {t("notifications-permission-denied-banner")}
              </Text>
              <BaseButton
                testID="notifications-open-system-settings"
                accessibilityLabel={t("notifications-open-system-settings")}
                onPress={() => openNotificationSystemSettings()}
                class="flex-none flex-row items-center justify-center h-6 px-2.5 rounded-full bg-secondary hover:bg-hover"
              >
                <Text class={`${TYPE.micro} font-medium text-foreground`}>
                  {t("notifications-open-system-settings")}
                </Text>
              </BaseButton>
            </View>
          </If>
          <If when={center().availability === "not_determined"}>
            <View class="flex-none mx-3 mt-2.5 px-3 py-2 rounded-[10px] bg-selected-row/80 border-[0.5px] border-border flex-row items-center gap-2">
              <Icon name="bell" size={14} tintColor={token("icon-active")} />
              <Text class={`flex-1 ${TYPE.small} text-foreground`}>
                {t("notifications-permission-not-determined-banner")}
              </Text>
              <BaseButton
                testID="notifications-request-permission"
                accessibilityLabel={t("notifications-request-permission")}
                onPress={() => requestNotificationPermission()}
                class="flex-none flex-row items-center justify-center h-6 px-2.5 rounded-full bg-primary hover:opacity-90"
              >
                <Text class={`${TYPE.micro} font-medium text-primary-foreground`}>
                  {t("notifications-request-permission")}
                </Text>
              </BaseButton>
            </View>
          </If>
          <If when={center().availability === "needs_bundle"}>
            <View class="flex-none mx-3 mt-2.5 px-3 py-2 rounded-[10px] bg-muted/60 border-[0.5px] border-border flex-row items-center gap-2">
              <Icon name="info" size={14} tintColor={token("muted-foreground")} />
              <Text class={`flex-1 ${TYPE.small} text-muted-foreground`}>
                {t("notifications-needs-bundle-banner")}
              </Text>
            </View>
          </If>

          {/* Body */}
          <Scroll
            class="flex-1 min-h-0"
            contentClass="px-2.5 py-2.5 gap-2"
            scrollbar={false}
          >
            <If
              when={center().items.length > 0}
              else={
                <View class="items-center justify-center gap-2 px-6 py-16">
                  <If
                    when={center().anyHostConnecting}
                    else={<Icon name="bell" size={24} tintColor={token("icon")} />}
                  >
                    <Spinner name="loader-circle" size={22} tintColor={token("icon")} />
                  </If>
                  <Text
                    class={`${TYPE.workspace} font-medium text-foreground text-center`}
                    style={uiTypeStyle("workspace", { fontWeight: 500 })}
                  >
                    {center().anyHostConnecting
                      ? t("notifications-connecting")
                      : t("notifications-empty-title")}
                  </Text>
                  <If when={!center().anyHostConnecting}>
                    <Text
                      class={`${TYPE.small} text-muted-foreground text-center`}
                      style={uiTypeStyle("small")}
                    >
                      {t("notifications-empty-hint")}
                    </Text>
                  </If>
                </View>
              }
            >
              <If when={pendingItems().length > 0}>
                <View class="flex-col gap-1">
                  <View class="flex-row items-center justify-between px-2 pt-0.5 pb-1">
                    <Text class={`${TYPE.micro} font-semibold text-muted-foreground`}>
                      {t("notifications-section-pending")}
                    </Text>
                    <Text
                      class={`${TYPE.micro} text-muted-foreground/75`}
                      style={{ fontVariant: ["tabular-nums"] }}
                    >
                      {String(pendingItems().length)}
                    </Text>
                  </View>
                  <Each of={pendingItems()} key={(item) => item.key}>
                    {(item) => <NotificationRow item={item} />}
                  </Each>
                </View>
              </If>
              <If when={pendingItems().length > 0 && recentItems().length > 0}>
                <View class="mx-2 my-1 h-px bg-border/50" />
              </If>
              <If when={recentItems().length > 0}>
                <View class="flex-col gap-1">
                  <View class="flex-row items-center justify-between px-2 pt-0.5 pb-1">
                    <View class="flex-row items-center gap-1.5">
                      <Text class={`${TYPE.micro} font-semibold text-muted-foreground`}>
                        {t("notifications-section-recent")}
                      </Text>
                      <Text
                        class={`${TYPE.micro} text-muted-foreground/75`}
                        style={{ fontVariant: ["tabular-nums"] }}
                      >
                        {String(recentItems().length)}
                      </Text>
                    </View>
                    <BaseButton
                      testID="notifications-clear-recent"
                      accessibilityLabel={t("notifications-clear-recent-label")}
                      tooltip={sidebarTooltip(() => t("notifications-clear-recent-label"))}
                      disabled={isSurfaceBlocked() || !hasClearableRecent()}
                      disabledStyle={{ opacity: !hasClearableRecent() ? 0.45 : 1 }}
                      onPress={() => clearRecentNotifications()}
                      class={`flex-row items-center justify-center rounded-full bg-transparent hover:bg-glass-fill-hover ${MOTION_CLASS.button} ${
                        isFullscreen() ? "h-8 px-2.5" : "h-6 px-2"
                      }`}
                    >
                      <Text class={`${TYPE.micro} font-medium text-muted-foreground`}>
                        {t("notifications-clear-recent")}
                      </Text>
                    </BaseButton>
                  </View>
                  <Each of={recentItems()} key={(item) => item.key}>
                    {(item) => <NotificationRow item={item} />}
                  </Each>
                </View>
              </If>
            </If>
          </Scroll>
        </View>
      </View>
  );
}
