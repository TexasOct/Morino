import type { HostContext } from "@morino/sdk";
import { MorinoSessions } from "morino-ui-sessions/native";
import { cleanup, computed, effect, signal, type Accessor } from "nsh";
import { clearSubagentArchiveCache } from "../header/subagents";
import {
  emptyDraftSnapshot,
  emptySessionSnapshot,
  emptySubagentSnapshot,
  emptyWorkspaceSessionsSnapshot,
  type ActionResultDto,
  type DraftEmptySnapshotDto,
  type SessionBridgeCommand,
  type SessionConversationSnapshotDto,
  type SessionMetaSnapshotDto,
  type SessionReaderHandle,
  type SessionsBridgeAdapter,
  type SessionTranscriptDeltaDto,
  type SubagentHeaderSummaryDto,
  type SubagentPanelSnapshotDto,
  type TranscriptRowDto,
  type VcsSummaryDto,
  type WorkspaceSessionsSnapshotDto,
} from "./types";

const liveNativeRev = signal<Accessor<number> | null>(null);
let nativeSubscribeStarted = false;

function readNativeRev(): number {
  if (!nativeSubscribeStarted) {
    nativeSubscribeStarted = true;
    void MorinoSessions.subscribe()
      .then((accessor) => {
        liveNativeRev.set(typeof accessor === "function" ? accessor : null);
      })
      .catch(() => liveNativeRev.set(null));
  }
  const accessor = liveNativeRev();
  return accessor ? accessor() : 0;
}

function flushSessionsBridge() {
  try {
    MorinoSessions.flush();
  } catch {
    // Headless mocks or isolated runs may omit the live native module.
  }
}

const defaultAdapter: SessionsBridgeAdapter = {
  subscribe: readNativeRev,
  flush: flushSessionsBridge,
  acquireReadingDemand: (token, sessionKeyJson) => {
    const ok = MorinoSessions.acquireReadingDemand(token, sessionKeyJson);
    flushSessionsBridge();
    return ok;
  },
  releaseReadingDemand: (token) => {
    const ok = MorinoSessions.releaseReadingDemand(token);
    flushSessionsBridge();
    return ok;
  },
  setReadingVisible: (sessionKeyJson, visible, focused) => {
    const ok = MorinoSessions.setReadingVisible(sessionKeyJson, visible, focused);
    flushSessionsBridge();
    return ok;
  },
  workspaceSnapshot: () =>
    MorinoSessions.workspaceSnapshot() as WorkspaceSessionsSnapshotDto,
  sessionHeader: (sessionKeyJson) =>
    MorinoSessions.sessionHeader(sessionKeyJson) as VcsSummaryDto | null,
  sessionSubagents: (sessionKeyJson) =>
    MorinoSessions.sessionSubagents(sessionKeyJson) as SubagentHeaderSummaryDto | null,
  subagentSnapshot: (subagentKeyJson) => {
    const native = MorinoSessions as unknown as {
      subagentSnapshot(key: string): SubagentPanelSnapshotDto;
    };
    const snap = native.subagentSnapshot(subagentKeyJson);
    if (snap.parentSessionKeyJson === "" && subagentKeyJson.trim().startsWith("{")) {
      flushSessionsBridge();
      return native.subagentSnapshot(subagentKeyJson);
    }
    return snap;
  },
  openSession: (sessionKeyJson) => {
    const reader = MorinoSessions.openSession(sessionKeyJson);
    flushSessionsBridge();
    return reader as unknown as SessionReaderHandle;
  },
  draftSnapshot: (workspaceKeyJson) =>
    MorinoSessions.draftSnapshot(workspaceKeyJson ?? null) as DraftEmptySnapshotDto,
  imageDataUri: (sessionKeyJson, sectionKey) =>
    MorinoSessions.imageDataUri(sessionKeyJson, sectionKey),
  composerAttachmentDataUri: (sessionKeyJson, attachmentId) =>
    MorinoSessions.composerAttachmentDataUri(sessionKeyJson, attachmentId),
  dispatch: (commandJson) => {
    const res = MorinoSessions.dispatch(commandJson) as ActionResultDto;
    flushSessionsBridge();
    return res;
  },
};

let activeAdapter: SessionsBridgeAdapter = defaultAdapter;

