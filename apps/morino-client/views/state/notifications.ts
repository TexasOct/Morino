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

export function markNotificationRead(backend: string, id: string, read: boolean): boolean {
  try {
    return MorinoNotifications.markRead(backend, id, read);
  } catch {
    return false;
  }
}

export function markAllNotificationsRead(): boolean {
  try {
    return MorinoNotifications.markAllRead();
  } catch {
    return false;
  }
}

export function clearRecentNotifications(): boolean {
  try {
    return MorinoNotifications.clearRecent();
  } catch {
    return false;
  }
}

export function openNotificationItem(backend: string, id: string): boolean {
  try {
    return MorinoNotifications.openNotification(backend, id);
  } catch {
    return false;
  }
}

export function requestNotificationPermission(): boolean {
  try {
    return MorinoNotifications.requestPermission();
  } catch {
    return false;
  }
}

export function openNotificationSystemSettings(): boolean {
  try {
    return MorinoNotifications.openSystemSettings();
  } catch {
    return false;
  }
}
