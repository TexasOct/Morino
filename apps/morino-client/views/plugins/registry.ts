/**
 * Single client plugin registry.
 *
 * Built-in plugins enter through `installClientPlugins`, driven by the
 * generated `catalog.generated.ts` manifest table:
 * - `hybrid`: registers the TSX UI manifest and validates its paired Rust
 *   backend ID, capabilities, and static panel/drawer contracts;
 * - `tsx`: registers a pure-TSX UI manifest and forbids `rustBackend`;
 * - `rust`: mirrors a pure-Rust backend from `MorinoPlugins.listBackends()`
 *   under its real manifest ID (no `rust:` prefix).
 *
 * Dynamic test/runtime TSX plugins continue to use `registerPlugin` /
 * `unregisterPlugin`.
 */
import {
  registerPluginI18n,
  unregisterPluginI18n,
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

export type ClientPluginKind = "hybrid" | "rust" | "tsx";

export interface ClientPanelManifest {
  kind: string;
  surfaceKind: string;
  slot: "tiling" | "rightDrawer" | "mainPage";
  mountMode: "inline" | "retained";
  persisted: boolean;
  requiresBackend: boolean;
  occludesNative: boolean;
  primaryCandidate: boolean;
  singleton: boolean;
  listedInSidebar: boolean;
  closeOrderWeight: number;
  headerDivider: "hairline" | "none";
  dragPolicy: "movable" | "fixed";
  minWidth: number;
  minHeight: number;
  icon: string;
}

export interface ClientDrawerManifest {
  id: string;
  surfaceKind: string;
  order: number;
  icon: string;
  defaultWidth: number;
  minWidth: number;
  maxWidth: number;
}

export interface ClientPluginManifestEntry {
  id: string;
  name: string;
  kind: ClientPluginKind;
  devOnly?: boolean;
  capabilities: readonly string[];
  panels: readonly ClientPanelManifest[];
  drawers: readonly ClientDrawerManifest[];
  ui: MorinoPlugin | null;
}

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

export type PluginSource = "rust" | "tsx";

export interface RegisteredPluginSummary {
  id: string;
  name: string;
  kind: ClientPluginKind;
  source: PluginSource;
  rustBackendId: string | null;
  capabilities: string[];
}

interface RegistryEntry {
  source: PluginSource;
  kind: ClientPluginKind;
  plugin: MorinoPlugin;
  manifest: ClientPluginManifestEntry | null;
}

let backends: RustBackendDescriptor[] = [];
let diagnostics: PluginDiagnostic[] = [];
let pluginSummaries: RegisteredPluginSummary[] = [];
const plugins = new Map<string, RegistryEntry>();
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
const registeredI18nPlugins = new Set<string>();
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
    id: backend.id,
    name: backend.name || backend.id,
    rustBackend: { id: backend.id, requiredCapabilities: backend.capabilities },
    panels,
    commands,
    addMenu: generatedAddMenu,
  };
}

function placeholderRustPlugin(entry: ClientPluginManifestEntry): MorinoPlugin {
  return {
    id: entry.id,
    name: entry.name,
    rustBackend: { id: entry.id, requiredCapabilities: [...entry.capabilities] },
    panels: entry.panels.map((panel) => ({
      kind: panel.kind,
      slot: panel.slot,
      mountMode: panel.mountMode,
      title: entry.name,
      icon: panel.icon,
      primaryCandidate: panel.primaryCandidate,
      singleton: panel.singleton,
      requiresBackend: panel.requiresBackend,
      occludesNative: panel.occludesNative,
      headerDivider: panel.headerDivider,
      dragPolicy: panel.dragPolicy,
      minSize: { minWidth: panel.minWidth, minHeight: panel.minHeight },
      persisted: panel.persisted,
      closeOrderWeight: panel.closeOrderWeight,
      render() {
        return RustPluginPanel({
          pluginId: entry.id,
          pluginName: entry.name,
          kind: panel.kind,
          title: entry.name,
        });
      },
    })),
    drawers: [],
    commands: [],
    addMenu: [],
  };
}

export function isPluginBlocked(id: string) {
  return blockingDiagnostics.has(id);
}

