import type {
  ActionHandler,
  ActionType,
  DrawerRenderContext,
  MorinoPlugin,
  PanelContribution,
  PanelRenderContext,
  PluginDiagnostic,
} from "@morino/sdk";
import type { JSX } from "nsh";
import { signal } from "nsh";
import { MorinoPlugins, type RustBackendDescriptor } from "morino-client/native";
import { clearHostCommands, getHostContext, registerHostCommand } from "@/host/context";
import { actions } from "@/host/actions";
import { shellCommands } from "@/host/commands";
import { PluginUnavailableCard } from "@/plugins/PluginUnavailableCard";
import { RustPluginPanel } from "@/plugins/RustPluginPanel";

const SECTION_ORDER: Record<string, number> = {
  primary: 0,
  profile: 1,
  agent: 2,
};

export interface PanelSpec {
  kind: string;
  slot: "tiling" | "rightDrawer" | "mainPage";
  mountMode: "inline" | "retained";
  title: string;
  icon: string;
  closeOrderWeight: number;
  primaryCandidate: boolean;
  singleton: boolean;
  requiresBackend: boolean;
  occludesNative: boolean;
  headerDivider: "hairline" | "none";
  dragPolicy: "movable" | "fixed";
  minSize: { minWidth: number; minHeight: number };
  persisted: boolean;
}

export interface AddMenuEntry {
  id: string;
  pluginId: string;
  panelKind: string;
  section: "primary" | "profile" | "agent";
  order: number;
  icon: string;
  label: string;
  disabled: boolean;
}

export interface DrawerSpec {
  id: string;
  title: string;
  icon: string;
  order: number;
  defaultWidth: number;
  minWidth: number;
  maxWidth: number;
}

export interface RegisteredPluginSummary {
  id: string;
  name: string;
  rustBackendId: string | null;
  capabilities: string[];
}

let backends: RustBackendDescriptor[] = [];
let diagnostics: PluginDiagnostic[] = [];
let pluginSummaries: RegisteredPluginSummary[] = [];
const registeredPlugins = new Map<string, MorinoPlugin>();
const rustOnlyPlugins = new Map<string, MorinoPlugin>();
const panelOwners = new Map<
  string,
  {
    pluginId: string;
    spec: PanelSpec;
    hasRustBackend: boolean;
    contribution: PanelContribution;
  }
>();
const drawerOwners = new Map<
  string,
  {
    pluginId: string;
    spec: DrawerSpec;
    hasRustBackend: boolean;
    render: (ctx: DrawerRenderContext) => JSX.Element;
  }
>();
let addMenuIndex: AddMenuEntry[] = [];
const blockingDiagnostics = new Map<string, PluginDiagnostic[]>();
const version = signal(0);
const activePlugins = new Map<string, MorinoPlugin>();
const unregisterActions: (() => void)[] = [];

function allPlugins(): Map<string, MorinoPlugin> {
  const merged = new Map<string, MorinoPlugin>();
  for (const [id, plugin] of registeredPlugins) merged.set(id, plugin);
  for (const [id, plugin] of rustOnlyPlugins) merged.set(id, plugin);
  return merged;
}

function manifestPanel(slot: string): PanelContribution["slot"] {
  return slot === "rightDrawer" || slot === "mainPage" ? slot : "tiling";
}

