import { signal } from "nsh";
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

let liveSystemEnvironment: Accessor<SystemEnvironmentSnapshot> | null = null;
let liveResizeAccessor: Accessor<boolean> | null = null;
let liveUpdates: Accessor<UpdateSnapshot> | null = null;
let liveNotifications: Accessor<NotificationEvent> | null = null;

export const systemEnvironmentReady = signal(false);
const liveResizeReady = signal(false);
export const updatesReady = signal(false);
export const notificationsReady = signal(false);

export const getSystemEnvironment = (): SystemEnvironmentSnapshot => {
  systemEnvironmentReady();
  return liveSystemEnvironment?.() ?? FALLBACK_SYSTEM_ENVIRONMENT;
};

export function bindSystemEnvironment(accessor: Accessor<SystemEnvironmentSnapshot> | null) {
  liveSystemEnvironment = accessor;
  systemEnvironmentReady.set(accessor !== null);
}

export const isLiveResize = (): boolean => {
  liveResizeReady();
  return liveResizeAccessor?.() ?? false;
};

export function attachLiveResize(accessor: Accessor<boolean> | null) {
  liveResizeAccessor = accessor;
  liveResizeReady.set(accessor !== null);
}

export const getUpdateSnapshot = (): UpdateSnapshot => {
  updatesReady();
  return liveUpdates?.() ?? FALLBACK_UPDATE;
};

export function attachLiveUpdates(accessor: Accessor<UpdateSnapshot> | null) {
  liveUpdates = accessor;
  updatesReady.set(accessor !== null);
}

export const getNotificationEvent = (): NotificationEvent => {
  notificationsReady();
  return liveNotifications?.() ?? { seq: 0, message: null, level: null };
};

export function attachLiveNotifications(accessor: Accessor<NotificationEvent> | null) {
  liveNotifications = accessor;
  notificationsReady.set(accessor !== null);
}