export function getMenuContribution(kind: string, id: string) {
  const indexed = addMenuIndex.find((entry) => entry.panelKind === kind && entry.id === id);
  if (!indexed || indexed.disabled || isPluginBlocked(indexed.pluginId)) return;
  return allPlugins()
    .get(indexed.pluginId)
    ?.addMenu?.find((entry) => entry.id === id && entry.panelKind === kind);
}

function validateCatalog(nextPlugins: MorinoPlugin[]) {
  const claimed = new Set<string>();
  function claim(key: string) {
    if (claimed.has(key)) throw new Error(`Duplicate registration: ${key}`);
    claimed.add(key);
  }
  for (const plugin of nextPlugins) {
    claim("plugin:" + plugin.id);
    for (const panel of plugin.panels ?? []) claim("panel:" + panel.kind);
    for (const drawer of plugin.drawers ?? []) claim("drawer:" + drawer.id);
    for (const entry of plugin.addMenu ?? []) claim("menu:" + entry.id);
  }
  for (const cmd of [...shellCommands, ...nextPlugins.flatMap((p) => p.commands ?? [])]) {
    claim("command:" + cmd.id);
    if (cmd.shortcut) claim("shortcut:" + cmd.shortcut.trim().toLowerCase());
  }
}

function pushError(errors: PluginDiagnostic[], pluginId: string, message: string) {
  errors.push({ pluginId, level: "error", message });
}

function validatePanelContracts(
  manifest: ClientPluginManifestEntry,
  plugin: MorinoPlugin,
  hasRustBackend: boolean,
  errors: PluginDiagnostic[],
) {
  const actualPanels = plugin.panels ?? [];
  if (actualPanels.length !== manifest.panels.length) {
    pushError(
      errors,
      manifest.id,
      `Plugin '${manifest.id}' declares ${actualPanels.length} panel(s), manifest declares ${manifest.panels.length}`,
    );
  }
  const declaredKinds = new Set(manifest.panels.map((p) => p.kind));
  for (const actual of actualPanels) {
    if (!declaredKinds.has(actual.kind)) {
      pushError(
        errors,
        manifest.id,
        `Plugin '${manifest.id}' registers undeclared panel '${actual.kind}'`,
      );
    }
  }
  for (const expected of manifest.panels) {
    const actual = actualPanels.find((p) => p.kind === expected.kind);
    if (!actual) {
      pushError(
        errors,
        manifest.id,
        `Plugin '${manifest.id}' is missing manifest panel '${expected.kind}'`,
      );
      continue;
    }
    const checks: [string, unknown, unknown][] = [
      ["slot", actual.slot, expected.slot],
      ["mountMode", actual.mountMode, expected.mountMode],
      ["persisted", actual.persisted ?? true, expected.persisted],
      ["requiresBackend", actual.requiresBackend ?? hasRustBackend, expected.requiresBackend],
      ["occludesNative", actual.occludesNative ?? false, expected.occludesNative],
      ["primaryCandidate", actual.primaryCandidate ?? false, expected.primaryCandidate],
      ["singleton", actual.singleton ?? false, expected.singleton],
      ["closeOrderWeight", actual.closeOrderWeight ?? 50, expected.closeOrderWeight],
      ["headerDivider", actual.headerDivider ?? "hairline", expected.headerDivider],
      ["dragPolicy", actual.dragPolicy ?? "movable", expected.dragPolicy],
      ["minSize.minWidth", actual.minSize?.minWidth ?? 320, expected.minWidth],
      ["minSize.minHeight", actual.minSize?.minHeight ?? 180, expected.minHeight],
      ["icon", actual.icon, expected.icon],
    ];
    for (const [field, got, want] of checks) {
      if (got !== want) {
        pushError(
          errors,
          manifest.id,
          `Panel '${expected.kind}' field '${field}' is ${JSON.stringify(got)}, manifest expects ${JSON.stringify(want)}`,
        );
      }
    }
  }
}