const MAX_MEDIA_CACHE_ENTRIES = 64;
const MAX_MEDIA_CACHE_BYTES = 12 * 1024 * 1024;
const MAX_MEDIA_CACHE_ITEM_BYTES = MAX_MEDIA_CACHE_BYTES / 2;
const MAX_DISCLOSURE_SESSIONS = 32;
const MAX_DISCLOSURES_PER_SESSION = 512;
const MAX_EMPTY_DRAFT_WORKSPACES = 32;
const MAX_SUBAGENT_DRAFTS = 64;

interface MediaCacheEntry {
  value: string | null;
  bytes: number;
}

class BoundedMediaCache {
  private readonly entries = new Map<string, MediaCacheEntry>();
  private bytes = 0;

  constructor(
    private readonly maxEntries: number,
    private readonly maxBytes: number,
    private readonly maxItemBytes: number,
  ) {}

  get size(): number {
    return this.entries.size;
  }

  get totalBytes(): number {
    return this.bytes;
  }

  has(key: string): boolean {
    return this.entries.has(key);
  }

  get(key: string): string | null | undefined {
    const entry = this.entries.get(key);
    if (!entry) return undefined;
    this.entries.delete(key);
    this.entries.set(key, entry);
    return entry.value;
  }

  set(key: string, value: string | null) {
    const itemBytes = (key.length + (value?.length ?? 0)) * 2;
    const prev = this.entries.get(key);
    if (prev) {
      this.bytes -= prev.bytes;
      this.entries.delete(key);
    }
    if (itemBytes > this.maxItemBytes) {
      return;
    }
    while (
      this.entries.size > 0 &&
      (this.entries.size >= this.maxEntries || this.bytes + itemBytes > this.maxBytes)
    ) {
      const oldestKey = this.entries.keys().next().value;
      if (oldestKey === undefined) break;
      const oldest = this.entries.get(oldestKey);
      if (oldest) this.bytes -= oldest.bytes;
      this.entries.delete(oldestKey);
    }
    this.entries.set(key, { value, bytes: itemBytes });
    this.bytes += itemBytes;
  }

  deleteByPrefix(prefix: string) {
    for (const [key, entry] of this.entries) {
      if (key.startsWith(prefix)) {
        this.bytes -= entry.bytes;
        this.entries.delete(key);
      }
    }
  }

  clear() {
    this.entries.clear();
    this.bytes = 0;
  }
}

const localRev = signal(0);
const disclosureVersion = signal(0);
const disclosures = new Map<string, Set<string>>();
const animatedLocalRows = new Map<string, Set<string>>();
const imageCache = new BoundedMediaCache(
  MAX_MEDIA_CACHE_ENTRIES,
  MAX_MEDIA_CACHE_BYTES,
  MAX_MEDIA_CACHE_ITEM_BYTES,
);
const attachmentCache = new BoundedMediaCache(
  MAX_MEDIA_CACHE_ENTRIES,
  MAX_MEDIA_CACHE_BYTES,
  MAX_MEDIA_CACHE_ITEM_BYTES,
);

interface LightboxPayload {
  sessionKeyJson: string;
  sectionKey: string;
  label: string;
  src?: string;
}

const lightboxState = signal<LightboxPayload | null>(null);

interface LocalRenameForm {
  sessionKeyJson: string;
  value: string;
  initial: string;
  localError: string | null;
}

export interface ActiveSessionRename {
  sessionKeyJson: string;
  value: string;
  initial: string;
  pending: boolean;
  error: string | null;
}

const MAX_SESSION_TITLE_BYTES = 232;
const renameFormState = signal<LocalRenameForm | null>(null);
const emptyDraftTexts = new Map<string, string>();
const emptyDraftRev = signal(0);
const subagentSteerDrafts = new Map<string, string>();
const subagentSteerDraftRev = signal(0);

/** Counts UTF-8 encoded bytes for a string without relying on TextEncoder globals. */
export function utf8ByteLength(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4;
      i += 1;
    } else bytes += 3;
  }
  return bytes;
}

function normalizeRenameInitial(title: string): string {
  const trimmed = title.trim();
  return !trimmed || trimmed === "Untitled session" ? "" : title;
}

