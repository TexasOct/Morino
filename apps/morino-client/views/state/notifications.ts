import { signal } from "nsh";
import {
  type Accessor,
  MorinoNotifications,
  type NotificationCenterSnapshot,
} from "morino-client/native";

const FALLBACK_CENTER: NotificationCenterSnapshot = {
  items: [],
  unreadCount: 0,
  pendingCount: 0,
  anyHostOffline: false,
  anyHostConnecting: false,
  availability: "not_determined",
  notice: null,
  openCenterSeq: 0,
};

const liveCenter = signal<Accessor<NotificationCenterSnapshot> | null>(null);

export const getNotificationCenter = (): NotificationCenterSnapshot => {
  const live = liveCenter();
  return live ? live() : FALLBACK_CENTER;
};

export function attachLiveNotificationCenter(
  accessor: Accessor<NotificationCenterSnapshot> | null,
) {
  liveCenter.set(accessor);
}

export function markNotificationRead(backend: string, id: string, read: boolean): void {
  try {
    MorinoNotifications.markRead(backend, id, read);
  } catch {
    /* isolated tests */
  }
}

export function markAllNotificationsRead(): void {
  try {
    MorinoNotifications.markAllRead();
  } catch {
    /* isolated tests */
  }
}

export function clearRecentNotifications(): void {
  try {
    MorinoNotifications.clearRecent();
  } catch {
    /* isolated tests */
  }
}

export function openNotificationItem(backend: string, id: string): void {
  try {
    MorinoNotifications.openNotification(backend, id);
  } catch {
    /* isolated tests */
  }
}

export function requestNotificationPermission(): void {
  try {
    MorinoNotifications.requestPermission();
  } catch {
    /* isolated tests */
  }
}

export function openNotificationSystemSettings(): void {
  try {
    MorinoNotifications.openSystemSettings();
  } catch {
    /* isolated tests */
  }
}
