import { computed, signal } from "nsh";
import {
  type Accessor,
  MorinoHost,
  MorinoUpdates,
  type NotificationEvent,
  type SystemEnvironmentSnapshot,
  type UpdateSnapshot,
} from "morino-client/native";

export interface UpdaterActions {
  checkNow: () => boolean;
  updateAndRestart: () => boolean;
  cancel: () => boolean;
  remindLater: () => boolean;
  openPage: () => boolean;
  setAutomatic: (enabled: boolean) => void;
  setNightlyChannel: (nightly: boolean) => boolean;
}

const DEFAULT_UPDATER_ACTIONS: UpdaterActions = {
  checkNow: () => MorinoUpdates.checkNow(),
  updateAndRestart: () => MorinoUpdates.updateAndRestart(),
  cancel: () => MorinoUpdates.cancel(),
  remindLater: () => MorinoUpdates.remindLater(),
  openPage: () => MorinoUpdates.openPage(),
  setAutomatic: (enabled) => MorinoUpdates.setAutomatic(enabled),
  setNightlyChannel: (nightly) => MorinoUpdates.setNightlyChannel(nightly),
};

let updaterActions: UpdaterActions = DEFAULT_UPDATER_ACTIONS;

export function setUpdaterActions(actions: UpdaterActions) {
  updaterActions = actions;
}

export const checkForUpdates = () => updaterActions.checkNow();
export const updateAndRestart = () => updaterActions.updateAndRestart();
export const cancelUpdate = () => updaterActions.cancel();
export const remindLaterUpdate = () => updaterActions.remindLater();
export const openUpdatePage = () => updaterActions.openPage();
export const setUpdateAutomatic = (enabled: boolean) => updaterActions.setAutomatic(enabled);
export const setUpdateNightlyChannel = (nightly: boolean) => updaterActions.setNightlyChannel(nightly);

const HOST_PROFILE = MorinoHost.hostProfile();
export const hostProfile = () => HOST_PROFILE;

/** Snaps a continuous window-derived length to the host's geometry quantum. */
export function quantizeWindowGeometry(value: number): number {
  const quantum = HOST_PROFILE.geometryQuantum;
  if (!(quantum > 0) || !Number.isFinite(value)) return value;
  return Math.round(value / quantum) * quantum;
}

const FALLBACK_SYSTEM_ENVIRONMENT: SystemEnvironmentSnapshot = {
  reduceTransparency: true,
  preferredLanguage: "en-US",
};
const FALLBACK_UPDATE: UpdateSnapshot = {
  status: "disabled",
  version: null,
  automatic: false,
  nightlyChannel: null,
  lastSuccess: null,
  downloaded: 0,
  total: null,
  canInstall: false,
  canOpenPage: false,
};

const liveSystemEnvironment = signal<Accessor<SystemEnvironmentSnapshot> | null>(null);
const liveResizeAccessor = signal<Accessor<boolean> | null>(null);
const liveUpdates = signal<Accessor<UpdateSnapshot> | null>(null);
const liveNotifications = signal<Accessor<NotificationEvent> | null>(null);

export const systemEnvironmentReady = computed(() => liveSystemEnvironment() !== null);
export const updatesReady = computed(() => liveUpdates() !== null);
export const notificationsReady = computed(() => liveNotifications() !== null);

export const getSystemEnvironment = (): SystemEnvironmentSnapshot => {
  const live = liveSystemEnvironment();
  return live ? live() : FALLBACK_SYSTEM_ENVIRONMENT;
};

export function bindSystemEnvironment(accessor: Accessor<SystemEnvironmentSnapshot> | null) {
  liveSystemEnvironment.set(accessor);
}

export const isLiveResize = (): boolean => {
  const live = liveResizeAccessor();
  return live ? live() : false;
};

export function attachLiveResize(accessor: Accessor<boolean> | null) {
  liveResizeAccessor.set(accessor);
}

export const getUpdateSnapshot = (): UpdateSnapshot => {
  const live = liveUpdates();
  return live ? live() : FALLBACK_UPDATE;
};

export function attachLiveUpdates(accessor: Accessor<UpdateSnapshot> | null) {
  liveUpdates.set(accessor);
}

export const getNotificationEvent = (): NotificationEvent => {
  const live = liveNotifications();
  return live ? live() : { seq: 0, activateSeq: 0, message: null, level: null };
};

export function attachLiveNotifications(accessor: Accessor<NotificationEvent> | null) {
  liveNotifications.set(accessor);
}