function bumpLocal() {
  localRev.update((n) => n + 1);
}

/** Injects a mock bridge adapter for isolated headless TSX view tests. */
export function setSessionsBridgeAdapter(adapter: SessionsBridgeAdapter | null) {
  activeAdapter = adapter ?? defaultAdapter;
  disclosures.clear();
  animatedLocalRows.clear();
  imageCache.clear();
  attachmentCache.clear();
  emptyDraftTexts.clear();
  subagentSteerDrafts.clear();
  clearSubagentArchiveCache();
  renameFormState.set(null);
  lightboxState.set(null);
  emptyDraftRev.update((n) => n + 1);
  subagentSteerDraftRev.update((n) => n + 1);
  disclosureVersion.update((n) => n + 1);
  bumpLocal();
}

/** Opens the TSX-owned rename form for a session. */
export function openSessionRename(sessionKeyJson: string, initialTitle: string, host?: HostContext) {
  const status = useWorkspaceSessionsSnapshot()().renameStatus;
  if (status?.pending) return;
  if (status && host) {
    dispatchSessionCommand({ type: "clearRenameStatus" }, host);
  } else if (status) {
    dispatchSessionCommand({ type: "clearRenameStatus" });
  }
  const initial = normalizeRenameInitial(initialTitle);
  renameFormState.set({
    sessionKeyJson,
    value: initial,
    initial,
    localError: null,
  });
}

/** Updates the active TSX-owned rename input text locally without hitting Rust. */
export function updateSessionRenameValue(value: string) {
  const current = renameFormState();
  if (!current) return;
  renameFormState.set({ ...current, value, localError: null });
}

/** Closes the TSX-owned rename form and clears any settled Rust rename status. */
export function cancelSessionRename(host?: HostContext) {
  const status = useWorkspaceSessionsSnapshot()().renameStatus;
  renameFormState.set(null);
  if (status && !status.pending) {
    dispatchSessionCommand({ type: "clearRenameStatus" }, host);
  }
}

/** Validates locally and submits the rename API ticket when changed. */
export function commitSessionRename(host?: HostContext) {
  const current = renameFormState();
  if (!current) return;
  const status = useWorkspaceSessionsSnapshot()().renameStatus;
  if (status?.pending && status.sessionKeyJson === current.sessionKeyJson) return;
  const trimmed = current.value.trim();
  if (trimmed === current.initial && current.initial.length > 0) {
    cancelSessionRename(host);
    return;
  }
  if (!trimmed || utf8ByteLength(trimmed) > MAX_SESSION_TITLE_BYTES) {
    renameFormState.set({
      ...current,
      localError: "Please enter a valid session name",
    });
    return;
  }
  renameFormState.set({ ...current, localError: null });
  const result = dispatchSessionCommand(
    { type: "renameSession", sessionKeyJson: current.sessionKeyJson, name: trimmed },
    host,
  );
  if (!result.ok && result.error) {
    const latest = renameFormState();
    if (latest && latest.sessionKeyJson === current.sessionKeyJson) {
      renameFormState.set({ ...latest, localError: result.error });
    }
  }
}

/** Reactive combined view of TSX rename form state and Rust ticket status. */
export function useSessionRename(host?: HostContext): Accessor<ActiveSessionRename | null> {
  const ws = useWorkspaceSessionsSnapshot();
  effect(() => {
    const form = renameFormState();
    const status = ws().renameStatus;
    if (
      form &&
      status &&
      status.completed &&
      status.sessionKeyJson === form.sessionKeyJson
    ) {
      queueMicrotask(() => {
        const cur = renameFormState();
        if (cur && cur.sessionKeyJson === status.sessionKeyJson) {
          renameFormState.set(null);
        }
        dispatchSessionCommand({ type: "clearRenameStatus" }, host);
      });
    }
  });
  return computed(() => {
    const form = renameFormState();
    if (!form) return null;
    const status = ws().renameStatus;
    const matches = status && status.sessionKeyJson === form.sessionKeyJson ? status : null;
    return {
      sessionKeyJson: form.sessionKeyJson,
      value: form.value,
      initial: form.initial,
      pending: Boolean(matches?.pending),
      error: form.localError ?? matches?.error ?? null,
    };
  });
}

