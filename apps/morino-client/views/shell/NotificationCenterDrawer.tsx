import {
  GLASS_CLASS,
  glassOverlayStyle,
  glassShadow,
  Icon,
  MOTION_CLASS,
  Spinner,
  TYPE,
} from "@morino/kit";
import {
  effect,
  safeArea,
  Scroll,
  Text,
  token,
  View,
} from "nsh";
import { Button as BaseButton } from "nsh/base";
import {
  MorinoPreferences,
  type NotificationItemView,
} from "morino-client/native";
import { dispatch } from "@/host/actions";
import {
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
  notificationCenterOpen,
} from "@/state/dialogs";
import { isSurfaceBlocked } from "@/surface/guards/gates";
import { acquireOcclusion, releaseOcclusion } from "@/surface/guards/occlusion";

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
  const contextLine = () => {
    const row = item();
    const parts = [row.hostLabel];
    if (row.workspaceLabel) parts.push(row.workspaceLabel);
    return parts.join(" · ");
  };

  return (
    <View
      testID={`notification-row-${item().key}`}
      class={`flex-row items-start gap-2.5 rounded-[12px] px-3 py-2.5 border-[0.5px] ${
        item().highlighted
          ? "bg-selected-row border-primary/50"
          : item().read
            ? "bg-transparent border-transparent hover:bg-hover/60"
            : "bg-selected-row/60 border-border/60 hover:bg-selected-row"
      } ${MOTION_CLASS.row}`}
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
        class="flex-1 min-w-0 flex-row items-start gap-2.5 p-0 bg-transparent text-left justify-start"
      >
        <View class="pt-0.5 flex-none">
          <Icon
            name={severityIcon(item().severity)}
            size={15}
            tintColor={token(severityToken(item().severity))}
          />
        </View>
        <View class="flex-1 min-w-0 flex-col gap-0.5">
          <View class="flex-row items-center gap-1.5 min-w-0">
            <If when={!item().read && !item().resolved}>
              <View
                accessibilityLabel={t("notifications-unread-dot")}
                class="w-1.5 h-1.5 rounded-full bg-primary flex-none"
              />
            </If>
            <Text
              class={`flex-1 min-w-0 ${TYPE.workspace} text-foreground ${item().read ? "font-normal" : "font-semibold"}`}
              style={uiTypeStyle("workspace", {
                fontWeight: item().read ? 400 : 600,
                numberOfLines: 1,
              })}
            >
              {item().title}
            </Text>
            <Text
              class={`flex-none ${TYPE.micro} text-muted-foreground`}
              style={{ fontVariant: ["tabular-nums"] }}
            >
              {relativeTime(item().updatedAtMs)}
            </Text>
          </View>
          <If when={item().body.length > 0}>
            <Text
              class={`${TYPE.secondary} text-muted-foreground`}
              style={uiTypeStyle("secondary", { numberOfLines: 2 })}
            >
              {item().body}
            </Text>
          </If>
          <View class="flex-row items-center gap-1.5 pt-0.5 min-w-0">
            <Text
              class={`flex-1 min-w-0 ${TYPE.micro} text-muted-foreground`}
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
            <If when={item().hostOnline}>
              <Text class={`${TYPE.micro} font-medium text-primary flex-none`}>
                {item().pending ? t("notifications-action-review") : t("notifications-action-view")}
              </Text>
            </If>
          </View>
        </View>
      </BaseButton>
      <If when={!item().resolved}>
        <BaseButton
          testID={`notification-toggle-read-${item().key}`}
          accessibilityLabel={
            item().read ? t("notifications-mark-unread") : t("notifications-mark-read")
          }
          disabled={blocked() || !item().hostOnline}
          disabledStyle={{ opacity: 1 }}
          onPress={() => {
            const row = item();
            markNotificationRead(row.backend, row.id, !row.read);
          }}
          class={`flex-none w-6 h-6 items-center justify-center rounded-full ${MOTION_CLASS.iconButton} hover:bg-glass-fill-hover`}
        >
          <Icon
            name={item().read ? "circle-check" : "check"}
            size={13}
            tintColor={token(item().read ? "muted-foreground" : "icon")}
          />
        </BaseButton>
      </If>
    </View>
  );
}

