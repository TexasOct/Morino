import {
  registerPluginFtl,
  registerPluginI18n,
  trPlugin,
  unregisterPluginI18n,
  type CommandInfo,
  type HostContext,
} from "@morino/sdk";
import { MorinoI18n, MorinoRuntime, MorinoStorage } from "morino-client/native";
import { signal } from "nsh";
import { collectLeaves } from "@/surface/model";
import { getActiveDrawerId, getActivePanelId, getActiveStageId, getFocusedLeafId, getMainPageId, getMaximizedLeafId, getOpenPanels, getStages } from "@/surface/store";
import { actions, dispatch } from "@/host/actions";
import { renderHostAddMenu } from "@/host/addMenu";
import { emitHostEvent, onHostEvent } from "@/host/events";
import {
  activeSettingsCategory,
  activeWorkspace,
  isDrawerOpen,
  localeVersion,
  setSettingsCategory,
  t,
  workspace,
} from "@/state";

const memoryStorage = new Map<string, unknown>();
const commandVersion = signal(0);
const registeredCommands = new Map<
  string,
  { info: CommandInfo; run: (host: HostContext) => void | Promise<void> }
>();

export function registerHostCommand(
  info: CommandInfo,
  run: (host: HostContext) => void | Promise<void>,
) {
  if (registeredCommands.has(info.id)) throw new Error(`Duplicate command '${info.id}'`);
  registeredCommands.set(info.id, { info, run });
  queueMicrotask(() => commandVersion.update(v => v + 1));
}

export function clearHostCommands() {
  registeredCommands.clear();
  queueMicrotask(() => commandVersion.update(v => v + 1));
}

let cachedContext: HostContext | null = null;

/** Returns the singleton reactive HostContext shared with all plugins. */
export function getHostContext(): HostContext {
  if (cachedContext) return cachedContext;
  type Interceptor = Parameters<HostContext["commands"]["intercept"]>[1];
  const interceptors = new Map<string, Set<Interceptor>>();
  const host: HostContext = {
    workspace: {
      snapshot: () => {
        const snap = workspace();
        return {
          connected: snap.connected,
          linkPhase: snap.linkPhase,
          status: snap.status,
          serverHostname: snap.serverHostname ?? null,
          selectedWorkspaceKey: snap.selectedWorkspaceKey ?? null,
          error: snap.error ?? null,
          hosts: (snap.hosts ?? []).map((host) => ({
            ...host,
            hostname: host.hostname ?? null,
            error: host.error ?? null,
          })),
          projects: snap.projects ?? [],
          workspaces: snap.workspaces ?? [],
        };
      },
      active: () => activeWorkspace(),
      select: (workspaceKey) => dispatch({ type: "SwitchWorkspace", workspaceKey }),
      refresh: () => dispatch({ type: "RequestReconnect" }),
    },
    daemon: {
      connected: () => workspace().connected,
      linkPhase: () => workspace().linkPhase,
      copyText: (text: string) => MorinoRuntime.copyText(text),
    },
    actions,
    surface: {
      snapshot: () => ({
        panels: getOpenPanels().map(panel => ({ ...panel })),
        activePanelId: getActivePanelId(),
        activeStageId: getActiveStageId(),
        focusedLeafId: getFocusedLeafId(),
        stages: getStages().map(({ id, root }) => ({ id, leaves: collectLeaves(root).map(leaf => leaf.id) })),
        maximizedLeafId: getMaximizedLeafId(),
        mainPageId: getMainPageId(),
        drawerId: isDrawerOpen() ? getActiveDrawerId() : null,
      }),
      openPanel: (kind: string) => {
        void dispatch({ type: "OpenPanel", kind });
      },
      openOrFocusPanel: (kind: string) => {
        const existing = getOpenPanels().find((panel) => panel.kind === kind);
        if (existing) void dispatch({ type: "FocusPanel", resource: existing.id });
        else void dispatch({ type: "OpenPanel", kind, placement: "reuseOrActive" });
      },
      activatePanel: (resource) => { void dispatch({ type: "FocusPanel", resource }); },
      closePanel: (resource) => { void dispatch({ type: "ClosePanel", resource }); },
      openDrawer: (drawerId) => { void dispatch({ type: "ShowDrawer", drawerId }); },
    },
    commands: {
      execute: async (id: string) => {
        const cmd = registeredCommands.get(id);
        if (!cmd) return;
        const chain = Array.from(interceptors.get(id) ?? []);
        const run = async (index: number): Promise<void> => {
          const handler = chain[index];
          if (!handler) return cmd.run(host);
          let pending: Promise<void> | undefined;
          return handler(() => pending ??= run(index - 1));
        };
        await run(chain.length - 1);
      },
      intercept(id, handler) {
        const chain = interceptors.get(id) ?? new Set<Interceptor>();
        const entry: Interceptor = next => handler(next);
        interceptors.set(id, chain);
        chain.add(entry);
        return () => {
          chain.delete(entry);
          if (!chain.size && interceptors.get(id) === chain) interceptors.delete(id);
        };
      },
      list: () => {
        commandVersion();
        return Array.from(registeredCommands.values(), (entry) => entry.info);
      },
    },
    storage: {
      get: <T,>(key: string): T | null => {
        try {
          const raw = MorinoStorage.get(key);
          if (raw === null || raw === undefined) return null;
          return JSON.parse(raw) as T;
        } catch {
          return memoryStorage.has(key) ? (memoryStorage.get(key) as T) : null;
        }
      },
      set: <T,>(key: string, value: T) => {
        try {
          const raw = JSON.stringify(value);
          if (raw !== undefined && MorinoStorage.set(key, raw)) return;
        } catch {
          // Non-JSON values stay in the per-process fallback map.
        }
        memoryStorage.set(key, value);
      },
      remove: (key: string) => {
        memoryStorage.delete(key);
        try {
          MorinoStorage.remove(key);
        } catch {
          // Ignore unavailable native storage in isolated previews.
        }
      },
    },
    i18n: {
      locale: () => {
        localeVersion();
        return MorinoI18n.currentLocale();
      },
      tr: (key: string) => t(key),
      trArgs: (key: string, args: Record<string, string | number>) => {
        localeVersion();
        return MorinoI18n.trArgs(key, JSON.stringify(args));
      },
      trPlugin: (pluginId: string, key: string, args?: Record<string, string | number>) => {
        localeVersion();
        return trPlugin(MorinoI18n.currentLocale(), pluginId, key, args);
      },
      register: (pluginId, definition) => registerPluginI18n(pluginId, definition),
      registerFtl: (pluginId, defaultLocale, localesFtl) =>
        registerPluginFtl(pluginId, defaultLocale, localesFtl),
      unregister: (pluginId) => {
        unregisterPluginI18n(pluginId);
      },
    },
    events: {
      emit: (topic: string, payload?: unknown) => emitHostEvent(topic, payload),
      on: (topic: string, handler: (payload: unknown) => void) => onHostEvent(topic, handler),
    },
    dialog: {
      confirm: (title, message) => dispatch({ type: "RequestModal", title, message }),
    },
    settings: {
      category: () => activeSettingsCategory(),
      setCategory: (category) => {
        void dispatch({ type: "SetSettingsCategory", category });
      },
    },
    addMenu: {
      render: (options) => renderHostAddMenu(options),
    },
  };
  cachedContext = host;
  return host;
}