/** Reads the local TSX empty-workspace draft text for `workspaceKey`. */
export function getEmptyDraftText(workspaceKey: string | null): string {
  emptyDraftRev();
  if (!workspaceKey) return "";
  return emptyDraftTexts.get(workspaceKey) ?? "";
}

/** Stores empty-workspace draft text locally in TSX without hitting Rust per keystroke. */
export function setEmptyDraftText(workspaceKey: string, text: string) {
  if (text.length === 0) {
    if (emptyDraftTexts.delete(workspaceKey)) {
      emptyDraftRev.update((n) => n + 1);
    }
    return;
  }
  const existing = emptyDraftTexts.get(workspaceKey);
  if (existing === text) {
    emptyDraftTexts.delete(workspaceKey);
    emptyDraftTexts.set(workspaceKey, text);
    return;
  }
  if (existing !== undefined) {
    emptyDraftTexts.delete(workspaceKey);
  } else if (emptyDraftTexts.size >= MAX_EMPTY_DRAFT_WORKSPACES) {
    const oldest = emptyDraftTexts.keys().next().value;
    if (oldest !== undefined) emptyDraftTexts.delete(oldest);
  }
  emptyDraftTexts.set(workspaceKey, text);
  emptyDraftRev.update((n) => n + 1);
}

/** Clears local empty-workspace draft text after a confirmed Rust handoff reset. */
export function clearEmptyDraftText(workspaceKey: string) {
  if (emptyDraftTexts.delete(workspaceKey)) {
    emptyDraftRev.update((n) => n + 1);
  }
}

function getSessionsBridge(): SessionsBridgeAdapter {
  return activeAdapter;
}

/** Extracts the serialized `SessionKey` JSON from a `session:{...}` resource key. */
export function resourceKeyToSessionJson(resourceKey: string): string | null {
  const raw = resourceKey.startsWith("session:")
    ? resourceKey.slice("session:".length)
    : resourceKey;
  const trimmed = raw.trim();
  return trimmed.startsWith("{") && trimmed.endsWith("}") ? trimmed : null;
}

/** Extracts the serialized `SubagentPanelKey` JSON from a `subagent:{...}` resource key. */
export function resourceKeyToSubagentJson(resourceKey: string): string | null {
  const raw = resourceKey.startsWith("subagent:")
    ? resourceKey.slice("subagent:".length)
    : resourceKey;
  const trimmed = raw.trim();
  return trimmed.startsWith("{") && trimmed.endsWith("}") ? trimmed : null;
}

/** Reads the local TSX steer draft text for a subagent panel without hitting Rust. */
export function getSubagentSteerDraft(subagentKeyJson: string | null): string {
  subagentSteerDraftRev();
  if (!subagentKeyJson) return "";
  return subagentSteerDrafts.get(subagentKeyJson) ?? "";
}

/** Persists the local TSX steer draft text for a subagent panel (LRU-bounded). */
export function setSubagentSteerDraft(subagentKeyJson: string, text: string) {
  if (text.length === 0) {
    if (subagentSteerDrafts.delete(subagentKeyJson)) {
      subagentSteerDraftRev.update((n) => n + 1);
    }
    return;
  }
  const existing = subagentSteerDrafts.get(subagentKeyJson);
  if (existing === text) {
    subagentSteerDrafts.delete(subagentKeyJson);
    subagentSteerDrafts.set(subagentKeyJson, text);
    return;
  }
  if (existing !== undefined) {
    subagentSteerDrafts.delete(subagentKeyJson);
  } else if (subagentSteerDrafts.size >= MAX_SUBAGENT_DRAFTS) {
    const oldest = subagentSteerDrafts.keys().next().value;
    if (oldest !== undefined) subagentSteerDrafts.delete(oldest);
  }
  subagentSteerDrafts.set(subagentKeyJson, text);
  subagentSteerDraftRev.update((n) => n + 1);
}

/** Clears the local TSX steer draft text after a confirmed dispatch. */
export function clearSubagentSteerDraft(subagentKeyJson: string) {
  if (subagentSteerDrafts.delete(subagentKeyJson)) {
    subagentSteerDraftRev.update((n) => n + 1);
  }
}