function manifestPlugin(backend: RustBackendDescriptor, base?: MorinoPlugin): MorinoPlugin {
  const pluginId = base?.id ?? `rust:${backend.id}`;
  const basePanels = base?.panels ?? [];
  const panels = (backend.panels.length > 0 ? backend.panels : []).map((panel) => {
    const basePanel = basePanels.find((entry) => entry.kind === panel.kind);
    return {
      ...(basePanel ?? {}),
      kind: panel.kind,
      slot: manifestPanel(panel.slot),
      mountMode: panel.mountMode === "retained" ? "retained" as const : "inline" as const,
      title: panel.title,
      icon: panel.icon,
      primaryCandidate: panel.primaryCandidate,
      singleton: panel.singleton,
      requiresBackend: panel.requiresBackend,
      occludesNative: panel.occludesNative,
      headerDivider: panel.headerDivider === "none" ? "none" as const : "hairline" as const,
      persisted: panel.persisted,
      closeOrderWeight: basePanel?.closeOrderWeight ?? 50,
      render(ctx: PanelRenderContext) {
        if (basePanel) return basePanel.render(ctx);
        return RustPluginPanel({
          pluginId: backend.id,
          pluginName: backend.name || backend.id,
          kind: panel.kind,
          title: panel.title,
        });
      },
    };
  });
  const baseCommands = base?.commands ?? [];
  const rustCommandIds = new Set(backend.commands.map((command) => command.id));
  const commands = [
    ...baseCommands.filter((command) => !rustCommandIds.has(command.id)),
    ...backend.commands.map((command) => {
      const baseCommand = baseCommands.find((entry) => entry.id === command.id);
      if (baseCommand) return baseCommand;
      return {
        id: command.id,
        title: command.title,
        shortcut: command.shortcut ?? undefined,
        run() {
          MorinoPlugins.invoke(backend.id, `command:${command.id}`, null, "{}");
        },
      };
    }),
  ];
  const baseAddMenu = base?.addMenu ?? [];
  const coveredPanels = new Set(baseAddMenu.map((entry) => entry.panelKind));
  const generatedAddMenu = panels
    .filter((panel) => panel.slot === "tiling" && !coveredPanels.has(panel.kind))
    .map((panel, index) => ({
      id: `rust-add-${backend.id}-${panel.kind}`,
      panelKind: panel.kind,
      section: "primary" as const,
      order: 90 + index,
      icon: panel.icon,
      label: panel.title,
    }));
  return {
    ...(base ?? {}),
    id: pluginId,
    name: backend.name || base?.name || backend.id,
    rustBackend: base?.rustBackend ?? { id: backend.id, requiredCapabilities: backend.capabilities },
    panels: panels.length > 0 ? panels : base?.panels,
    commands: commands.length > 0 ? commands : base?.commands,
    addMenu: [...baseAddMenu, ...generatedAddMenu],
  };
}

export function isPluginBlocked(id: string) {
  return blockingDiagnostics.has(id);
}

export function getMenuContribution(kind: string, id: string) {
  const indexed = addMenuIndex.find(entry => entry.panelKind === kind && entry.id === id);
  if (!indexed || indexed.disabled || isPluginBlocked(indexed.pluginId)) return;
  return allPlugins().get(indexed.pluginId)?.addMenu?.find(entry => entry.id === id && entry.panelKind === kind);
}

function validateCatalog(plugins: MorinoPlugin[]) {
  const claimed = new Set<string>();
  function claim(key: string) {
    if (claimed.has(key)) throw new Error(`Duplicate registration: ${key}`);
    claimed.add(key);
  }
  for (const plugin of plugins) {
    claim("plugin:" + plugin.id);
    for (const panel of plugin.panels ?? []) claim("panel:" + panel.kind);
    for (const drawer of plugin.drawers ?? []) claim("drawer:" + drawer.id);
    for (const entry of plugin.addMenu ?? []) claim("menu:" + entry.id);
  }
  for (const cmd of [...shellCommands, ...plugins.flatMap(p => p.commands ?? [])]) {
    claim("command:" + cmd.id);
    if (cmd.shortcut) claim("shortcut:" + cmd.shortcut.trim().toLowerCase());
  }
}

