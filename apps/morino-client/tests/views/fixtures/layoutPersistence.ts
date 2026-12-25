import type { PanelInstance, PanelMountMode } from "@morino/sdk";
import { cleanup, effect, untracked } from "nsh";
import { MorinoLayout } from "morino-client/native";
import {
  getDrawerWidthRequest,
  hideDrawerImmediately,
  isDrawerOpen,
  isValidDrawerId,
  resetDrawerForTest,
  setDrawerWidthRequest,
  showDrawerState,
  workspace,
} from "@/state";
import { createStage, type StageState } from "@/surface/stages";
import { getHostContext } from "@/host/context";
import { getDrawerSpecs, getPanelContribution, getPanelOwner, getPanelSpec } from "@/plugins/registry";
import {
  type TilingNode,
  clampSplitRatio,
  collectLeaves,
  findLeaf,
} from "@/surface/model";
import {
  applyFrameSnapshot,
  getActiveDrawerId,
  getActiveStageId,
  getStages,
  getFocusedLeafId,
  getOpenPanels,
  getTilingRoot,
  resetFrameForWorkspace,
  switchWorkspaceLayoutInCore,
} from "@/surface/store";

export interface PersistedPanelDescriptor {
  id: string;
  kind: string;
  title: string;
  resourceKey: string;
  workspaceKey: string | null;
}

export interface PersistedWorkspaceLayout {
  version: 2;
  stages?: StageState[];
  activeStageId?: string;
  root: TilingNode;
  panels: PersistedPanelDescriptor[];
  focusedLeafId: string;
  activeDrawerId: string;
  drawerVisible?: boolean;
  drawerWidth?: number | null;
}

export interface LayoutStorageAdapter {
  get(key: string): string | null;
  set(key: string, value: string): void;
}

interface RustResource {
  kind: string;
  key: string;
  label?: string;
}

interface RustPaneSnapshot {
  leaf_id: number;
  items: RustResource[];
  selected: RustResource | null;
}

type RustTilingSnapshot =
  | { Leaf: { leaf_id: number } }
  | {
      Split: {
        axis: "Horizontal" | "Vertical";
        ratio: number;
        first: RustTilingSnapshot;
        second: RustTilingSnapshot;
      };
    };

interface RustStageSnapshot {
  stage_id: number;
  tiling: RustTilingSnapshot;
  panes: RustPaneSnapshot[];
  active_leaf: number | null;
  maximized_leaf: number | null;
}

interface RustFrameLayoutDocument {
  schema_version: 2;
  workspace_scope?: string;
  tiling: RustTilingSnapshot;
  panes: RustPaneSnapshot[];
  active_leaf: number | null;
  drawer: {
    active_id: string | null;
    visible: boolean;
    width: number | null;
  };
  maximized_leaf: number | null;
  stages: RustStageSnapshot[];
  active_stage?: number;
}

class LayoutParseError extends Error {}

const LAYOUT_KEY_PREFIX = "frame.layout.";

function parseLayoutMap(): Record<string, unknown> {
  const snapshot = MorinoLayout.loadAll();
  if (!snapshot.layoutsJson) return {};
  try {
    const parsed: unknown = JSON.parse(snapshot.layoutsJson);
    return isObject(parsed) ? parsed : {};
  } catch {
    return {};
  }
}

function defaultAdapter(): LayoutStorageAdapter {
  return {
    get(key: string) {
      if (!key.startsWith(LAYOUT_KEY_PREFIX)) return null;
      const workspaceKey = key.slice(LAYOUT_KEY_PREFIX.length);
      const doc = parseLayoutMap()[workspaceKey];
      return doc === undefined ? null : JSON.stringify(doc);
    },
    set(key: string, value: string) {
      if (!key.startsWith(LAYOUT_KEY_PREFIX)) return;
      const workspaceKey = key.slice(LAYOUT_KEY_PREFIX.length);
      let doc: unknown;
      try {
        doc = JSON.parse(value);
      } catch {
        return;
      }
      const layouts = parseLayoutMap();
      layouts[workspaceKey] = doc;
      MorinoLayout.saveAll(workspaceKey, JSON.stringify(layouts));
    },
  };
}

