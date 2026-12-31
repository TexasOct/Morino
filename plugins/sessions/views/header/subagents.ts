import type { HostContext } from "@morino/sdk";
import { signal } from "nsh";
import type { SubagentHeaderSummaryDto, SubagentItemDto } from "../state/types";

const ARCHIVE_STORAGE_KEY = "sessions.subagents.archived.v1";
const MAX_ARCHIVED_SESSIONS = 64;
const MAX_ARCHIVED_KEYS_PER_SESSION = 256;

const archiveRev = signal(0);
const archivedBySession = new Map<string, string[]>();
let hydratedHost: HostContext | null = null;

export interface VisibleSubagentEntry {
  item: SubagentItemDto;
  canArchive: boolean;
  archiveKeys: string[];
}

export interface VisibleSubagentsSummary extends SubagentHeaderSummaryDto {
  entries: VisibleSubagentEntry[];
  archivedCount: number;
  archivableCount: number;
}

/** True when a subagent state can be archived out of the header pill. */
export function isArchivableSubagentState(state: SubagentItemDto["state"]): boolean {
  return state !== "queued" && state !== "running";
}

/** True when any descendant of `items[index]` is currently queued or running. */
export function hasActiveDescendant(items: SubagentItemDto[], index: number): boolean {
  const baseDepth = items[index]?.depth ?? 0;
  for (let i = index + 1; i < items.length; i += 1) {
    if (items[i].depth <= baseDepth) break;
    if (!isArchivableSubagentState(items[i].state)) return true;
  }
  return false;
}

/** True when `items[index]` itself can be archived without hiding active descendants. */
export function canArchiveSubagentAt(items: SubagentItemDto[], index: number): boolean {
  const item = items[index];
  if (!item || !isArchivableSubagentState(item.state)) return false;
  return !hasActiveDescendant(items, index);
}

/** Collects `items[index].key` and every archivable descendant beneath it. */
export function collectSubtreeArchivableKeys(
  items: SubagentItemDto[],
  index: number,
): string[] {
  const root = items[index];
  if (!root) return [];
  const keys: string[] = [root.key];
  const baseDepth = root.depth;
  for (let i = index + 1; i < items.length; i += 1) {
    if (items[i].depth <= baseDepth) break;
    if (isArchivableSubagentState(items[i].state)) {
      keys.push(items[i].key);
    }
  }
  return keys;
}

/**
 * Projects the visible header pill summary after filtering archived items.
 * Queued/running items and their ancestors always stay visible so a resumed
 * subagent automatically reappears even if previously archived.
 */
export function projectVisibleSubagents(
  summary: SubagentHeaderSummaryDto | null,
  archivedKeys: ReadonlySet<string>,
): VisibleSubagentsSummary | null {
  if (!summary) return null;
  const items = summary.items;
  const mustShow = new Array<boolean>(items.length).fill(false);

  // Mark active items and propagate upward to every enclosing ancestor.
  const ancestorStack: number[] = [];
  for (let i = 0; i < items.length; i += 1) {
    const depth = items[i].depth;
    while (ancestorStack.length > 0 && items[ancestorStack[ancestorStack.length - 1]].depth >= depth) {
      ancestorStack.pop();
    }
    if (!isArchivableSubagentState(items[i].state)) {
      mustShow[i] = true;
      for (const ancestorIdx of ancestorStack) {
        mustShow[ancestorIdx] = true;
      }
    }
    ancestorStack.push(i);
  }

  let archivedCount = 0;
  const visibleItems: SubagentItemDto[] = [];
  for (let i = 0; i < items.length; i += 1) {
    const item = items[i];
    if (archivedKeys.has(item.key) && !mustShow[i]) {
      archivedCount += 1;
      continue;
    }
    visibleItems.push(item);
  }

  if (visibleItems.length === 0 && !summary.error && summary.omittedCount === 0) {
    return null;
  }

  let runningCount = 0;
  let failedCount = 0;
  let attentionCount = 0;
  let archivableCount = 0;
  const entries: VisibleSubagentEntry[] = visibleItems.map((item, idx) => {
    if (item.state === "queued" || item.state === "running") {
      runningCount += 1;
    } else if (item.state === "failed" || item.state === "rejected") {
      failedCount += 1;
    } else if (item.state === "paused" || item.state === "partial") {
      attentionCount += 1;
    }
    const canArchive = canArchiveSubagentAt(visibleItems, idx);
    if (canArchive) archivableCount += 1;
    return {
      item,
      canArchive,
      archiveKeys: canArchive ? collectSubtreeArchivableKeys(visibleItems, idx) : [],
    };
  });

  const totalCount = visibleItems.length;
  const status: SubagentHeaderSummaryDto["status"] =
    runningCount > 0
      ? "running"
      : failedCount > 0 || Boolean(summary.error)
        ? "error"
        : attentionCount > 0
          ? "attention"
          : totalCount > 0
            ? "done"
            : "idle";

  return {
    ...summary,
    totalCount,
    runningCount,
    failedCount,
    attentionCount,
    status,
    items: visibleItems,
    entries,
    archivedCount,
    archivableCount,
  };
}