/** Shell-owned right overlay Notification Center drawer (never persisted in layout). */
export function NotificationCenterDrawer() {
  const open = () => notificationCenterOpen();
  effect(() => {
    if (!open()) return;
    acquireOcclusion("overlay:notifications");
    return () => {
      releaseOcclusion("overlay:notifications");
    };
  });

  const center = () => getNotificationCenter();
  const pendingItems = () => center().items.filter((item) => item.pending);
  const recentItems = () => center().items.filter((item) => !item.pending);
  const fullscreen = () => isCompactLayout();

  return (
    <If when={open()}>
      <View
        testID="notification-center-backdrop"
        class="absolute inset-0 z-40 flex-row justify-end"
      >
        <If when={!fullscreen()}>
          <BaseButton
            accessibilityLabel={t("notifications-close")}
            onPress={closeNotificationCenter}
            class="flex-1 bg-transparent p-0 rounded-none"
          />
        </If>
        <View
          testID="notification-center-drawer"
          class={`flex-col min-h-0 bg-popover border-border ${
            fullscreen() ? "flex-1 w-full" : "flex-none w-[380px] border-l-[0.5px]"
          } ${MOTION_CLASS.row}`}
          style={{
            ...glassOverlayStyle(),
            boxShadow: glassShadow(),
            paddingTop: fullscreen() ? safeArea().top : 0,
            paddingBottom: fullscreen() ? safeArea().bottom : 0,
          }}
        >
          {/* Header */}
          <View class="flex-none flex-row items-center justify-between gap-2 px-4 py-3 border-b-[0.5px] border-border">
            <View class="flex-row items-center gap-2 min-w-0">
              <Icon name="bell" size={16} tintColor={token("icon-active")} />
              <Text
                class={`${TYPE.heading} font-semibold text-foreground`}
                style={uiTypeStyle("heading", { fontWeight: 600, numberOfLines: 1 })}
              >
                {t("notifications-title")}
              </Text>
              <If when={center().unreadCount > 0}>
                <View class="min-w-[18px] h-[18px] px-1 rounded-full bg-primary items-center justify-center">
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
              <BaseButton
                testID="notifications-mark-all-read"
                accessibilityLabel={t("notifications-mark-all-read")}
                disabled={isSurfaceBlocked() || center().unreadCount === 0}
                disabledStyle={{ opacity: 1 }}
                onPress={() => markAllNotificationsRead()}
                class={`h-7 px-2 rounded-full ${MOTION_CLASS.button} ${GLASS_CLASS.iconQuiet} hover:bg-glass-fill-hover`}
              >
                <Text class={`${TYPE.secondary} text-muted-foreground`}>
                  {t("notifications-mark-all-read")}
                </Text>
              </BaseButton>
              <BaseButton
                testID="notifications-open-settings"
                accessibilityLabel={t("notifications-open-settings")}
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
                class={`w-7 h-7 items-center justify-center rounded-full ${MOTION_CLASS.iconButton} hover:bg-glass-fill-hover`}
              >
                <Icon name="settings" size={14} tintColor={token("icon")} />
              </BaseButton>
              <BaseButton
                testID="notifications-close"
                accessibilityLabel={t("notifications-close")}
                onPress={closeNotificationCenter}
                class={`w-7 h-7 items-center justify-center rounded-full ${MOTION_CLASS.iconButton} hover:bg-glass-fill-hover`}
              >
                <Icon name="close" size={15} tintColor={token("icon")} />
              </BaseButton>
            </View>
          </View>

          {/* Status & Permission Banners */}
          <If when={center().notice !== null}>
            <View class="flex-none mx-3 mt-2.5 px-3 py-2 rounded-[10px] bg-selected-row border-[0.5px] border-border flex-row items-center gap-2">
              <Icon name="info" size={14} tintColor={token("status-warning")} />
              <Text class={`flex-1 ${TYPE.secondary} text-foreground`}>
                {center().notice === "host_offline"
                  ? t("notifications-notice-host-offline")
                  : t("notifications-notice-target-unavailable")}
              </Text>
            </View>
          </If>
          <If when={center().anyHostOffline}>
            <View class="flex-none mx-3 mt-2 px-3 py-2 rounded-[10px] bg-muted/60 border-[0.5px] border-border flex-row items-center gap-2">
              <Icon name="server" size={14} tintColor={token("muted-foreground")} />
              <Text class={`flex-1 ${TYPE.secondary} text-muted-foreground`}>
                {t("notifications-host-offline")}
              </Text>
            </View>
          </If>
          <If when={center().availability === "denied"}>
            <View class="flex-none mx-3 mt-2 px-3 py-2 rounded-[10px] bg-selected-row/80 border-[0.5px] border-border flex-row items-center gap-2">
              <Icon name="triangle-alert" size={14} tintColor={token("status-warning")} />
              <Text class={`flex-1 ${TYPE.secondary} text-foreground`}>
                {t("notifications-permission-denied-banner")}
              </Text>
              <BaseButton
                testID="notifications-open-system-settings"
                accessibilityLabel={t("notifications-open-system-settings")}
                onPress={() => openNotificationSystemSettings()}
                class="flex-none h-6 px-2.5 rounded-full bg-secondary hover:bg-hover"
              >
                <Text class={`${TYPE.micro} font-medium text-foreground`}>
                  {t("notifications-open-system-settings")}
                </Text>
              </BaseButton>
            </View>
          </If>
          <If when={center().availability === "not_determined"}>
            <View class="flex-none mx-3 mt-2 px-3 py-2 rounded-[10px] bg-selected-row/80 border-[0.5px] border-border flex-row items-center gap-2">
              <Icon name="bell" size={14} tintColor={token("icon-active")} />
              <Text class={`flex-1 ${TYPE.secondary} text-foreground`}>
                {t("notifications-permission-not-determined-banner")}
              </Text>
              <BaseButton
                testID="notifications-request-permission"
                accessibilityLabel={t("notifications-request-permission")}
                onPress={() => requestNotificationPermission()}
                class="flex-none h-6 px-2.5 rounded-full bg-primary hover:opacity-90"
              >
                <Text class={`${TYPE.micro} font-medium text-primary-foreground`}>
                  {t("notifications-request-permission")}
                </Text>
              </BaseButton>
            </View>
          </If>
          <If when={center().availability === "needs_bundle"}>
            <View class="flex-none mx-3 mt-2 px-3 py-2 rounded-[10px] bg-muted/60 border-[0.5px] border-border flex-row items-center gap-2">
              <Icon name="info" size={14} tintColor={token("muted-foreground")} />
              <Text class={`flex-1 ${TYPE.secondary} text-muted-foreground`}>
                {t("notifications-needs-bundle-banner")}
              </Text>
            </View>
          </If>

          {/* Body */}
          <Scroll
            class="flex-1 min-h-0"
            contentClass="px-3 py-3 gap-3"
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
                      class={`${TYPE.secondary} text-muted-foreground text-center`}
                      style={uiTypeStyle("secondary")}
                    >
                      {t("notifications-empty-hint")}
                    </Text>
                  </If>
                </View>
              }
            >
              <If when={pendingItems().length > 0}>
                <View class="flex-col gap-1.5">
                  <Text
                    class={`px-2 ${TYPE.micro} font-semibold text-muted-foreground uppercase`}
                  >
                    {t("notifications-section-pending")}
                  </Text>
                  <Each of={pendingItems()} key={(item) => item.key}>
                    {(item) => <NotificationRow item={item} />}
                  </Each>
                </View>
              </If>
              <If when={recentItems().length > 0}>
                <View class="flex-col gap-1.5">
                  <Text
                    class={`px-2 ${TYPE.micro} font-semibold text-muted-foreground uppercase`}
                  >
                    {t("notifications-section-recent")}
                  </Text>
                  <Each of={recentItems()} key={(item) => item.key}>
                    {(item) => <NotificationRow item={item} />}
                  </Each>
                </View>
              </If>
            </If>
          </Scroll>
        </View>
      </View>
    </If>
  );
}
