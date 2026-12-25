import type { WorkspaceBridgeSnapshot, WorkspaceSummary } from "morino-client/native";

export type NameValidation = "ok" | "empty" | "invalid" | "duplicate" | "unavailable";
export type AddProjectMode = "existing" | "clone" | "new-folder";

export interface ArchiveHostChip {
  idx: number;
  key: string;
  label: string;
  connected: boolean;
  count: number;
}

export interface ArchiveEntry {
  key: string;
  title: string;
  projectTitle: string;
  hostIdx: number;
  hostKey: string;
  hostLabel: string;
  online: boolean;
}

export interface ArchiveProjection {
  chips: ArchiveHostChip[];
  entries: ArchiveEntry[];
  loading: boolean;
  error: string | null;
}

export function validateRegistryName(name: string): NameValidation {
  if (name.trim().length === 0) return "empty";
  if (name.trim() !== name) return "invalid";
  // UTF-8 byte length must fit 1..=256 and exclude control characters.
  let bytes = 0;
  for (const ch of name) {
    const cp = ch.codePointAt(0) ?? 0;
    if (cp < 0x20 || cp === 0x7f || (cp >= 0x80 && cp <= 0x9f)) return "invalid";
    bytes += cp <= 0x7f ? 1 : cp <= 0x7ff ? 2 : cp <= 0xffff ? 3 : 4;
  }
  return bytes > 256 ? "invalid" : "ok";
}

export function validateWorkspaceName(
  snapshot: WorkspaceBridgeSnapshot,
  workspaceKey: string,
  name: string,
): NameValidation {
  const base = validateRegistryName(name);
  if (base !== "ok") return base;
  const current = (snapshot.workspaces ?? []).find((ws) => ws.key === workspaceKey);
  if (!current) return "unavailable";
  const duplicate = (snapshot.workspaces ?? []).some(
    (ws) => ws.projectId === current.projectId && ws.key !== workspaceKey && ws.title === name,
  );
  return duplicate ? "duplicate" : "ok";
}

export function resolveTypedPath(raw: string, home?: string | null): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  if (trimmed === "~") return home ? home.replace(/\/+$/, "") : null;
  if (trimmed.startsWith("~/")) {
    if (!home) return null;
    return `${home.replace(/\/+$/, "")}/${trimmed.slice(2)}`;
  }
  if (trimmed.startsWith("/") || /^[A-Za-z]:[\\/]/.test(trimmed)) return trimmed;
  return null;
}

export function deriveRepoFolder(url: string): string | null {
  const trimmed = url.trim().replace(/\/+$/, "");
  if (!trimmed) return null;
  const last = trimmed.split(/[/:]/).pop()?.replace(/\.git$/, "").trim();
  if (!last || last === "." || last === "..") return null;
  return last.includes("\\") ? last.split("\\").pop() ?? null : last;
}

export function expandPreviewPath(parent: string, name: string): string {
  const p = parent.trim().replace(/\/+$/, "");
  const n = name.trim().replace(/^\/+/, "");
  if (!p) return n;
  if (!n) return p;
  return p.includes("\\") ? `${p}\\${n}` : `${p}/${n}`;
}

