/**
 * Single client plugin registry.
 *
 * Entries arrive through two explicit paths: `installRustPlugins` mirrors the
 * pure-Rust plugins exposed by Rust, while `installTsxPlugins` registers
 * hybrid and pure-TSX plugins. Hybrid Rust backends only contribute runtime
 * capabilities and never replace TSX-owned UI manifests.
 */
import {
  validatePluginI18n,
  type ActionHandler,
  type ActionType,
  type DrawerRenderContext,
  type MorinoPlugin,
  type PanelContribution,
  type PanelRenderContext,
  type PluginDiagnostic,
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
type PluginSource = "rust" | "tsx";
const plugins = new Map<string, { source: PluginSource; plugin: MorinoPlugin }>();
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
  for (const [id, entry] of plugins) merged.set(id, entry.plugin);
  return merged;
}

function manifestPanel(slot: string): PanelContribution["slot"] {
  return slot === "rightDrawer" || slot === "mainPage" ? slot : "tiling";
}

function rustManifestPlugin(backend: RustBackendDescriptor): MorinoPlugin {
  const panels = backend.panels.map((panel) => ({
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
    closeOrderWeight: 50,
    render() {
      return RustPluginPanel({
        pluginId: backend.id,
        pluginName: backend.name || backend.id,
        kind: panel.kind,
        title: panel.title,
      });
    },
  }));
  const commands = backend.commands.map((command) => ({
    id: command.id,
    title: command.title,
    shortcut: command.shortcut ?? undefined,
    run() {
      MorinoPlugins.invoke(backend.id, `command:${command.id}`, null, "{}");
    },
  }));
  const generatedAddMenu = panels
    .filter((panel) => panel.slot === "tiling")
    .map((panel, index) => ({
      id: `rust-add-${backend.id}-${panel.kind}`,
      panelKind: panel.kind,
      section: "primary" as const,
      order: 90 + index,
      icon: panel.icon,
      label: panel.title,
    }));
  return {
    id: `rust:${backend.id}`,
    name: backend.name || backend.id,
    rustBackend: { id: backend.id, requiredCapabilities: backend.capabilities },
    panels,
    commands,
    addMenu: generatedAddMenu,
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

  for (const [pluginId, entry] of plugins.entries()) {
    const plugin = entry.plugin;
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
      } else if (backend.pureRust && entry.source !== "rust") {
        errors.push({
          pluginId,
          level: "error",
          message: `Rust backend '${backend.id}' is a pure-Rust plugin registered from Rust; TSX must not register it`,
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
    if (plugin.i18n) {
      const i18nError = validatePluginI18n(plugin.i18n);
      if (i18nError) {
        errors.push({
          pluginId,
          level: "error",
          message: i18nError,
        });
      }
    }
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

function syncBackendCapabilities(): RustBackendDescriptor[] {
  const loadedBackends = MorinoPlugins.listBackends() ?? [];
  rebuildCatalog(loadedBackends);
  return loadedBackends;
}

/** Rust entry: registers pure-Rust plugins exposed by `MorinoPlugins.listBackends()`. */
export function installRustPlugins(): RustBackendDescriptor[] {
  const loadedBackends = MorinoPlugins.listBackends() ?? [];
  const pureRust = loadedBackends.filter((backend) => backend.pureRust);
  const pureRustIds = new Set(pureRust.map((backend) => `rust:${backend.id}`));
  for (const [id, entry] of [...plugins.entries()]) {
    if (entry.source === "rust" && !pureRustIds.has(id)) plugins.delete(id);
  }
  for (const backend of pureRust) {
    const plugin = rustManifestPlugin(backend);
    const existing = plugins.get(plugin.id);
    if (existing && existing.source !== "rust") {
      throw new Error(`Rust plugin '${plugin.id}' conflicts with a registered TSX plugin`);
    }
    plugins.set(plugin.id, { source: "rust", plugin });
  }
  validateCatalog([...allPlugins().values()]);
  rebuildCatalog(loadedBackends);
  return loadedBackends;
}

/** TSX entry: registers hybrid and pure-TSX plugins into the single registry. */
export function installTsxPlugins(nextPlugins: MorinoPlugin[]): RustBackendDescriptor[] {
  const additions = nextPlugins.filter((plugin) => {
    const current = plugins.get(plugin.id);
    return current?.source !== "tsx" || current.plugin !== plugin;
  });
  const candidates = allPlugins();
  for (const plugin of additions) {
    const existing = plugins.get(plugin.id);
    if (existing?.source === "rust") {
      throw new Error(`Pure-Rust plugin '${plugin.id}' must be registered from Rust`);
    }
    candidates.set(plugin.id, plugin);
  }
  validateCatalog([...candidates.values()]);
  for (const plugin of additions) plugins.set(plugin.id, { source: "tsx", plugin });
  return syncBackendCapabilities();
}

/** Dynamic TSX entry for one runtime-registered `MorinoPlugin`. */
export function registerPlugin(plugin: MorinoPlugin) {
  const existing = plugins.get(plugin.id);
  if (existing?.source === "tsx" && existing.plugin === plugin) return;
  if (existing?.source === "rust") {
    throw new Error(`Pure-Rust plugin '${plugin.id}' must be registered from Rust`);
  }
  const candidates = allPlugins();
  candidates.set(plugin.id, plugin);
  validateCatalog([...candidates.values()]);
  plugins.set(plugin.id, { source: "tsx", plugin });
  syncBackendCapabilities();
}

/** Compatibility bootstrap running both explicit entries. */
export function installPlugins(nextPlugins: MorinoPlugin[]): RustBackendDescriptor[] {
  installTsxPlugins(nextPlugins);
  return installRustPlugins();
}

/** Compatibility alias for the Rust entry. */
export function syncRustBackends(): RustBackendDescriptor[] {
  return installRustPlugins();
}

export function unregisterPlugin(id: string) {
  const entry = plugins.get(id);
  if (!entry || entry.source !== "tsx") return false;
  plugins.delete(id);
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

export function getPluginRustBackendId(pluginId: string): string | null {
  version();
  return plugins.get(pluginId)?.plugin.rustBackend?.id ?? null;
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

export function renderPluginHeaderLeading(
  kind: string,
  ctx: PanelRenderContext,
): JSX.Element | null {
  const owner = panelOwners.get(kind);
  if (!owner || blockingDiagnostics.has(owner.pluginId)) return null;
  if (!owner.contribution.renderHeaderLeading) return null;
  return owner.contribution.renderHeaderLeading(ctx);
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