/** Subscribes reactively to one subagent tiling panel snapshot. */
export function useSubagentSnapshot(
  subagentKeyJson: () => string | null,
): Accessor<SubagentPanelSnapshotDto> {
  return computed(() => {
    const adapter = getSessionsBridge();
    adapter.subscribe();
    localRev();
    const key = subagentKeyJson();
    if (!key) return emptySubagentSnapshot("");
    try {
      if (typeof adapter.subagentSnapshot !== "function") {
        return emptySubagentSnapshot(key);
      }
      return adapter.subagentSnapshot(key);
    } catch {
      return emptySubagentSnapshot(key);
    }
  });
}

/** Keeps a `session_reading` demand token active while a TSX session surface is mounted. */
export function useSessionDemand(token: string, sessionKeyJson: () => string | null) {
  let held = false;
  effect(() => {
    const key = sessionKeyJson();
    const adapter = getSessionsBridge();
    if (key) {
      adapter.acquireReadingDemand(token, key);
      held = true;
    } else if (held) {
      adapter.releaseReadingDemand(token);
      held = false;
    }
  });
  cleanup(() => {
    if (held) {
      getSessionsBridge().releaseReadingDemand(token);
      held = false;
    }
  });
}

/** Mirrors pane visibility and focus into Rust `SessionBinding` and ensures the composer host. */
export function useSessionVisibility(
  sessionKeyJson: () => string | null,
  visible: () => boolean,
  focused: () => boolean,
) {
  let lastKey: string | null = null;
  effect(() => {
    const key = sessionKeyJson();
    const isVisible = visible();
    const isFocused = focused();
    const adapter = getSessionsBridge();
    if (lastKey && lastKey !== key) {
      adapter.setReadingVisible(lastKey, false, false);
    }
    if (key) {
      adapter.setReadingVisible(key, isVisible, isFocused);
    }
    lastKey = key;
  });
  cleanup(() => {
    if (lastKey) {
      getSessionsBridge().setReadingVisible(lastKey, false, false);
      lastKey = null;
    }
  });
}

function applyTranscriptDelta(
  prev: TranscriptRowDto[],
  delta: SessionTranscriptDeltaDto,
): TranscriptRowDto[] {
  if (delta.unchanged) return prev;
  if (delta.reset) return delta.tailRows;
  const base = prev.slice(0, Math.min(prev.length, delta.patchStart));
  const next = delta.prependRows.length > 0 ? delta.prependRows.concat(base) : base;
  for (const patch of delta.patches) {
    if (patch.index >= 0 && patch.index < next.length) {
      next[patch.index] = patch.row;
    }
  }
  for (const row of delta.tailRows) {
    next.push(row);
  }
  return next;
}

export function useWorkspaceSessionsSnapshot(): Accessor<WorkspaceSessionsSnapshotDto> {
  return computed(() => {
    const adapter = getSessionsBridge();
    adapter.subscribe();
    localRev();
    try {
      return adapter.workspaceSnapshot();
    } catch {
      return emptyWorkspaceSessionsSnapshot();
    }
  });
}

export function useSessionHeader(
  sessionKeyJson: () => string | null,
): Accessor<VcsSummaryDto | null> {
  return computed(() => {
    const adapter = getSessionsBridge();
    adapter.subscribe();
    localRev();
    const key = sessionKeyJson();
    if (!key) return null;
    try {
      return adapter.sessionHeader(key);
    } catch {
      return null;
    }
  });
}

export function readSessionSubagents(
  sessionKeyJson: string | null,
): SubagentHeaderSummaryDto | null {
  const adapter = getSessionsBridge();
  adapter.subscribe();
  localRev();
  if (!sessionKeyJson) return null;
  try {
    return adapter.sessionSubagents(sessionKeyJson);
  } catch {
    return null;
  }
}

export function useSessionSubagents(
  sessionKeyJson: () => string | null,
): Accessor<SubagentHeaderSummaryDto | null> {
  return computed(() => readSessionSubagents(sessionKeyJson()));
}