function hydrate(host?: HostContext) {
  if (!host || hydratedHost === host) return;
  hydratedHost = host;
  const raw = host.storage.get<Record<string, unknown>>(ARCHIVE_STORAGE_KEY);
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return;
  for (const [sessionKey, value] of Object.entries(raw)) {
    if (!Array.isArray(value)) continue;
    const keys = value
      .filter((entry): entry is string => typeof entry === "string" && entry.length > 0)
      .slice(-MAX_ARCHIVED_KEYS_PER_SESSION);
    if (keys.length > 0) {
      archivedBySession.set(sessionKey, keys);
    }
  }
}

function persist(host?: HostContext) {
  if (!host) return;
  const payload: Record<string, string[]> = {};
  for (const [sessionKey, keys] of archivedBySession) {
    if (keys.length > 0) payload[sessionKey] = keys;
  }
  host.storage.set(ARCHIVE_STORAGE_KEY, payload);
}

/** Reactive set of archived subagent keys for `sessionKeyJson`. */
export function getArchivedSubagentKeys(
  sessionKeyJson: string,
  host?: HostContext,
): Set<string> {
  archiveRev();
  hydrate(host);
  return new Set(archivedBySession.get(sessionKeyJson) ?? []);
}

/** Archives one or more subagent keys for `sessionKeyJson` with bounded persistence. */
export function archiveSubagentKeys(
  sessionKeyJson: string,
  keys: readonly string[],
  host?: HostContext,
) {
  if (!sessionKeyJson || keys.length === 0) return;
  hydrate(host);
  const existing = archivedBySession.get(sessionKeyJson) ?? [];
  const merged = [...existing];
  const seen = new Set(existing);
  let changed = false;
  for (const key of keys) {
    if (!key || seen.has(key)) continue;
    seen.add(key);
    merged.push(key);
    changed = true;
  }
  if (!changed) return;
  const trimmed =
    merged.length > MAX_ARCHIVED_KEYS_PER_SESSION
      ? merged.slice(merged.length - MAX_ARCHIVED_KEYS_PER_SESSION)
      : merged;
  archivedBySession.delete(sessionKeyJson);
  archivedBySession.set(sessionKeyJson, trimmed);
  while (archivedBySession.size > MAX_ARCHIVED_SESSIONS) {
    const oldest = archivedBySession.keys().next().value;
    if (oldest === undefined) break;
    archivedBySession.delete(oldest);
  }
  persist(host);
  archiveRev.update((n) => n + 1);
}

/** Restores all archived subagents for `sessionKeyJson`. */
export function restoreArchivedSubagents(sessionKeyJson: string, host?: HostContext) {
  if (!sessionKeyJson) return;
  hydrate(host);
  if (!archivedBySession.delete(sessionKeyJson)) return;
  persist(host);
  archiveRev.update((n) => n + 1);
}

/** Clears the in-memory subagent archive cache (used by headless test harness resets). */
export function clearSubagentArchiveCache() {
  archivedBySession.clear();
  hydratedHost = null;
  archiveRev.update((n) => n + 1);
}