function validateDrawerContracts(
  manifest: ClientPluginManifestEntry,
  plugin: MorinoPlugin,
  errors: PluginDiagnostic[],
) {
  const actualDrawers = plugin.drawers ?? [];
  if (actualDrawers.length !== manifest.drawers.length) {
    pushError(
      errors,
      manifest.id,
      `Plugin '${manifest.id}' declares ${actualDrawers.length} drawer(s), manifest declares ${manifest.drawers.length}`,
    );
  }
  const declaredIds = new Set(manifest.drawers.map((d) => d.id));
  for (const actual of actualDrawers) {
    if (!declaredIds.has(actual.id)) {
      pushError(
        errors,
        manifest.id,
        `Plugin '${manifest.id}' registers undeclared drawer '${actual.id}'`,
      );
    }
  }
  for (const expected of manifest.drawers) {
    const actual = actualDrawers.find((d) => d.id === expected.id);
    if (!actual) {
      pushError(
        errors,
        manifest.id,
        `Plugin '${manifest.id}' is missing manifest drawer '${expected.id}'`,
      );
      continue;
    }
    const defaultWidth = actual.defaultWidth ?? 285;
    const minWidth = actual.minWidth ?? Math.min(240, defaultWidth);
    const maxWidth = actual.maxWidth ?? Math.max(560, defaultWidth);
    const checks: [string, unknown, unknown][] = [
      ["order", actual.order, expected.order],
      ["icon", actual.icon, expected.icon],
      ["defaultWidth", defaultWidth, expected.defaultWidth],
      ["minWidth", minWidth, expected.minWidth],
      ["maxWidth", maxWidth, expected.maxWidth],
    ];
    for (const [field, got, want] of checks) {
      if (got !== want) {
        pushError(
          errors,
          manifest.id,
          `Drawer '${expected.id}' field '${field}' is ${JSON.stringify(got)}, manifest expects ${JSON.stringify(want)}`,
        );
      }
    }
  }
}

function validateManifestEntry(
  entry: RegistryEntry,
  nextBackends: RustBackendDescriptor[],
  errors: PluginDiagnostic[],
) {
  const manifest = entry.manifest;
  if (!manifest) return;
  const plugin = entry.plugin;

  if (manifest.kind === "tsx") {
    if (manifest.capabilities.length > 0) {
      pushError(
        errors,
        manifest.id,
        `Pure-TSX manifest '${manifest.id}' must not declare capabilities`,
      );
    }
    if (plugin.rustBackend) {
      pushError(
        errors,
        manifest.id,
        `Pure-TSX plugin '${manifest.id}' must not declare rustBackend`,
      );
    }
    validatePanelContracts(manifest, plugin, false, errors);
    validateDrawerContracts(manifest, plugin, errors);
    return;
  }

  if (manifest.kind === "hybrid") {
    if (!plugin.rustBackend || plugin.rustBackend.id !== manifest.id) {
      pushError(
        errors,
        manifest.id,
        `Hybrid plugin '${manifest.id}' must declare rustBackend.id '${manifest.id}'`,
      );
    } else {
      const uiCaps = [...(plugin.rustBackend.requiredCapabilities ?? [])].sort();
      const manifestCaps = [...manifest.capabilities].sort();
      if (
        uiCaps.length !== manifestCaps.length ||
        uiCaps.some((cap, i) => cap !== manifestCaps[i])
      ) {
        pushError(
          errors,
          manifest.id,
          `Hybrid plugin '${manifest.id}' requiredCapabilities [${uiCaps.join(", ")}] do not match manifest [${manifestCaps.join(", ")}]`,
        );
      }
    }
    const backend = nextBackends.find((item) => item.id === manifest.id);
    if (!backend) {
      pushError(
        errors,
        manifest.id,
        `Missing required Rust plugin backend '${manifest.id}'`,
      );
    } else if (backend.pureRust) {
      pushError(
        errors,
        manifest.id,
        `Hybrid plugin '${manifest.id}' cannot pair with a pure-Rust backend`,
      );
    } else {
      for (const cap of manifest.capabilities) {
        if (!backend.capabilities.includes(cap)) {
          pushError(
            errors,
            manifest.id,
            `Rust backend '${backend.id}' lacks manifest capability '${cap}'`,
          );
        }
      }
    }
    validatePanelContracts(manifest, plugin, true, errors);
    validateDrawerContracts(manifest, plugin, errors);
    return;
  }

  // Pure Rust manifest entry.
  const backend = nextBackends.find((item) => item.id === manifest.id);
  if (!backend) {
    pushError(
      errors,
      manifest.id,
      `Missing pure-Rust plugin backend '${manifest.id}'`,
    );
    return;
  }
  if (!backend.pureRust) {
    pushError(
      errors,
      manifest.id,
      `Rust backend '${manifest.id}' is not declared pure_rust`,
    );
  }
  for (const cap of manifest.capabilities) {
    if (!backend.capabilities.includes(cap)) {
      pushError(
        errors,
        manifest.id,
        `Pure-Rust backend '${backend.id}' lacks manifest capability '${cap}'`,
      );
    }
  }
  if (backend.panels.length !== manifest.panels.length) {
    pushError(
      errors,
      manifest.id,
      `Pure-Rust backend '${backend.id}' declares ${backend.panels.length} panel(s), manifest declares ${manifest.panels.length}`,
    );
  }
  for (const expected of manifest.panels) {
    const actual = backend.panels.find((p) => p.kind === expected.kind);
    if (!actual) {
      pushError(
        errors,
        manifest.id,
        `Pure-Rust backend '${backend.id}' is missing manifest panel '${expected.kind}'`,
      );
      continue;
    }
    const checks: [string, unknown, unknown][] = [
      ["slot", actual.slot, expected.slot],
      ["mountMode", actual.mountMode, expected.mountMode],
      ["persisted", actual.persisted, expected.persisted],
      ["requiresBackend", actual.requiresBackend, expected.requiresBackend],
      ["occludesNative", actual.occludesNative, expected.occludesNative],
      ["primaryCandidate", actual.primaryCandidate, expected.primaryCandidate],
      ["singleton", actual.singleton, expected.singleton],
      ["headerDivider", actual.headerDivider, expected.headerDivider],
      ["icon", actual.icon, expected.icon],
    ];
    for (const [field, got, want] of checks) {
      if (got !== want) {
        pushError(
          errors,
          manifest.id,
          `Pure-Rust panel '${expected.kind}' field '${field}' is ${JSON.stringify(got)}, manifest expects ${JSON.stringify(want)}`,
        );
      }
    }
  }
}