function layoutStorageKey(workspaceKey: string): string {
  return `${LAYOUT_KEY_PREFIX}${workspaceKey}`;
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isFiniteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

function parseLeafNumber(id: string): number | null {
  const match = /^leaf-(\d+)$/.exec(id);
  return match ? Number(match[1]) : null;
}

function parseStageNumber(id: string): number | null {
  const match = /^stage-(\d+)$/.exec(id);
  return match ? Number(match[1]) : null;
}

function mapNumericIds(
  ids: string[],
  parse: (id: string) => number | null,
): Map<string, number> {
  const used = new Set<number>();
  const result = new Map<string, number>();
  const pending: string[] = [];
  for (const id of ids) {
    const parsed = parse(id);
    if (parsed !== null && Number.isInteger(parsed) && parsed >= 0 && !used.has(parsed)) {
      used.add(parsed);
      result.set(id, parsed);
    } else {
      pending.push(id);
    }
  }
  let next = 0;
  for (const id of pending) {
    while (used.has(next)) next += 1;
    used.add(next);
    result.set(id, next);
  }
  return result;
}

function rustTilingFromNode(
  node: TilingNode,
  leafNumbers: Map<string, number>,
): RustTilingSnapshot {
  if (node.type === "leaf") {
    return { Leaf: { leaf_id: leafNumbers.get(node.id) ?? 0 } };
  }
  return {
    Split: {
      axis: node.axis === "vertical" ? "Vertical" : "Horizontal",
      ratio: clampSplitRatio(node.ratio),
      first: rustTilingFromNode(node.first, leafNumbers),
      second: rustTilingFromNode(node.second, leafNumbers),
    },
  };
}

function truncateUtf8(value: string, maxBytes: number): string {
  let bytes = 0;
  let output = "";
  for (const ch of value) {
    const cp = ch.codePointAt(0) ?? 0;
    const size = cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4;
    if (bytes + size > maxBytes) break;
    output += ch;
    bytes += size;
  }
  return output;
}

function rustResource(panel: Pick<PanelInstance, "kind" | "title" | "resourceKey">): RustResource {
  const resource: RustResource = { kind: panel.kind, key: panel.resourceKey };
  if (panel.title) {
    const label = truncateUtf8(panel.title, 2048);
    if (label) resource.label = label;
  }
  return resource;
}

export function serializeWorkspaceLayout(snapshot: {
  stages?: StageState[];
  activeStageId?: string;
  root: TilingNode;
  panels: Pick<PanelInstance, "id" | "kind" | "title" | "resourceKey" | "workspaceKey">[];
  focusedLeafId: string;
  activeDrawerId: string;
  drawerVisible?: boolean;
  drawerWidth?: number | null;
  workspaceKey?: string | null;
}): string {
  const panelById = new Map(snapshot.panels.map((panel) => [panel.id, panel]));
  const fallbackStage = createStage("stage-1", snapshot.root, snapshot.focusedLeafId);
  const sourceStages = snapshot.stages?.length ? snapshot.stages : [fallbackStage];
  const activeStage =
    sourceStages.find((stage) => stage.id === snapshot.activeStageId) ?? sourceStages[0]!;

  const allLeaves = sourceStages.flatMap((stage) => collectLeaves(stage.root));
  const leafNumbers = mapNumericIds(allLeaves.map((leaf) => leaf.id), parseLeafNumber);
  const stageNumbers = mapNumericIds(sourceStages.map((stage) => stage.id), parseStageNumber);

  const paneSnapshots = (root: TilingNode): RustPaneSnapshot[] =>
    collectLeaves(root).map((leaf) => {
      const items: RustResource[] = [];
      for (const tabId of leaf.tabIds) {
        const panel = panelById.get(tabId);
        if (!panel) continue;
        const spec = getPanelSpec(panel.kind);
        if (spec && spec.persisted === false) continue;
        items.push(rustResource(panel));
      }
      const activePanel = leaf.activeTabId ? panelById.get(leaf.activeTabId) : undefined;
      const selected = activePanel
        ? items.find((item) => item.kind === activePanel.kind && item.key === activePanel.resourceKey) ?? null
        : null;
      return {
        leaf_id: leafNumbers.get(leaf.id) ?? 0,
        items,
        selected,
      };
    });

  const stages: RustStageSnapshot[] = sourceStages.map((stage) => {
    const leaves = collectLeaves(stage.root);
    const activeLeafNumber = leaves.some((leaf) => leaf.id === stage.activeLeafId)
      ? (leafNumbers.get(stage.activeLeafId) ?? null)
      : leaves.length > 0
        ? (leafNumbers.get(leaves[0]!.id) ?? null)
        : null;
    const maximizedLeafNumber = stage.maximizedLeafId && leaves.some((leaf) => leaf.id === stage.maximizedLeafId)
      ? (leafNumbers.get(stage.maximizedLeafId) ?? null)
      : null;
    return {
      stage_id: stageNumbers.get(stage.id) ?? 0,
      tiling: rustTilingFromNode(stage.root, leafNumbers),
      panes: paneSnapshots(stage.root),
      active_leaf: activeLeafNumber,
      maximized_leaf: maximizedLeafNumber,
    };
  });

  const activeStageLeaves = collectLeaves(activeStage.root);
  const activeLeafNumber = activeStageLeaves.some((leaf) => leaf.id === activeStage.activeLeafId)
    ? (leafNumbers.get(activeStage.activeLeafId) ?? null)
    : activeStageLeaves.length > 0
      ? (leafNumbers.get(activeStageLeaves[0]!.id) ?? null)
      : null;
  const activeMaximizedNumber =
    activeStage.maximizedLeafId && activeStageLeaves.some((leaf) => leaf.id === activeStage.maximizedLeafId)
      ? (leafNumbers.get(activeStage.maximizedLeafId) ?? null)
      : null;
  const workspaceScope =
    snapshot.workspaceKey ??
    snapshot.panels.find((panel) => panel.workspaceKey !== null)?.workspaceKey ??
    null;
  const width =
    isFiniteNumber(snapshot.drawerWidth) && snapshot.drawerWidth > 0 ? snapshot.drawerWidth : null;

  const payload: RustFrameLayoutDocument = {
    schema_version: 2,
    ...(workspaceScope ? { workspace_scope: workspaceScope } : {}),
    tiling: rustTilingFromNode(activeStage.root, leafNumbers),
    panes: paneSnapshots(activeStage.root),
    active_leaf: activeLeafNumber,
    drawer: {
      active_id: snapshot.activeDrawerId || null,
      visible: snapshot.drawerVisible === true,
      width,
    },
    maximized_leaf: activeMaximizedNumber,
    stages,
    active_stage: stageNumbers.get(activeStage.id),
  };
  return JSON.stringify(payload);
}

function parseRustResource(value: unknown): RustResource | null {
  if (!isObject(value)) return null;
  if (typeof value.kind !== "string" || typeof value.key !== "string") return null;
  if (typeof value.label === "string" && value.label.length > 2048) {
    throw new LayoutParseError("label too long");
  }
  return {
    kind: value.kind,
    key: value.key,
    ...(typeof value.label === "string" ? { label: value.label } : {}),
  };
}

function sameResource(a: RustResource, b: RustResource): boolean {
  return a.kind === b.kind && a.key === b.key;
}

/**
 * Deserializes a Rust Schema V2 layout document, pruning unknown plugin kinds
 * and collapsing any leaves or splits that become empty as a result.
 */
export function deserializeWorkspaceLayout(
  raw: string,
  isKnownKind: (kind: string) => boolean,
  acceptsResource?: (
    kind: string,
    resourceKey: string,
    workspaceKey: string | null,
    label: string | null,
  ) => boolean,
): PersistedWorkspaceLayout | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!isObject(parsed) || parsed.schema_version !== 2 || !Array.isArray(parsed.stages)) {
    return null;
  }
  if (!isObject(parsed.drawer)) return null;
  const workspaceKey = typeof parsed.workspace_scope === "string" ? parsed.workspace_scope : null;
  const panelsByKind = new Map<string, number>();
  const panels: PersistedPanelDescriptor[] = [];
  const panelByResource = new Map<string, PersistedPanelDescriptor>();
  const seenResources = new Set<string>();
  const seenLeaves = new Set<number>();
  const seenStages = new Set<number>();
  let splitSeq = 0;
  let usedPanes = new Set<number>();

  const descriptorFor = (resource: RustResource): PersistedPanelDescriptor => {
    const identity = `${resource.kind}\u0000${resource.key}`;
    const existing = panelByResource.get(identity);
    if (existing) return existing;
    const next = (panelsByKind.get(resource.kind) ?? 0) + 1;
    panelsByKind.set(resource.kind, next);
    const descriptor: PersistedPanelDescriptor = {
      id: `${resource.kind}-${next}`,
      kind: resource.kind,
      title: resource.label && resource.label.length > 0 ? resource.label : resource.kind,
      resourceKey: resource.key,
      workspaceKey,
    };
    panelsByKind.set(resource.kind, next);
    panelByResource.set(identity, descriptor);
    panels.push(descriptor);
    return descriptor;
  };

  const convertTiling = (
    node: unknown,
    paneData: Map<number, { items: RustResource[]; selected: RustResource | null }>,
  ): TilingNode | null => {
    if (!isObject(node)) throw new LayoutParseError("invalid tiling");
    const keys = Object.keys(node);
    if (keys.length !== 1) throw new LayoutParseError("invalid tiling variant");
    if (keys[0] === "Leaf") {
      const data = node.Leaf;
      if (!isObject(data) || !isFiniteNumber(data.leaf_id) || !Number.isInteger(data.leaf_id) || data.leaf_id < 0) {
        throw new LayoutParseError("invalid leaf");
      }
      const leafNumber = data.leaf_id;
      if (seenLeaves.has(leafNumber)) throw new LayoutParseError("duplicate leaf");
      seenLeaves.add(leafNumber);
      usedPanes.add(leafNumber);
      const pane = paneData.get(leafNumber);
      if (!pane) throw new LayoutParseError("missing pane");
      const items = pane.items.filter((resource) =>
        isKnownKind(resource.kind) &&
        (!acceptsResource || acceptsResource(resource.kind, resource.key, workspaceKey, resource.label ?? null))
      );
      for (const resource of items) {
        const identity = `${resource.kind}\u0000${resource.key}`;
        if (seenResources.has(identity)) throw new LayoutParseError("duplicate resource");
        seenResources.add(identity);
      }
      if (items.length === 0) return null;
      const descriptors = items.map(descriptorFor);
      const selectedResource =
        pane.selected && items.some((item) => sameResource(item, pane.selected!))
          ? pane.selected
          : null;
      const selected = selectedResource
        ? descriptors[items.findIndex((item) => sameResource(item, selectedResource))]?.id ?? null
        : null;
      return {
        type: "leaf",
        id: `leaf-${leafNumber}`,
        tabIds: descriptors.map((descriptor) => descriptor.id),
        activeTabId: selected ?? descriptors[0]?.id ?? null,
      };
    }
    if (keys[0] === "Split") {
      const data = node.Split;
      if (!isObject(data)) throw new LayoutParseError("invalid split");
      if (data.axis !== "Horizontal" && data.axis !== "Vertical") {
        throw new LayoutParseError("invalid split axis");
      }
      if (!isFiniteNumber(data.ratio)) throw new LayoutParseError("invalid split ratio");
      const first = convertTiling(data.first, paneData);
      const second = convertTiling(data.second, paneData);
      if (!first && !second) return null;
      if (!first) return second;
      if (!second) return first;
      splitSeq += 1;
      return {
        type: "split",
        id: `split-${splitSeq}`,
        axis: data.axis === "Vertical" ? "vertical" : "horizontal",
        ratio: clampSplitRatio(data.ratio),
        first,
        second,
      };
    }
    throw new LayoutParseError("unknown tiling variant");
  };

  try {
    const stages: StageState[] = [];
    for (const rawStage of parsed.stages) {
      if (!isObject(rawStage)) throw new LayoutParseError("invalid stage");
      if (
        !isFiniteNumber(rawStage.stage_id) ||
        !Number.isInteger(rawStage.stage_id) ||
        rawStage.stage_id < 0
      ) {
        throw new LayoutParseError("invalid stage id");
      }
      const stageNumber = rawStage.stage_id;
      if (seenStages.has(stageNumber)) throw new LayoutParseError("duplicate stage");
      seenStages.add(stageNumber);
      if (!Array.isArray(rawStage.panes)) throw new LayoutParseError("missing stage panes");
      const paneData = new Map<number, { items: RustResource[]; selected: RustResource | null }>();
      for (const rawPane of rawStage.panes) {
        if (
          !isObject(rawPane) ||
          !isFiniteNumber(rawPane.leaf_id) ||
          !Number.isInteger(rawPane.leaf_id) ||
          rawPane.leaf_id < 0 ||
          !Array.isArray(rawPane.items)
        ) {
          throw new LayoutParseError("invalid pane");
        }
        if (paneData.has(rawPane.leaf_id)) throw new LayoutParseError("duplicate pane");
        const items: RustResource[] = [];
        for (const item of rawPane.items) {
          const resource = parseRustResource(item);
          if (!resource) throw new LayoutParseError("invalid resource");
          items.push(resource);
        }
        let selected: RustResource | null = null;
        if (rawPane.selected !== null && rawPane.selected !== undefined) {
          selected = parseRustResource(rawPane.selected);
          if (!selected) throw new LayoutParseError("invalid selected resource");
        }
        paneData.set(rawPane.leaf_id, { items, selected });
      }
      usedPanes = new Set<number>();
      const tree = convertTiling(rawStage.tiling, paneData);
      for (const leafNumber of paneData.keys()) {
        if (!usedPanes.has(leafNumber)) throw new LayoutParseError("extra pane snapshot");
      }
      if (!tree) continue;
      const leaves = collectLeaves(tree);
      const activeLeafNumber = isFiniteNumber(rawStage.active_leaf) ? rawStage.active_leaf : null;
      const activeLeafId =
        activeLeafNumber !== null && leaves.some((leaf) => leaf.id === `leaf-${activeLeafNumber}`)
          ? `leaf-${activeLeafNumber}`
          : leaves[0]!.id;
      const maximizedNumber = isFiniteNumber(rawStage.maximized_leaf) ? rawStage.maximized_leaf : null;
      const maximizedId =
        maximizedNumber !== null &&
        leaves.length > 1 &&
        leaves.some((leaf) => leaf.id === `leaf-${maximizedNumber}`)
          ? `leaf-${maximizedNumber}`
          : null;
      stages.push(createStage(`stage-${stageNumber}`, tree, activeLeafId, maximizedId));
    }
    if (stages.length === 0) return null;
    const activeStageNumber = isFiniteNumber(parsed.active_stage) ? parsed.active_stage : null;
    const selectedStage =
      (activeStageNumber !== null
        ? stages.find((stage) => stage.id === `stage-${activeStageNumber}`)
        : undefined) ?? stages[0]!;
    const root = selectedStage.root;
    const survivingPanelIds = new Set<string>();
    for (const stage of stages) {
      for (const leaf of collectLeaves(stage.root)) {
        for (const id of leaf.tabIds) survivingPanelIds.add(id);
      }
    }
    const survivingPanels = panels.filter((panel) => survivingPanelIds.has(panel.id));
    if (survivingPanels.length === 0) return null;
    const focusedLeafId = findLeaf(root, selectedStage.activeLeafId)
      ? selectedStage.activeLeafId
      : (collectLeaves(root)[0]?.id ?? "leaf-1");
    const drawerActive =
      typeof parsed.drawer.active_id === "string" && parsed.drawer.active_id.length > 0
        ? parsed.drawer.active_id
        : "files-drawer";
    const drawerVisible = typeof parsed.drawer.visible === "boolean" ? parsed.drawer.visible : undefined;
    const drawerWidth =
      isFiniteNumber(parsed.drawer.width) && parsed.drawer.width > 0 ? parsed.drawer.width : undefined;
    return {
      version: 2,
      root,
      panels: survivingPanels,
      stages,
      activeStageId: selectedStage.id,
      focusedLeafId,
      activeDrawerId: drawerActive,
      ...(drawerVisible !== undefined ? { drawerVisible } : {}),
      ...(drawerWidth !== undefined ? { drawerWidth } : {}),
    };
  } catch (error) {
    if (error instanceof LayoutParseError) return null;
    throw error;
  }
}