function rebuildCatalog(nextBackends: RustBackendDescriptor[]) {
  panelOwners.clear();
  drawerOwners.clear();
  blockingDiagnostics.clear();
  clearHostCommands();
  for (const remove of unregisterActions.splice(0)) remove();
  for (const { id, title, shortcut, run } of shellCommands) registerHostCommand({ id, title, shortcut }, run);

  const nextDiagnostics: PluginDiagnostic[] = [];
  const nextAddMenu: AddMenuEntry[] = [];
  const nextSummaries: RegisteredPluginSummary[] = [];

  for (const [pluginId, plugin] of allPlugins().entries()) {
    const errors: PluginDiagnostic[] = [];
    const req = plugin.rustBackend;
    let resolvedCaps: string[] = [];

    if (req) {
      const backend = nextBackends.find((entry) => entry.id === req.id);
      if (!backend) {
        errors.push({
          pluginId,
          level: "error",
          message: `Missing required Rust plugin backend '${req.id}'`,
        });
      } else {
        resolvedCaps = backend.capabilities;
        for (const cap of req.requiredCapabilities ?? []) {
          if (!backend.capabilities.includes(cap)) {
            errors.push({
              pluginId,
              level: "error",
              message: `Rust backend '${backend.id}' lacks required capability '${cap}'`,
            });
          }
        }
      }
    }

    const hasRustBackend = Boolean(req);
    nextSummaries.push({
      id: plugin.id,
      name: plugin.name,
      rustBackendId: req?.id ?? null,
      capabilities: resolvedCaps,
    });

    for (const panel of plugin.panels ?? []) {
      panelOwners.set(panel.kind, {
        pluginId: plugin.id,
        hasRustBackend,
        contribution: panel,
        spec: {
          kind: panel.kind,
          slot: panel.slot,
          mountMode: panel.mountMode,
          title: panel.title,
          icon: panel.icon,
          closeOrderWeight: panel.closeOrderWeight ?? 50,
          primaryCandidate: panel.primaryCandidate ?? false,
          dragPolicy: panel.dragPolicy ?? "movable",
          minSize: {
            minWidth: panel.minSize?.minWidth ?? 320,
            minHeight: panel.minSize?.minHeight ?? 180,
          },
          persisted: panel.persisted ?? true,
          singleton: panel.singleton ?? false,
          requiresBackend: panel.requiresBackend ?? hasRustBackend,
          occludesNative: panel.occludesNative ?? false,
          headerDivider: panel.headerDivider ?? "hairline",
        },
      });
    }

    for (const drawer of plugin.drawers ?? []) {
      drawerOwners.set(drawer.id, {
        pluginId: plugin.id,
        hasRustBackend,
        render: drawer.render,
        spec: {
          id: drawer.id,
          title: drawer.title,
          icon: drawer.icon,
          order: drawer.order,
          defaultWidth: drawer.defaultWidth ?? 285,
          minWidth: drawer.minWidth ?? Math.min(240, drawer.defaultWidth ?? 285),
          maxWidth: drawer.maxWidth ?? Math.max(560, drawer.defaultWidth ?? 285),
        },
      });
    }

    for (const entry of plugin.addMenu ?? []) {
      nextAddMenu.push({
        id: entry.id,
        pluginId: plugin.id,
        panelKind: entry.panelKind,
        section: entry.section,
        order: entry.order,
        icon: entry.icon,
        label: entry.label,
        disabled: errors.length > 0 || (entry.disabled ?? false),
      });
    }

    if (errors.length === 0) {
      for (const type of Object.keys(plugin.actions ?? {}) as ActionType[]) {
        const handler = plugin.actions?.[type] as ActionHandler<ActionType> | undefined;
        if (handler) unregisterActions.push(actions.register(type, handler));
      }
    }
    for (const cmd of errors.length ? [] : plugin.commands ?? []) {
      registerHostCommand(
        { id: cmd.id, title: cmd.title, shortcut: cmd.shortcut },
        cmd.run,
      );
    }

    if (errors.length > 0) {
      blockingDiagnostics.set(pluginId, errors);
      nextDiagnostics.push(...errors);
    }
  }

  nextAddMenu.sort((a, b) => {
    const sa = SECTION_ORDER[a.section] ?? 99;
    const sb = SECTION_ORDER[b.section] ?? 99;
    if (sa !== sb) return sa - sb;
    return a.order - b.order;
  });

  backends = nextBackends;
  pluginSummaries = nextSummaries;
  addMenuIndex = nextAddMenu;
  diagnostics = nextDiagnostics;
  queueMicrotask(() => version.update((v) => v + 1));
  const currentPlugins = allPlugins();
  for (const [id, plugin] of activePlugins) {
    if (!currentPlugins.has(id) || isPluginBlocked(id)) {
      activePlugins.delete(id);
      plugin.onDeactivate?.();
    }
  }
  for (const [id, plugin] of currentPlugins) {
    if (!activePlugins.has(id) && !isPluginBlocked(id)) {
      activePlugins.set(id, plugin);
      plugin.onActivate?.(getHostContext());
    }
  }
}

/** Syncs Rust backend capability descriptors and re-validates all registered plugins. */
export function syncRustBackends(): RustBackendDescriptor[] {
  const loadedBackends = MorinoPlugins.listBackends() ?? [];
  rustOnlyPlugins.clear();
  for (const backend of loadedBackends) {
    const base = Array.from(registeredPlugins.values()).find(
      (plugin) => plugin.rustBackend?.id === backend.id,
    );
    const hasManifest = backend.panels.length > 0 || backend.commands.length > 0;
    if (base && !hasManifest) continue;
    if (!base && !hasManifest) continue;
    const merged = manifestPlugin(backend, base);
    rustOnlyPlugins.set(merged.id, merged);
  }
  rebuildCatalog(loadedBackends);
  return loadedBackends;
}

/** Registers a single unified `MorinoPlugin` (Tier 1, 2, or 3). */
export function registerPlugin(plugin: MorinoPlugin) {
  if (registeredPlugins.get(plugin.id) === plugin) return;
  const candidates = allPlugins();
  candidates.set(plugin.id, plugin);
  validateCatalog([...candidates.values()]);
  registeredPlugins.set(plugin.id, plugin);
  rebuildCatalog(backends);
}