function rebuildCatalog(nextBackends: RustBackendDescriptor[]) {
  panelOwners.clear();
  drawerOwners.clear();
  blockingDiagnostics.clear();
  clearHostCommands();
  for (const remove of unregisterActions.splice(0)) remove();
  for (const { id, title, shortcut, run } of shellCommands) {
    registerHostCommand({ id, title, shortcut }, run);
  }

  const nextDiagnostics: PluginDiagnostic[] = [];
  const nextAddMenu: AddMenuEntry[] = [];
  const nextSummaries: RegisteredPluginSummary[] = [];
  const nextI18nPlugins = new Set<string>();

  for (const [pluginId, entry] of plugins.entries()) {
    const plugin = entry.plugin;
    const errors: PluginDiagnostic[] = [];
    const req = plugin.rustBackend;
    let resolvedCaps: string[] = [];

    if (entry.manifest) {
      validateManifestEntry(entry, nextBackends, errors);
      const matched = nextBackends.find((item) => item.id === entry.manifest!.id);
      if (matched) resolvedCaps = matched.capabilities;
    } else if (req) {
      const backend = nextBackends.find((item) => item.id === req.id);
      if (!backend) {
        pushError(errors, pluginId, `Missing required Rust plugin backend '${req.id}'`);
      } else if (backend.pureRust && entry.source !== "rust") {
        pushError(
          errors,
          pluginId,
          `Rust backend '${backend.id}' is a pure-Rust plugin registered from Rust; TSX must not register it`,
        );
      } else {
        resolvedCaps = backend.capabilities;
        for (const cap of req.requiredCapabilities ?? []) {
          if (!backend.capabilities.includes(cap)) {
            pushError(
              errors,
              pluginId,
              `Rust backend '${backend.id}' lacks required capability '${cap}'`,
            );
          }
        }
      }
    }

    const hasRustBackend = entry.manifest
      ? entry.manifest.kind !== "tsx"
      : Boolean(req);
    if (plugin.i18n) {
      const i18nError = validatePluginI18n(plugin.i18n);
      if (i18nError) {
        pushError(errors, pluginId, i18nError);
      } else if (errors.length === 0) {
        if (registerPluginI18n(plugin.id, plugin.i18n)) {
          nextI18nPlugins.add(plugin.id);
        }
      }
    }
    nextSummaries.push({
      id: plugin.id,
      name: plugin.name,
      kind: entry.kind,
      source: entry.source,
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

    for (const menu of plugin.addMenu ?? []) {
      nextAddMenu.push({
        id: menu.id,
        pluginId: plugin.id,
        panelKind: menu.panelKind,
        section: menu.section,
        order: menu.order,
        icon: menu.icon,
        label: menu.label,
        disabled: errors.length > 0 || (menu.disabled ?? false),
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

  for (const oldId of [...registeredI18nPlugins]) {
    if (!nextI18nPlugins.has(oldId)) {
      unregisterPluginI18n(oldId);
      registeredI18nPlugins.delete(oldId);
    }
  }
  for (const nextId of nextI18nPlugins) {
    registeredI18nPlugins.add(nextId);
  }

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

/**
 * Unified built-in plugin installation entry driven by `catalog.generated.ts`.
 */
export function installClientPlugins(
  entries: readonly ClientPluginManifestEntry[],
  backendOverride?: RustBackendDescriptor[],
): RustBackendDescriptor[] {
  const loadedBackends = backendOverride ?? MorinoPlugins.listBackends() ?? [];
  const nextEntries: RegistryEntry[] = [];
  const seenBatchIds = new Set<string>();

  for (const manifest of entries) {
    if (seenBatchIds.has(manifest.id)) {
      throw new Error(`Duplicate registration: plugin:${manifest.id}`);
    }
    seenBatchIds.add(manifest.id);

    if (manifest.kind === "rust") {
      if (manifest.ui !== null) {
        throw new Error(`Pure-Rust manifest '${manifest.id}' must have ui: null`);
      }
      const backend = loadedBackends.find((item) => item.id === manifest.id);
      const plugin = backend
        ? rustManifestPlugin(backend)
        : placeholderRustPlugin(manifest);
      nextEntries.push({
        source: "rust",
        kind: "rust",
        plugin,
        manifest,
      });
      continue;
    }

    if (manifest.ui === null) {
      throw new Error(`Plugin manifest '${manifest.id}' (${manifest.kind}) must provide a TSX ui entry`);
    }
    if (manifest.ui.id !== manifest.id) {
      throw new Error(
        `Plugin manifest '${manifest.id}' does not match TSX ui.id '${manifest.ui.id}'`,
      );
    }
    nextEntries.push({
      source: "tsx",
      kind: manifest.kind,
      plugin: manifest.ui,
      manifest,
    });
  }

  const additions = nextEntries.filter((entry) => {
    const current = plugins.get(entry.plugin.id);
    return (
      !current ||
      current.source !== entry.source ||
      current.kind !== entry.kind ||
      current.manifest !== entry.manifest ||
      (entry.kind !== "rust" && current.plugin !== entry.plugin)
    );
  });

  const candidates = allPlugins();
  for (const entry of additions) {
    const existing = plugins.get(entry.plugin.id);
    if (existing) {
      if (existing.source !== entry.source) {
        throw new Error(
          `Plugin '${entry.plugin.id}' conflicts with an already registered ${existing.source} plugin`,
        );
      }
      throw new Error(`Duplicate registration: plugin:${entry.plugin.id}`);
    }
    candidates.set(entry.plugin.id, entry.plugin);
  }
  validateCatalog([...candidates.values()]);

  for (const entry of additions) {
    plugins.set(entry.plugin.id, entry);
  }
  rebuildCatalog(loadedBackends);
  return loadedBackends;
}

/** Rust entry: registers pure-Rust plugins exposed by `MorinoPlugins.listBackends()`. */
export function installRustPlugins(): RustBackendDescriptor[] {
  const loadedBackends = MorinoPlugins.listBackends() ?? [];
  const pureRust = loadedBackends.filter((backend) => backend.pureRust);
  const pureRustIds = new Set(pureRust.map((backend) => backend.id));
  for (const [id, entry] of [...plugins.entries()]) {
    if (entry.source === "rust" && !entry.manifest && !pureRustIds.has(id)) {
      plugins.delete(id);
    }
  }
  for (const backend of pureRust) {
    const existing = plugins.get(backend.id);
    if (existing && existing.source !== "rust") {
      throw new Error(`Rust plugin '${backend.id}' conflicts with a registered TSX plugin`);
    }
    if (existing?.source === "rust" && existing.manifest) {
      continue;
    }
    plugins.set(backend.id, {
      source: "rust",
      kind: "rust",
      plugin: rustManifestPlugin(backend),
      manifest: null,
    });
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
    if (existing) {
      throw new Error(`Duplicate registration: plugin:${plugin.id}`);
    }
    candidates.set(plugin.id, plugin);
  }
  validateCatalog([...candidates.values()]);
  for (const plugin of additions) {
    plugins.set(plugin.id, {
      source: "tsx",
      kind: plugin.rustBackend ? "hybrid" : "tsx",
      plugin,
      manifest: null,
    });
  }
  return syncBackendCapabilities();
}

/** Dynamic TSX entry for one runtime-registered `MorinoPlugin`. */
export function registerPlugin(plugin: MorinoPlugin) {
  const existing = plugins.get(plugin.id);
  if (existing?.source === "tsx" && existing.plugin === plugin && !existing.manifest) return;
  if (existing?.source === "rust") {
    throw new Error(`Pure-Rust plugin '${plugin.id}' must be registered from Rust`);
  }
  if (existing) {
    throw new Error(`Duplicate registration: plugin:${plugin.id}`);
  }
  const candidates = allPlugins();
  candidates.set(plugin.id, plugin);
  validateCatalog([...candidates.values()]);
  plugins.set(plugin.id, {
    source: "tsx",
    kind: plugin.rustBackend ? "hybrid" : "tsx",
    plugin,
    manifest: null,
  });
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

/** Removes a manifest-registered test plugin (including synthetic pure-Rust entries). */
export function unregisterClientPluginForTest(id: string) {
  if (!plugins.delete(id)) return false;
  rebuildCatalog(MorinoPlugins.listBackends() ?? []);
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
    if (!isPluginBlocked(pluginId) && spec.slot === "tiling" && spec.primaryCandidate) {
      return spec.kind;
    }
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

/** Whether any registered non-blocked plugin supplies a custom empty-workspace surface. */
export function hasPluginEmptyRenderer(): boolean {
  version();
  for (const entry of plugins.values()) {
    if (!isPluginBlocked(entry.plugin.id) && entry.plugin.renderEmpty) return true;
  }
  return false;
}

/** Renders the primary candidate plugin's custom empty-workspace surface when provided. */
export function renderPluginEmpty(host: import("@morino/sdk").HostContext): JSX.Element | null {
  version();
  for (const entry of plugins.values()) {
    if (!isPluginBlocked(entry.plugin.id) && entry.plugin.renderEmpty) {
      return entry.plugin.renderEmpty(host);
    }
  }
  return null;
}

/** Whether any registered non-blocked plugin supplies a custom sidebar section. */
export function hasPluginSidebarSections(): boolean {
  version();
  for (const entry of plugins.values()) {
    if (!isPluginBlocked(entry.plugin.id) && entry.plugin.renderSidebarSection) return true;
  }
  return false;
}

/** Renders all registered plugin-contributed sidebar sections. */
export function renderPluginSidebarSections(
  host: import("@morino/sdk").HostContext,
): JSX.Element[] {
  version();
  const out: JSX.Element[] = [];
  for (const entry of plugins.values()) {
    if (!isPluginBlocked(entry.plugin.id) && entry.plugin.renderSidebarSection) {
      out.push(entry.plugin.renderSidebarSection(host));
    }
  }
  return out;
}

/** Renders all registered plugin-contributed shell-level overlays. */
export function renderPluginShellOverlays(
  host: import("@morino/sdk").HostContext,
): JSX.Element[] {
  version();
  const out: JSX.Element[] = [];
  for (const entry of plugins.values()) {
    if (!isPluginBlocked(entry.plugin.id) && entry.plugin.renderShellOverlay) {
      out.push(entry.plugin.renderShellOverlay(host));
    }
  }
  return out;
}