export function useSessionSnapshot(
  sessionKeyJson: () => string | null,
): Accessor<SessionConversationSnapshotDto> {
  let reader: SessionReaderHandle | null = null;
  let readerAdapter: SessionsBridgeAdapter | null = null;
  let readerKey: string | null = null;
  let cachedRows: TranscriptRowDto[] = [];
  let cachedMeta: ReturnType<SessionReaderHandle["meta"]> | null = null;
  let cachedSnapshot: SessionConversationSnapshotDto | null = null;

  const disposeReader = () => {
    if (reader) {
      try {
        reader.dispose();
      } catch {
        // Ignore double-dispose during teardown.
      }
      reader = null;
    }
    readerAdapter = null;
    readerKey = null;
    cachedRows = [];
    cachedMeta = null;
    cachedSnapshot = null;
  };

  cleanup(disposeReader);

  return computed(() => {
    const adapter = getSessionsBridge();
    adapter.subscribe();
    localRev();
    const key = sessionKeyJson();
    if (!key) {
      if (reader) disposeReader();
      return emptySessionSnapshot("");
    }
    if (!reader || readerKey !== key || readerAdapter !== adapter) {
      disposeReader();
      try {
        reader = adapter.openSession(key);
        readerAdapter = adapter;
        readerKey = key;
      } catch {
        return emptySessionSnapshot(key);
      }
    }
    try {
      const nextMeta =
        typeof reader.metaIfChanged === "function"
          ? reader.metaIfChanged()
          : reader.meta();
      const delta = reader.pullTranscriptDelta();
      if (nextMeta === null && delta.unchanged && cachedSnapshot !== null) {
        return cachedSnapshot;
      }
      const meta = nextMeta ?? cachedMeta ?? reader.meta();
      cachedMeta = meta;
      cachedRows = applyTranscriptDelta(cachedRows, delta);
      cachedSnapshot = {
        status: meta.status,
        statusMessage: meta.statusMessage,
        sessionKeyJson: meta.sessionKeyJson,
        title: meta.title,
        runtimeState: meta.runtimeState,
        agentMarkKey: meta.agentMarkKey,
        readingNamespace: meta.readingNamespace,
        incarnation: meta.incarnation,
        publication: meta.publication,
        vcs: meta.vcs,
        rows: cachedRows,
        history: meta.history,
        navigation: meta.navigation,
        composer: meta.composer,
      };
      return cachedSnapshot;
    } catch {
      return emptySessionSnapshot(key);
    }
  });
}

/** Reads one session's metadata snapshot synchronously without leaking a retained reader. */
export function readSessionMetaOnce(
  sessionKeyJson: string,
): SessionMetaSnapshotDto | null {
  if (!sessionKeyJson) return null;
  let reader: SessionReaderHandle | null = null;
  try {
    reader = getSessionsBridge().openSession(sessionKeyJson);
    return reader.meta();
  } catch {
    return null;
  } finally {
    try {
      reader?.dispose();
    } catch {
      // Ignore double-dispose during teardown.
    }
  }
}

export function useDraftSnapshot(
  workspaceKeyJson: () => string | null,
): Accessor<DraftEmptySnapshotDto> {
  return computed(() => {
    const adapter = getSessionsBridge();
    adapter.subscribe();
    localRev();
    const key = workspaceKeyJson();
    try {
      return adapter.draftSnapshot(key);
    } catch {
      return emptyDraftSnapshot(key);
    }
  });
}

export function dispatchSessionCommand(
  command: SessionBridgeCommand,
  host?: HostContext,
): ActionResultDto {
  let result: ActionResultDto;
  try {
    result = getSessionsBridge().dispatch(JSON.stringify(command));
  } catch {
    result = { ok: false, error: "Invalid session command response" };
  }
  bumpLocal();
  if (!result.ok && result.error && host) {
    host.events.emit("toast", { message: result.error, level: "error" });
  }
  return result;
}

/** Removes cached media URIs and disclosure state for a closed/evicted session. */
export function pruneSessionUiState(sessionKeyJson: string) {
  const prefix = `${sessionKeyJson}\0`;
  imageCache.deleteByPrefix(prefix);
  attachmentCache.deleteByPrefix(prefix);
  animatedLocalRows.delete(sessionKeyJson);
  if (disclosures.delete(sessionKeyJson)) {
    disclosureVersion.update((n) => n + 1);
  }
}