/** Uniformly installs self-contained plugins (Tier 1/2/3) and validates Rust backend capabilities. */
export function installPlugins(plugins: MorinoPlugin[]): RustBackendDescriptor[] {
  const additions = plugins.filter(plugin => registeredPlugins.get(plugin.id) !== plugin);
  const candidates = allPlugins();
  for (const plugin of additions) candidates.set(plugin.id, plugin);
  validateCatalog([...candidates.values()]);
  for (const plugin of additions) registeredPlugins.set(plugin.id, plugin);
  return syncRustBackends();
}

export function unregisterPlugin(id: string) {
  if (!registeredPlugins.delete(id)) return false;
  rebuildCatalog(backends);
  return true;
}

export const getRegisteredPlugins = (): RegisteredPluginSummary[] => {
  version();
  return pluginSummaries;
};

export const getRustBackends = (): RustBackendDescriptor[] => {
  version();
  return backends;
};

export const getPluginDiagnostics = (): PluginDiagnostic[] => {
  version();
  return diagnostics;
};

export function getPrimaryPanelKind() {
  for (const { pluginId, spec } of panelOwners.values()) {
    if (!isPluginBlocked(pluginId) && spec.slot === "tiling" && spec.primaryCandidate) return spec.kind;
  }
  return null;
}

export function getPanelSpec(kind: string): PanelSpec | null {
  version();
  return panelOwners.get(kind)?.spec ?? null;
}

export function getPanelContribution(kind: string): PanelContribution | null {
  version();
  return panelOwners.get(kind)?.contribution ?? null;
}

export function getMainPageKinds(): string[] {
  version();
  const kinds: string[] = [];
  for (const { pluginId, spec } of panelOwners.values()) {
    if (!isPluginBlocked(pluginId) && spec.slot === "mainPage") kinds.push(spec.kind);
  }
  return kinds;
}

export function getPanelOwner(kind: string): string | null {
  version();
  return panelOwners.get(kind)?.pluginId ?? null;
}

export function panelHasRustBackend(kind: string): boolean {
  version();
  return panelOwners.get(kind)?.hasRustBackend ?? false;
}

export function getAddMenuEntries(): AddMenuEntry[] {
  version();
  const entries = addMenuIndex;
  if (entries.length > 0) return entries;
  const fallback: AddMenuEntry[] = [];
  for (const { pluginId, spec } of panelOwners.values()) {
    if (spec.slot !== "tiling" || !spec.primaryCandidate) continue;
    fallback.push({
      id: `fallback-${spec.kind}`,
      pluginId,
      panelKind: spec.kind,
      section: "primary",
      order: fallback.length,
      icon: spec.icon,
      label: spec.title,
      disabled: false,
    });
  }
  return fallback;
}

export function isPanelDragFixed(kind: string): boolean {
  return panelOwners.get(kind)?.spec.dragPolicy === "fixed";
}

export function getDrawerSpecs(): DrawerSpec[] {
  version();
  const specs: DrawerSpec[] = [];
  for (const { spec } of drawerOwners.values()) {
    specs.push(spec);
  }
  specs.sort((a, b) => a.order - b.order);
  return specs;
}

export function renderPluginPanel(kind: string, ctx: PanelRenderContext): JSX.Element | null {
  const owner = panelOwners.get(kind);
  if (!owner) return null;
  const errors = blockingDiagnostics.get(owner.pluginId);
  if (errors && errors.length > 0) {
    return PluginUnavailableCard({ pluginId: owner.pluginId, errors });
  }
  return owner.contribution.render(ctx);
}

export function renderPluginHeaderBadge(
  kind: string,
  ctx: PanelRenderContext,
): JSX.Element | null {
  const owner = panelOwners.get(kind);
  if (!owner || blockingDiagnostics.has(owner.pluginId)) return null;
  if (!owner.contribution.renderHeaderActions) return null;
  return owner.contribution.renderHeaderActions(ctx);
}

export function renderPluginDrawer(
  drawerId: string,
  ctx: DrawerRenderContext,
): JSX.Element | null {
  const owner = drawerOwners.get(drawerId);
  if (!owner) return null;
  const errors = blockingDiagnostics.get(owner.pluginId);
  if (errors && errors.length > 0) {
    return PluginUnavailableCard({ pluginId: owner.pluginId, errors });
  }
  return owner.render(ctx);
}