export function saveWorkspaceLayout(
  workspaceKey: string,
  adapter: LayoutStorageAdapter = defaultAdapter(),
) {
  const serialized = serializeWorkspaceLayout({
    root: getTilingRoot(),
    stages: getStages(),
    activeStageId: getActiveStageId(),
    panels: getOpenPanels(),
    focusedLeafId: getFocusedLeafId(),
    activeDrawerId: getActiveDrawerId(),
    drawerVisible: isDrawerOpen(),
    drawerWidth: getDrawerWidthRequest(),
    workspaceKey,
  });
  adapter.set(layoutStorageKey(workspaceKey), serialized);
}

export function restoreWorkspaceLayout(
  workspaceKey: string,
  adapter: LayoutStorageAdapter = defaultAdapter(),
): boolean {
  const raw = adapter.get(layoutStorageKey(workspaceKey));
  if (!raw) return false;
  const restored = deserializeWorkspaceLayout(
    raw,
    (kind) => getPanelSpec(kind) !== null,
    (kind, resourceKey, targetScope, label) => {
      const accepts = getPanelContribution(kind)?.acceptsPersisted;
      return accepts ? accepts(resourceKey, targetScope, label) : true;
    },
  );
  if (!restored) return false;

  const hydratedPanels: PanelInstance[] = restored.panels.map((desc) => {
    const spec = getPanelSpec(desc.kind);
    const mountMode: PanelMountMode = spec?.mountMode === "retained" ? "retained" : "inline";
    return {
      id: desc.id,
      pluginId: getPanelOwner(desc.kind) ?? desc.kind,
      kind: desc.kind,
      resourceKey: desc.resourceKey,
      title: desc.title,
      workspaceKey: desc.workspaceKey ?? workspaceKey,
      mountMode,
      dirty: false,
      status: "idle",
    };
  });

  const restoredDrawerId = isValidDrawerId(restored.activeDrawerId)
    ? restored.activeDrawerId
    : (getDrawerSpecs()[0]?.id ?? "files-drawer");
  applyFrameSnapshot({
    root: restored.root,
    stages: restored.stages,
    activeStageId: restored.activeStageId,
    panels: hydratedPanels,
    focusedLeafId: restored.focusedLeafId,
    activeDrawerId: restoredDrawerId,
  });
  if (restored.drawerWidth !== undefined) setDrawerWidthRequest(restored.drawerWidth);
  if (restored.drawerVisible === true) {
    if (!showDrawerState(restoredDrawerId)) hideDrawerImmediately();
  } else if (restored.drawerVisible === false) {
    hideDrawerImmediately();
  }
  return true;
}

export function switchWorkspaceLayout(
  previousKey: string | null,
  nextKey: string,
  adapter: LayoutStorageAdapter = defaultAdapter(),
) {
  if (previousKey && previousKey !== nextKey) saveWorkspaceLayout(previousKey, adapter);
  if (!restoreWorkspaceLayout(nextKey, adapter)) {
    resetFrameForWorkspace(nextKey);
    resetDrawerForTest();
  }
  return getOpenPanels().map((panel) => panel.id);
}

/**
 * Keeps one persisted layout per workspace. Switching saves the outgoing layout
 * before restoring the incoming one; unseen or invalid layouts get a fresh
 * default instead of inheriting the previous workspace's panels.
 */
export function bindWorkspaceLayout(_adapter: LayoutStorageAdapter = defaultAdapter()) {
  let activeKey: string | null = null;
  effect(() => {
    const key = workspace().selectedWorkspaceKey ?? null;
    if (!key || key === activeKey) return;
    activeKey = key;
    untracked(() => {
      queueMicrotask(() => switchWorkspaceLayoutInCore(key));
    });
  });
}