export function filterBranches(branches: readonly string[], current?: string | null): { name: string; current: boolean }[] {
  const seen = new Set<string>();
  const result: { name: string; current: boolean }[] = [];
  for (const raw of branches) {
    const name = raw.trim().replace(/^refs\/heads\//, "");
    if (!name || name === "HEAD" || name.startsWith("refs/") || name.startsWith("origin/") || seen.has(name)) continue;
    seen.add(name);
    result.push({ name, current: name === current });
  }
  return result.sort((a, b) => Number(b.current) - Number(a.current) || a.name.localeCompare(b.name));
}

function archivedWorkspaces(snapshot: WorkspaceBridgeSnapshot): WorkspaceSummary[] {
  const rows = [...(snapshot.archivedWorkspaces ?? []), ...(snapshot.workspaces ?? []).filter((ws) => {
    const extra = ws as WorkspaceSummary & { archived?: boolean };
    return extra.archived === true;
  })];
  const unique = new Map<string, WorkspaceSummary>();
  for (const row of rows) unique.set(row.key, row);
  return Array.from(unique.values());
}

type ArchiveSnapshotExtras = WorkspaceBridgeSnapshot & {
  archiveLoading?: boolean;
  archiveError?: string | null;
  archiveChips?: { idx: number; key: string; name: string; online: boolean }[];
  archiveEntries?: {
    key: string;
    name: string;
    project: string;
    hostIdx: number;
    hostKey: string;
    hostName: string;
    hostOnline: boolean;
  }[];
};

export function archiveProjection(snapshot: WorkspaceBridgeSnapshot, query = "", hostFilter: string | null = null): ArchiveProjection {
  const extra = snapshot as ArchiveSnapshotExtras;
  const hasRustArchive =
    (extra.archiveEntries?.length ?? 0) > 0 ||
    (extra.archiveChips?.length ?? 0) > 0 ||
    extra.archiveLoading === true ||
    Boolean(extra.archiveError);
  const needle = query.trim().toLowerCase();

  if (hasRustArchive) {
    const chipsMap = new Map<string, ArchiveHostChip>();
    for (const chip of extra.archiveChips ?? []) {
      chipsMap.set(chip.key, {
        idx: chip.idx,
        key: chip.key,
        label: chip.name,
        connected: chip.online,
        count: 0,
      });
    }
    const entries: ArchiveEntry[] = [];
    for (const row of extra.archiveEntries ?? []) {
      const chip = chipsMap.get(row.hostKey) ?? {
        idx: row.hostIdx,
        key: row.hostKey,
        label: row.hostName,
        connected: row.hostOnline,
        count: 0,
      };
      chip.count += 1;
      chipsMap.set(row.hostKey, chip);
      if (hostFilter && row.hostKey !== hostFilter) continue;
      const haystack = `${row.name}\n${row.project}\n${row.hostName}`.toLowerCase();
      if (needle && !haystack.includes(needle)) continue;
      entries.push({
        key: row.key,
        title: row.name,
        projectTitle: row.project,
        hostIdx: row.hostIdx,
        hostKey: row.hostKey,
        hostLabel: row.hostName,
        online: row.hostOnline,
      });
    }
    return {
      chips: Array.from(chipsMap.values()),
      entries,
      loading: extra.archiveLoading === true,
      error: extra.archiveError ?? null,
    };
  }

  const chipsMap = new Map<string, ArchiveHostChip>();
  for (const [idx, host] of (snapshot.hosts ?? []).entries()) {
    chipsMap.set(host.key, {
      idx,
      key: host.key,
      label: host.hostname || host.label,
      connected: host.connected,
      count: 0,
    });
  }
  const entries: ArchiveEntry[] = [];
  const allArchived = archivedWorkspaces(snapshot);
  for (const ws of allArchived) {
    const hostKey = ws.hostKey;
    const hostIdx = Math.max(0, (snapshot.hosts ?? []).findIndex((entry) => entry.key === hostKey));
    const host = (snapshot.hosts ?? []).find((entry) => entry.key === hostKey);
    const online = host?.connected ?? snapshot.connected;
    const label = host?.hostname || host?.label || ws.hostLabel || hostKey;
    const chip = chipsMap.get(hostKey) ?? {
      idx: hostIdx,
      key: hostKey,
      label,
      connected: online,
      count: 0,
    };
    chip.count += 1;
    chipsMap.set(hostKey, chip);
    if (hostFilter && hostKey !== hostFilter) continue;
    const branch = (ws as WorkspaceSummary & { branch?: string | null }).branch ?? "";
    const haystack = `${ws.title}\n${ws.projectTitle}\n${label}\n${ws.rootPath}\n${branch}`.toLowerCase();
    if (needle && !haystack.includes(needle)) continue;
    entries.push({
      key: ws.key,
      title: ws.title,
      projectTitle: ws.projectTitle,
      hostIdx: chip.idx,
      hostKey,
      hostLabel: label,
      online,
    });
  }
  const chips = Array.from(chipsMap.values());
  return {
    chips,
    entries,
    loading: false,
    error: snapshot.error ?? null,
  };
}