/** Records that an optimistic local row has played its enter animation (once per rowId). */
export function markLocalRowAnimated(sessionKeyJson: string, rowId: string): boolean {
  let set = animatedLocalRows.get(sessionKeyJson);
  if (set) {
    animatedLocalRows.delete(sessionKeyJson);
  } else {
    while (animatedLocalRows.size >= MAX_DISCLOSURE_SESSIONS) {
      const oldest = animatedLocalRows.keys().next().value;
      if (oldest === undefined) break;
      animatedLocalRows.delete(oldest);
    }
    set = new Set<string>();
  }
  animatedLocalRows.set(sessionKeyJson, set);
  if (set.has(rowId)) return false;
  if (set.size >= MAX_DISCLOSURES_PER_SESSION) {
    const oldestRow = set.values().next().value;
    if (oldestRow !== undefined) set.delete(oldestRow);
  }
  set.add(rowId);
  return true;
}

/** Looks up a transcript image data URI with byte-budgeted LRU caching. */
export function getCachedImageDataUri(
  sessionKeyJson: string,
  sectionKey: string,
): string | null {
  const cacheKey = `${sessionKeyJson}\0${sectionKey}`;
  if (imageCache.has(cacheKey)) {
    return imageCache.get(cacheKey) ?? null;
  }
  const value = getSessionsBridge().imageDataUri(sessionKeyJson, sectionKey);
  imageCache.set(cacheKey, value);
  return value;
}

/** Looks up a composer attachment thumbnail data URI with byte-budgeted LRU caching. */
export function getCachedAttachmentDataUri(
  sessionKeyJson: string,
  attachmentId: string,
): string | null {
  const cacheKey = `${sessionKeyJson}\0${attachmentId}`;
  if (attachmentCache.has(cacheKey)) {
    return attachmentCache.get(cacheKey) ?? null;
  }
  const value = getSessionsBridge().composerAttachmentDataUri(sessionKeyJson, attachmentId);
  attachmentCache.set(cacheKey, value);
  return value;
}

/** Returns current bounded media cache metrics (for tests and diagnostics). */
export function getMediaCacheStatsForTest() {
  return {
    imageEntries: imageCache.size,
    imageBytes: imageCache.totalBytes,
    attachmentEntries: attachmentCache.size,
    attachmentBytes: attachmentCache.totalBytes,
    disclosureSessions: disclosures.size,
    emptyDraftWorkspaces: emptyDraftTexts.size,
  };
}

/** Reads whether a transcript disclosure row is expanded (stored outside recycled `<List>` cells). */
export function isRowExpanded(sessionKeyJson: string, rowId: string): boolean {
  disclosureVersion();
  const set = disclosures.get(sessionKeyJson);
  if (!set) return false;
  disclosures.delete(sessionKeyJson);
  disclosures.set(sessionKeyJson, set);
  return set.has(rowId);
}

/** Toggles a transcript disclosure row's expanded state outside recycled `<List>` cells. */
export function toggleRowExpanded(sessionKeyJson: string, rowId: string): boolean {
  let set = disclosures.get(sessionKeyJson);
  if (set) {
    disclosures.delete(sessionKeyJson);
  } else {
    while (disclosures.size >= MAX_DISCLOSURE_SESSIONS) {
      const oldest = disclosures.keys().next().value;
      if (oldest === undefined) break;
      disclosures.delete(oldest);
      const prefix = `${oldest}\0`;
      imageCache.deleteByPrefix(prefix);
      attachmentCache.deleteByPrefix(prefix);
    }
    set = new Set<string>();
  }
  disclosures.set(sessionKeyJson, set);
  let expanded: boolean;
  if (set.has(rowId)) {
    set.delete(rowId);
    expanded = false;
  } else {
    if (set.size >= MAX_DISCLOSURES_PER_SESSION) {
      const oldestRow = set.values().next().value;
      if (oldestRow !== undefined) set.delete(oldestRow);
    }
    set.add(rowId);
    expanded = true;
  }
  disclosureVersion.update((n) => n + 1);
  return expanded;
}

export function activeLightbox(): LightboxPayload | null {
  return lightboxState();
}

export function openImageLightbox(payload: LightboxPayload) {
  lightboxState.set(payload);
}

export function closeImageLightbox() {
  lightboxState.set(null);
}
